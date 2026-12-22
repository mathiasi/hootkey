// SPDX-License-Identifier: GPL-3.0-or-later
//! What the global keyboard hook does with each key event, as a state
//! machine with no platform code, so it can be tested anywhere.
//!
//! The rules:
//! - The hotkey grabs the keyboard and is swallowed.
//! - While grabbed, every key-down is swallowed and reported, except
//!   modifier keys: their state rides along on the next key's report.
//! - A key whose key-down was swallowed also has its repeats and its key-up
//!   swallowed, even after the grab ends. So no app sees a key go up that it
//!   never saw go down, and a held key doesn't start typing into the app
//!   once the grab ends. Only a hook that fails gives them up
//!   ([`GrabState::let_go`]).
//! - A key that went down *before* the grab (typically the hotkey's own
//!   modifiers) has its key-up let through, so the app doesn't see it stuck.
//! - Reported modifiers are only those pressed since the hotkey. The hotkey's
//!   own Ctrl and Alt, still held while the first label key is typed, don't
//!   turn a click into a double click or a move.
//! - When the hotkey's own Alt or Windows key is released, the release is
//!   held back, and the hook sends a harmless key followed by the release.
//!   The app then sees another key between Alt going down and up. Without
//!   that, releasing Alt shows the app's menu access keys (Notepad did, in
//!   M1's first manual test), and releasing Windows opens Start.
//! - A modifier can go up where the hook doesn't see it: on the lock screen,
//!   after the Win of Win+L went down, for example. So when the hotkey's key
//!   goes down, the OS is asked about the modifiers thought to be down. One
//!   that isn't is forgotten; it would otherwise block the hotkey until it
//!   is pressed and released again. Swallowed modifiers are kept, because
//!   the OS never saw those go down.
//! - A swallowed key's key-up can get lost the same way: to the lock screen,
//!   a UAC prompt, an administrator's window in front, or a hook Windows
//!   skipped for being slow. The OS can't say whether the key is still down,
//!   as it never saw it go down. But a held key repeats, so a key-down that
//!   comes later than a repeat could ([`REPEATS_WITHIN`]) is a new press.
//!   That goes for the key's own next press only. A swallowed modifier that
//!   is quiet still counts for the hotkey: it stops repeating once another
//!   key goes down, so it may well be held.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use hootkey_core::{Modifiers, Timestamp};

use crate::scancode::{self, ModifierKey};
use crate::{HookEvent, Hotkey, KeyEvent};

/// The longest a held key's next repeat can take, with room to spare.
/// Windows' keyboard settings go up to about 1 s before the first repeat and
/// 0.4 s between the rest, and a hook gets an event at most 1 s late before
/// Windows skips it. Filter Keys can be slower: see
/// [`GrabState::set_slowest_repeat`].
const REPEATS_WITHIN: Duration = Duration::from_secs(3);

/// The time of a grab made without a hotkey, as calibration's is. It is before
/// every hotkey's, so [`Grab::end_up_to`] this ends no hotkey's grab.
pub const NO_HOTKEY: Timestamp = Timestamp(0);

/// Whether the keyboard is grabbed, and by the hotkey of when, or without one
/// ([`NO_HOTKEY`]). One number, so that seeing whose grab it is and ending it
/// is one step: the hook grabs on its own thread, and the engine and the app's
/// watchdog let go on theirs.
#[derive(Debug)]
pub struct Grab(AtomicU64);

impl Default for Grab {
    fn default() -> Self {
        Self(AtomicU64::new(Self::NONE))
    }
}

impl Grab {
    /// Not grabbed. It counts as later than every hotkey.
    const NONE: u64 = u64::MAX;

    pub fn is_on(&self) -> bool {
        self.0.load(Ordering::Acquire) != Self::NONE
    }

    /// Grabs the keyboard, for the hotkey at `at`.
    pub fn grab(&self, at: Timestamp) {
        self.0.store(at.0, Ordering::Release);
    }

    /// Ends the grab, whoever made it.
    pub fn end(&self) {
        self.0.store(Self::NONE, Ordering::Release);
    }

    /// Ends the grab if the hotkey at `hotkey` made it, or an earlier one. A
    /// later one's stays. True if this ended it.
    pub fn end_up_to(&self, hotkey: Timestamp) -> bool {
        let ended = |at| (at <= hotkey.0).then_some(Self::NONE);
        self.0
            .try_update(Ordering::AcqRel, Ordering::Acquire, ended)
            .is_ok()
    }

    /// [`KeyboardGrab::set_grabbed`](crate::KeyboardGrab::set_grabbed).
    #[cfg(any(windows, target_os = "macos", test, feature = "mock"))]
    pub(crate) fn set(&self, grabbed: bool) {
        if grabbed {
            // Only if it isn't grabbed yet: in place of a waiting hotkey's
            // time, the hints it may be for would lose their grab when this
            // one ends.
            let _ = self.0.compare_exchange(
                Self::NONE,
                NO_HOTKEY.0,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
        } else {
            self.end();
        }
    }
}

/// One key event as the hook sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RawKey {
    /// Scan code, with [`scancode::EXTENDED`] for extended keys.
    pub scan: u32,
    pub down: bool,
    pub at: Timestamp,
}

/// What the hook does with a key event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Let it through to the apps.
    Pass,
    /// Keep it from every app, and report this, if anything.
    Swallow(Option<HookEvent>),
    /// This is the release of the hotkey's own Alt or Windows key. Windows'
    /// hook swallows it and injects a harmless key, then this release, so
    /// the app doesn't treat it as "show the menu" (or "open Start"). The
    /// Mac needs no disguise, and lets it through.
    DisguiseRelease,
}

#[derive(Debug)]
pub struct GrabState {
    hotkey: Hotkey,
    /// Shared with whoever ends the grab (the engine, through `end_grab`).
    grab: Arc<Grab>,
    /// Modifier keys that are down, left and right apart.
    modifiers_down: HashSet<ModifierKey>,
    /// Keys whose key-down was swallowed and whose key-up hasn't come yet,
    /// each with when its last key-down came.
    held: HashMap<u32, Timestamp>,
    /// How long after a key's last key-down the next can be its repeat.
    repeats_within: Duration,
    /// Modifier keys that were down when the hotkey last fired, until they are
    /// pressed again during a grab. They are the hotkey's own, also when it
    /// fired during a grab.
    own: HashSet<ModifierKey>,
    /// Alt and Windows keys that were down when the hotkey fired, whose
    /// release still needs disguising.
    disguise: HashSet<ModifierKey>,
}

impl GrabState {
    pub fn new(hotkey: Hotkey, grab: Arc<Grab>) -> Self {
        Self {
            hotkey,
            grab,
            modifiers_down: HashSet::new(),
            held: HashMap::new(),
            repeats_within: REPEATS_WITHIN,
            own: HashSet::new(),
            disguise: HashSet::new(),
        }
    }

    pub fn is_grabbed(&self) -> bool {
        self.grab.is_on()
    }

    /// For a keyboard set to repeat slower than usual, as Filter Keys can:
    /// `slowest` is the longest time between two key-downs of a held key.
    pub fn set_slowest_repeat(&mut self, slowest: Duration) {
        // The same room to spare as `REPEATS_WITHIN` leaves.
        let within = slowest.saturating_add(Duration::from_secs(2));
        self.repeats_within = within.max(REPEATS_WITHIN);
    }

    /// Ends the grab and forgets the swallowed keys, for a hook that failed
    /// on an event and lets it through. The key it was for may be one of
    /// them, and its release then has to reach the app too, or the app would
    /// see it stuck. The app sees the others' releases as well, which does
    /// nothing there, and the repeats of one that is still held, which types.
    pub fn let_go(&mut self) {
        self.grab.end();
        self.held.clear();
        self.disguise.clear();
    }

    /// Whether an event of key `scan`, which isn't a modifier, could be
    /// swallowed: the keyboard is grabbed, the key's key-down was swallowed,
    /// or it is the hotkey's key. Any other passes and changes nothing here.
    pub fn may_take(&self, scan: u32) -> bool {
        self.is_grabbed()
            || self.held.contains_key(&scan)
            || scancode::to_physical(scan) == self.hotkey.key
    }

    /// Whether a key-down at `now` can be the repeat of a key that last went
    /// down at `last`.
    fn may_repeat(&self, last: Timestamp, now: Timestamp) -> bool {
        now.duration_since(last) <= self.repeats_within
    }

    /// Every modifier that is down.
    fn all_modifiers(&self) -> Modifiers {
        self.modifiers_where(|_| true)
    }

    /// Modifiers that are down and were pressed during the grab, but for the
    /// hotkey's own.
    fn grab_modifiers(&self) -> Modifiers {
        self.modifiers_where(|m| self.held.contains_key(&scancode_of(m)) && !self.own.contains(&m))
    }

    fn modifiers_where(&self, keep: impl Fn(ModifierKey) -> bool) -> Modifiers {
        use ModifierKey::*;
        let down = |a, b| {
            [a, b]
                .into_iter()
                .any(|m| self.modifiers_down.contains(&m) && keep(m))
        };
        Modifiers {
            ctrl: down(LeftCtrl, RightCtrl),
            alt: down(LeftAlt, RightAlt),
            shift: down(LeftShift, RightShift),
            meta: down(LeftMeta, RightMeta),
        }
    }

    /// Forgets modifiers that went up where the hook didn't see it.
    fn forget_released(&mut self, is_down: impl Fn(ModifierKey) -> bool) {
        let held = &self.held;
        self.modifiers_down
            .retain(|&m| held.contains_key(&scancode_of(m)) || is_down(m));
    }

    /// `is_down` asks the OS whether a modifier is down. It is called only
    /// when the hotkey's key goes down, and only for modifiers thought to be
    /// down, so most events never call it.
    pub fn on_key(&mut self, k: RawKey, is_down: impl Fn(ModifierKey) -> bool) -> Decision {
        let modifier = scancode::modifier(k.scan);
        if let Some(m) = modifier {
            if k.down {
                self.modifiers_down.insert(m);
            } else {
                self.modifiers_down.remove(&m);
            }
        }

        // A key we swallowed the key-down of: swallow its repeats and key-up,
        // grabbed or not. Too late for a repeat, it's a new press, and its
        // key-up was lost.
        if let Some(last) = self.held.remove(&k.scan) {
            if !k.down {
                return Decision::Swallow(None);
            }
            if self.may_repeat(last, k.at) {
                self.held.insert(k.scan, k.at);
                return Decision::Swallow(None);
            }
        }

        // The release of an Alt or Windows key that was part of the hotkey.
        if !k.down
            && let Some(m) = modifier
            && self.disguise.remove(&m)
        {
            return Decision::DisguiseRelease;
        }

        let key = scancode::to_physical(k.scan);
        let hotkey_key = k.down && modifier.is_none() && key == self.hotkey.key;
        if hotkey_key {
            self.forget_released(is_down);
        }
        if hotkey_key && self.all_modifiers() == self.hotkey.modifiers {
            self.grab.grab(k.at);
            self.held.insert(k.scan, k.at);
            self.own.clone_from(&self.modifiers_down);
            // Only keys whose key-down reached the app need their release disguised.
            let disguise: Vec<ModifierKey> = self
                .modifiers_down
                .iter()
                .copied()
                .filter(|&m| is_alt_or_meta(m) && !self.held.contains_key(&scancode_of(m)))
                .collect();
            self.disguise.extend(disguise);
            return Decision::Swallow(Some(HookEvent::Hotkey { at: k.at }));
        }

        if !self.is_grabbed() {
            return Decision::Pass;
        }
        if !k.down {
            // Its key-down happened before the grab and reached the app.
            return Decision::Pass;
        }
        self.held.insert(k.scan, k.at);
        if let Some(m) = modifier {
            // A new press is the label's, also if the key-up of the hotkey's
            // own was lost.
            self.own.remove(&m);
            return Decision::Swallow(None);
        }
        Decision::Swallow(Some(HookEvent::Key(KeyEvent {
            key,
            down: true,
            modifiers: self.grab_modifiers(),
            at: k.at,
        })))
    }
}

fn is_alt_or_meta(m: ModifierKey) -> bool {
    use ModifierKey::*;
    matches!(m, LeftAlt | RightAlt | LeftMeta | RightMeta)
}

fn scancode_of(m: ModifierKey) -> u32 {
    use ModifierKey::*;
    match m {
        LeftCtrl => 0x1D,
        RightCtrl => 0xE01D,
        LeftShift => 0x2A,
        RightShift => 0x36,
        LeftAlt => 0x38,
        RightAlt => 0xE038,
        LeftMeta => 0xE05B,
        RightMeta => 0xE05C,
    }
}

#[cfg(test)]
mod tests {
    use hootkey_core::PhysicalKey;

    use super::*;

    const CTRL: u32 = 0x1D;
    const ALT: u32 = 0x38;
    const SHIFT: u32 = 0x2A;
    const ALT_GR: u32 = 0xE038;
    const LEFT_WIN: u32 = 0xE05B;
    const SPACE: u32 = 0x39;
    const A: u32 = 0x1E;
    const S: u32 = 0x1F;
    const ESC: u32 = 0x01;

    /// Ctrl + Alt + Space, the M1 default.
    fn state() -> GrabState {
        let hotkey = Hotkey {
            modifiers: Modifiers {
                ctrl: true,
                alt: true,
                ..Modifiers::NONE
            },
            key: PhysicalKey::Space,
        };
        GrabState::new(hotkey, Arc::default())
    }

    fn key(scan: u32, down: bool) -> RawKey {
        RawKey {
            scan,
            down,
            at: Timestamp(0),
        }
    }

    /// A key-down while the OS agrees about every modifier.
    fn down(s: &mut GrabState, scan: u32) -> Decision {
        s.on_key(key(scan, true), |_| true)
    }

    /// A key-down while only `os_down` are down according to the OS.
    fn down_with(s: &mut GrabState, scan: u32, os_down: &[ModifierKey]) -> Decision {
        s.on_key(key(scan, true), |m| os_down.contains(&m))
    }

    fn up(s: &mut GrabState, scan: u32) -> Decision {
        s.on_key(key(scan, false), |_| true)
    }

    /// A key event that long after the others, which are all at 0, while the
    /// OS has no modifier down.
    fn key_at(s: &mut GrabState, scan: u32, down: bool, after: Duration) -> Decision {
        let at = Timestamp(0).saturating_add(after);
        s.on_key(RawKey { scan, down, at }, |_| false)
    }

    fn reported_key(d: Decision) -> Option<(PhysicalKey, Modifiers)> {
        match d {
            Decision::Swallow(Some(HookEvent::Key(k))) => Some((k.key, k.modifiers)),
            _ => None,
        }
    }

    fn is_hotkey(d: Decision) -> bool {
        matches!(d, Decision::Swallow(Some(HookEvent::Hotkey { .. })))
    }

    /// Presses Ctrl + Alt + Space and lets go of everything, the way people do.
    fn hotkey(s: &mut GrabState) -> Decision {
        down(s, CTRL);
        down(s, ALT);
        let d = down(s, SPACE);
        up(s, SPACE);
        up(s, ALT);
        up(s, CTRL);
        d
    }

    #[test]
    fn a_grab_ends_for_its_own_hotkey_or_a_later_one_only() {
        let grab = Grab::default();
        assert!(!grab.is_on());
        assert!(!grab.end_up_to(Timestamp(9)), "nothing to end");
        grab.grab(Timestamp(5));
        assert!(!grab.end_up_to(Timestamp(4)), "a later hotkey's");
        assert!(grab.is_on());
        assert!(grab.end_up_to(Timestamp(5)));
        assert!(!grab.is_on());
        // One ended for another reason isn't made again.
        grab.grab(Timestamp(7));
        grab.end();
        assert!(!grab.end_up_to(Timestamp(5)));
        assert!(!grab.is_on());
        // The hotkey again takes the grab over.
        grab.grab(Timestamp(5));
        grab.grab(Timestamp(7));
        assert!(!grab.end_up_to(Timestamp(5)));
        assert!(grab.end_up_to(Timestamp(8)));
    }

    #[test]
    fn a_grab_without_a_hotkey_never_takes_a_hotkeys_place() {
        let grab = Grab::default();
        grab.set(true);
        assert!(grab.is_on());
        assert!(grab.end_up_to(NO_HOTKEY), "its own");
        assert!(!grab.is_on());
        // The hotkey takes it over, and it doesn't take it back.
        grab.set(true);
        grab.grab(Timestamp(5));
        grab.set(true);
        assert!(!grab.end_up_to(NO_HOTKEY), "the hotkey's");
        assert!(grab.is_on());
        assert!(grab.end_up_to(Timestamp(5)));
        // Whoever made it, `false` ends it.
        grab.grab(Timestamp(7));
        grab.set(false);
        assert!(!grab.is_on());
    }

    #[test]
    fn a_grab_is_of_the_hotkey_its_report_names() {
        // The engine ends it by the report's time, so they have to agree.
        let mut s = GrabState::new(Hotkey::CAPS_LOCK, Arc::default());
        let press = |s: &mut GrabState, at| {
            let k = |down| RawKey {
                scan: 0x3A,
                down,
                at: Timestamp(at),
            };
            let d = s.on_key(k(true), |_| false);
            s.on_key(k(false), |_| false);
            d
        };
        let Decision::Swallow(Some(HookEvent::Hotkey { at: first })) = press(&mut s, 5) else {
            panic!("not the hotkey");
        };
        let Decision::Swallow(Some(HookEvent::Hotkey { at: second })) = press(&mut s, 7) else {
            panic!("not the hotkey again");
        };
        assert!(!s.grab.end_up_to(first));
        assert!(s.is_grabbed());
        assert!(s.grab.end_up_to(second));
        assert_eq!(down(&mut s, A), Decision::Pass);
    }

    #[test]
    fn keys_pass_until_the_hotkey() {
        let mut s = state();
        assert_eq!(down(&mut s, A), Decision::Pass);
        assert_eq!(down(&mut s, SPACE), Decision::Pass);
        assert!(!s.is_grabbed());
    }

    #[test]
    fn the_hotkey_grabs_is_swallowed_and_reported() {
        let mut s = state();
        down(&mut s, CTRL);
        down(&mut s, ALT);
        let d = down(&mut s, SPACE);
        assert!(is_hotkey(d));
        assert!(s.is_grabbed());
    }

    #[test]
    fn a_key_may_be_taken_by_the_hotkey_the_grab_or_its_own_press() {
        let mut s = state();
        assert!(!s.may_take(A), "before the hotkey");
        assert!(s.may_take(SPACE), "the hotkey's key");
        hotkey(&mut s);
        assert!(s.may_take(A) && s.may_take(S), "while grabbed");
        down(&mut s, A);
        s.grab.end();
        assert!(s.may_take(A), "its key-up is still to come");
        assert!(!s.may_take(S));
        up(&mut s, A);
        assert!(!s.may_take(A));
    }

    #[test]
    fn the_hotkeys_own_modifiers_are_released_to_the_app() {
        let mut s = state();
        down(&mut s, CTRL);
        down(&mut s, ALT);
        down(&mut s, SPACE);
        // Space went down while being swallowed: its key-up is swallowed too.
        assert_eq!(up(&mut s, SPACE), Decision::Swallow(None));
        // Ctrl and Alt went down before the grab and reached the app. Ctrl's
        // release passes; Alt's is disguised, which still releases it.
        assert_eq!(up(&mut s, ALT), Decision::DisguiseRelease);
        assert_eq!(up(&mut s, CTRL), Decision::Pass);
    }

    #[test]
    fn alt_is_disguised_once_even_after_the_grab_ends() {
        let mut s = state();
        down(&mut s, CTRL);
        down(&mut s, ALT);
        down(&mut s, SPACE);
        s.grab.end(); // e.g. Esc came first
        assert_eq!(up(&mut s, ALT), Decision::DisguiseRelease);
        // A later, unrelated Alt tap is the user's own business.
        assert_eq!(down(&mut s, ALT), Decision::Pass);
        assert_eq!(up(&mut s, ALT), Decision::Pass);
    }

    #[test]
    fn altgr_release_is_disguised_too() {
        let mut s = state();
        down(&mut s, CTRL);
        down(&mut s, ALT_GR);
        down(&mut s, SPACE);
        assert_eq!(up(&mut s, ALT_GR), Decision::DisguiseRelease);
    }

    #[test]
    fn modifiers_pressed_during_the_grab_need_no_disguise() {
        // The hotkey again while grabbed: its Ctrl and Alt were swallowed,
        // so the app never saw them and their releases are swallowed too.
        let mut s = state();
        hotkey(&mut s);
        down(&mut s, CTRL);
        down(&mut s, ALT);
        down(&mut s, SPACE);
        assert_eq!(up(&mut s, ALT), Decision::Swallow(None));
        assert_eq!(up(&mut s, CTRL), Decision::Swallow(None));
    }

    #[test]
    fn the_hotkey_agains_own_modifiers_dont_change_a_label() {
        // Pressed during the grab before, so they were swallowed. The hints
        // of the second hotkey see their label's key as after the first.
        let mut s = state();
        hotkey(&mut s);
        down(&mut s, ESC);
        up(&mut s, ESC);
        down(&mut s, CTRL);
        down(&mut s, ALT);
        assert!(is_hotkey(down(&mut s, SPACE)));
        let label = down(&mut s, A);
        assert_eq!(
            reported_key(label),
            Some((PhysicalKey::KeyA, Modifiers::NONE))
        );
        // Let go of and pressed again, Ctrl is the label's.
        up(&mut s, A);
        up(&mut s, CTRL);
        down(&mut s, CTRL);
        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::NONE
        };
        let label = down(&mut s, A);
        assert_eq!(reported_key(label), Some((PhysicalKey::KeyA, ctrl)));
    }

    #[test]
    fn altgr_counts_as_ctrl_alt() {
        let mut s = state();
        down(&mut s, CTRL); // the fake left Ctrl Windows sends with AltGr
        down(&mut s, ALT_GR);
        assert!(is_hotkey(down(&mut s, SPACE)));
        assert!(s.is_grabbed());
    }

    #[test]
    fn a_hotkey_with_extra_modifiers_does_not_trigger() {
        let mut s = state();
        down(&mut s, CTRL);
        down(&mut s, ALT);
        down(&mut s, SHIFT);
        assert_eq!(down(&mut s, SPACE), Decision::Pass);
        assert!(!s.is_grabbed());
    }

    #[test]
    fn grabbed_keys_are_swallowed_and_reported() {
        let mut s = state();
        hotkey(&mut s);
        let d = down(&mut s, A);
        assert_eq!(reported_key(d), Some((PhysicalKey::KeyA, Modifiers::NONE)));
        assert_eq!(up(&mut s, A), Decision::Swallow(None));
    }

    #[test]
    fn modifiers_pressed_during_the_grab_ride_along_but_are_not_reported_alone() {
        let mut s = state();
        hotkey(&mut s);
        let d = down(&mut s, SHIFT);
        assert_eq!(d, Decision::Swallow(None));
        let shifted = Modifiers {
            shift: true,
            ..Modifiers::NONE
        };
        assert_eq!(
            reported_key(down(&mut s, A)),
            Some((PhysicalKey::KeyA, shifted))
        );
        assert_eq!(up(&mut s, SHIFT), Decision::Swallow(None));
    }

    #[test]
    fn hotkey_modifiers_still_held_are_not_reported() {
        // Ctrl + Alt held through the first label key.
        let mut s = state();
        down(&mut s, CTRL);
        down(&mut s, ALT);
        down(&mut s, SPACE);
        up(&mut s, SPACE);
        assert_eq!(
            reported_key(down(&mut s, A)),
            Some((PhysicalKey::KeyA, Modifiers::NONE))
        );
    }

    #[test]
    fn keys_held_when_the_grab_ends_stay_swallowed_until_released() {
        let mut s = state();
        hotkey(&mut s);
        down(&mut s, S);
        s.grab.end(); // the engine clicked
        // Auto-repeat while still held, then the key-up: none reach the app.
        assert_eq!(down(&mut s, S), Decision::Swallow(None));
        assert_eq!(down(&mut s, S), Decision::Swallow(None));
        assert_eq!(up(&mut s, S), Decision::Swallow(None));
        // Afterwards S is an ordinary key again.
        assert_eq!(down(&mut s, S), Decision::Pass);
    }

    const MINUTE: Duration = Duration::from_secs(60);

    #[test]
    fn a_lost_key_up_does_not_swallow_the_next_press() {
        let mut s = state();
        hotkey(&mut s);
        assert!(reported_key(down(&mut s, S)).is_some());
        s.grab.end(); // the engine clicked
        // S went up on the lock screen, say. The next press is the app's,
        // repeats and key-up too.
        assert_eq!(key_at(&mut s, S, true, MINUTE), Decision::Pass);
        assert_eq!(key_at(&mut s, S, true, MINUTE), Decision::Pass);
        assert_eq!(key_at(&mut s, S, false, MINUTE), Decision::Pass);
    }

    #[test]
    fn a_press_is_new_just_after_the_latest_a_repeat_can_come() {
        let held_past_the_grab = || {
            let mut s = state();
            hotkey(&mut s);
            down(&mut s, S);
            s.grab.end();
            s
        };
        // 1 s to the first repeat, and the hook got it 1 s late.
        let late = Duration::from_secs(2);
        let d = key_at(&mut held_past_the_grab(), S, true, late);
        assert_eq!(d, Decision::Swallow(None));
        let after = Duration::from_millis(3001);
        let d = key_at(&mut held_past_the_grab(), S, true, after);
        assert_eq!(d, Decision::Pass);
    }

    #[test]
    fn a_lost_key_up_does_not_swallow_the_next_hotkey() {
        let mut s = caps_state();
        assert!(is_hotkey(down(&mut s, CAPS)));
        s.grab.end();
        let d = key_at(&mut s, CAPS, true, MINUTE);
        assert!(is_hotkey(d));
        assert!(s.is_grabbed());
        assert_eq!(key_at(&mut s, CAPS, false, MINUTE), Decision::Swallow(None));
    }

    #[test]
    fn a_lost_key_up_does_not_hide_the_next_press_from_the_next_grab() {
        let mut s = caps_state();
        down(&mut s, CAPS);
        up(&mut s, CAPS);
        assert!(reported_key(down(&mut s, S)).is_some());
        let d = key_at(&mut s, S, true, MINUTE);
        assert_eq!(reported_key(d), Some((PhysicalKey::KeyS, Modifiers::NONE)));
        assert_eq!(key_at(&mut s, S, false, MINUTE), Decision::Swallow(None));
    }

    #[test]
    fn a_lost_key_up_of_the_hotkeys_modifier_does_not_hide_its_next_press() {
        let mut s = state();
        hotkey(&mut s);
        down(&mut s, CTRL);
        down(&mut s, ALT);
        assert!(is_hotkey(down(&mut s, SPACE)));
        // Ctrl went up out of the hook's sight. Pressed again, it is the
        // label's. Alt is still the hotkey's.
        key_at(&mut s, CTRL, true, MINUTE);
        let label = key_at(&mut s, A, true, MINUTE);
        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::NONE
        };
        assert_eq!(reported_key(label), Some((PhysicalKey::KeyA, ctrl)));
    }

    #[test]
    fn a_key_held_past_the_grab_stays_swallowed_at_windows_slowest_repeat() {
        let mut s = state();
        hotkey(&mut s);
        down(&mut s, S);
        s.grab.end();
        // 1 s to the first repeat, then 0.4 s between them, for 21 s: each
        // is measured from the one before, not from the press.
        for n in 0..50 {
            let after = Duration::from_millis(1000 + 400 * n);
            assert_eq!(key_at(&mut s, S, true, after), Decision::Swallow(None));
        }
        assert_eq!(key_at(&mut s, S, false, MINUTE), Decision::Swallow(None));
        assert_eq!(key_at(&mut s, S, true, MINUTE), Decision::Pass);
    }

    #[test]
    fn a_slower_repeat_set_by_filter_keys_stays_swallowed() {
        let mut s = state();
        s.set_slowest_repeat(Duration::from_secs(10));
        hotkey(&mut s);
        down(&mut s, S);
        s.grab.end();
        // The hook got this one 1 s late. The next press is measured from it.
        let late = Duration::from_secs(11);
        assert_eq!(key_at(&mut s, S, true, late), Decision::Swallow(None));
        let after = late + Duration::from_millis(12_001);
        assert_eq!(key_at(&mut s, S, true, after), Decision::Pass);
        // Faster than usual changes nothing.
        s.set_slowest_repeat(Duration::ZERO);
        assert_eq!(s.repeats_within, REPEATS_WITHIN);
    }

    #[test]
    fn a_swallowed_key_held_quietly_still_has_its_key_up_swallowed() {
        // Another key pressed after it ends its repeats, so it can be quiet
        // for long and still be down.
        let mut s = state();
        hotkey(&mut s);
        down(&mut s, S);
        s.grab.end();
        assert_eq!(down(&mut s, A), Decision::Pass);
        assert_eq!(key_at(&mut s, S, false, MINUTE), Decision::Swallow(None));
    }

    #[test]
    fn a_swallowed_modifiers_lost_key_up_does_not_swallow_its_next_press() {
        let mut s = caps_state();
        down(&mut s, CAPS);
        up(&mut s, CAPS);
        down(&mut s, SHIFT); // Shift + a label, and Shift goes up unseen
        s.grab.end();
        assert_eq!(key_at(&mut s, SHIFT, true, MINUTE), Decision::Pass);
        assert_eq!(key_at(&mut s, SHIFT, false, MINUTE), Decision::Pass);
        let d = key_at(&mut s, CAPS, true, MINUTE);
        assert!(is_hotkey(d));
    }

    #[test]
    fn shift_held_long_after_the_grab_still_toggles_caps_lock() {
        // D-014. Shift + a label, and Shift stays down: it's quiet, as the
        // label's key went down after it.
        let mut s = caps_state();
        down(&mut s, CAPS);
        up(&mut s, CAPS);
        down(&mut s, SHIFT);
        down(&mut s, S);
        up(&mut s, S);
        s.grab.end();
        assert_eq!(key_at(&mut s, CAPS, true, MINUTE), Decision::Pass);
        assert_eq!(key_at(&mut s, CAPS, false, MINUTE), Decision::Pass);
        assert_eq!(
            key_at(&mut s, SHIFT, false, MINUTE),
            Decision::Swallow(None)
        );
    }

    #[test]
    fn the_hotkeys_modifiers_held_long_after_the_grab_still_count() {
        // Ctrl + Alt + Space ends the hints too, and Ctrl and Alt stay down
        // until Space is pressed again.
        let mut s = state();
        hotkey(&mut s);
        down(&mut s, CTRL);
        down(&mut s, ALT);
        down(&mut s, SPACE);
        up(&mut s, SPACE);
        s.grab.end();
        let d = key_at(&mut s, SPACE, true, MINUTE);
        assert!(is_hotkey(d));
    }

    #[test]
    fn a_modifier_held_long_during_the_grab_still_counts() {
        // Modifiers don't repeat on the Mac, nor on Windows once another key
        // is down, so being quiet doesn't mean up while the hints are there.
        let mut s = caps_state();
        down(&mut s, CAPS);
        up(&mut s, CAPS);
        down(&mut s, SHIFT);
        let shifted = Modifiers {
            shift: true,
            ..Modifiers::NONE
        };
        assert_eq!(
            reported_key(key_at(&mut s, CAPS, true, MINUTE)),
            Some((PhysicalKey::CapsLock, shifted))
        );
        assert_eq!(
            reported_key(key_at(&mut s, A, true, MINUTE)),
            Some((PhysicalKey::KeyA, shifted))
        );
    }

    #[test]
    fn repeats_while_grabbed_are_reported_once() {
        let mut s = state();
        hotkey(&mut s);
        assert!(reported_key(down(&mut s, A)).is_some());
        let repeat = down(&mut s, A);
        assert_eq!(repeat, Decision::Swallow(None));
    }

    #[test]
    fn escape_is_reported_like_any_key() {
        let mut s = state();
        hotkey(&mut s);
        assert_eq!(
            reported_key(down(&mut s, ESC)),
            Some((PhysicalKey::Escape, Modifiers::NONE))
        );
    }

    #[test]
    fn the_hotkey_again_while_grabbed_is_reported_as_the_hotkey() {
        let mut s = state();
        hotkey(&mut s);
        down(&mut s, CTRL);
        down(&mut s, ALT);
        let d = down(&mut s, SPACE);
        assert!(is_hotkey(d));
    }

    const CAPS: u32 = 0x3A;

    #[test]
    fn caps_lock_alone_grabs_and_is_swallowed_both_ways() {
        let mut s = GrabState::new(Hotkey::CAPS_LOCK, Arc::default());
        let d = down(&mut s, CAPS);
        assert!(is_hotkey(d));
        // Swallowing the key-down keeps caps lock from toggling; the
        // key-up is swallowed too.
        assert_eq!(up(&mut s, CAPS), Decision::Swallow(None));
        assert!(s.is_grabbed());
    }

    #[test]
    fn shift_caps_lock_still_toggles_caps_lock() {
        let mut s = GrabState::new(Hotkey::CAPS_LOCK, Arc::default());
        down(&mut s, SHIFT);
        assert_eq!(down(&mut s, CAPS), Decision::Pass);
        assert_eq!(up(&mut s, CAPS), Decision::Pass);
        assert!(!s.is_grabbed());
    }

    /// Right Shift as Windows' hook has it: marked extended, then converted.
    fn right_shift() -> u32 {
        scancode::from_hook(scancode::EXTENDED | 0x36)
    }

    #[test]
    fn right_shift_caps_lock_toggles_caps_lock_too() {
        let mut s = caps_state();
        assert_eq!(down(&mut s, right_shift()), Decision::Pass);
        assert_eq!(down(&mut s, CAPS), Decision::Pass);
        assert_eq!(up(&mut s, CAPS), Decision::Pass);
        assert_eq!(up(&mut s, right_shift()), Decision::Pass);
        assert!(!s.is_grabbed());
        // Released, it no longer keeps Caps Lock from being the hotkey.
        assert!(is_hotkey(down(&mut s, CAPS)));
    }

    #[test]
    fn right_shift_rides_along_on_a_labels_key() {
        let mut s = caps_state();
        down(&mut s, CAPS);
        up(&mut s, CAPS);
        assert_eq!(down(&mut s, right_shift()), Decision::Swallow(None));
        let shifted = Modifiers {
            shift: true,
            ..Modifiers::NONE
        };
        assert_eq!(
            reported_key(down(&mut s, A)),
            Some((PhysicalKey::KeyA, shifted))
        );
        assert_eq!(up(&mut s, right_shift()), Decision::Swallow(None));
        assert_eq!(
            reported_key(down(&mut s, S)),
            Some((PhysicalKey::KeyS, Modifiers::NONE))
        );
    }

    #[test]
    fn releasing_one_of_two_held_shifts_leaves_shift_down() {
        for (first, second) in [(SHIFT, right_shift()), (right_shift(), SHIFT)] {
            // Before the grab: it takes both to let Caps Lock be the hotkey.
            let mut s = caps_state();
            down(&mut s, SHIFT);
            down(&mut s, right_shift());
            up(&mut s, first);
            assert_eq!(down(&mut s, CAPS), Decision::Pass, "{first:#x} up");
            up(&mut s, CAPS);
            up(&mut s, second);
            assert!(is_hotkey(down(&mut s, CAPS)), "{second:#x} up too");
            up(&mut s, CAPS);

            // And during it.
            down(&mut s, SHIFT);
            down(&mut s, right_shift());
            up(&mut s, first);
            let one = reported_key(down(&mut s, A)).map(|(_, m)| m.shift);
            assert_eq!(one, Some(true), "{first:#x} up");
            up(&mut s, second);
            let none = reported_key(down(&mut s, S)).map(|(_, m)| m.shift);
            assert_eq!(none, Some(false), "{second:#x} up too");
        }
    }

    #[test]
    fn caps_lock_again_while_grabbed_is_the_hotkey() {
        let mut s = GrabState::new(Hotkey::CAPS_LOCK, Arc::default());
        down(&mut s, CAPS);
        up(&mut s, CAPS);
        assert!(is_hotkey(down(&mut s, CAPS)));
    }

    fn caps_state() -> GrabState {
        GrabState::new(Hotkey::CAPS_LOCK, Arc::default())
    }

    #[test]
    fn a_modifier_released_out_of_sight_does_not_block_the_hotkey() {
        // Win+L: both keys go up on the lock screen, where no hook runs.
        let mut s = caps_state();
        down(&mut s, LEFT_WIN);
        down(&mut s, 0x26);
        let d = down_with(&mut s, CAPS, &[]);
        assert!(is_hotkey(d));
        // The Windows key isn't disguised later, as it isn't the hotkey's.
        up(&mut s, CAPS);
        s.grab.end();
        assert_eq!(down(&mut s, LEFT_WIN), Decision::Pass);
        assert_eq!(up(&mut s, LEFT_WIN), Decision::Pass);
    }

    #[test]
    fn only_the_released_modifiers_are_forgotten() {
        // Win was released out of sight, but Shift is really down.
        let mut s = caps_state();
        down(&mut s, LEFT_WIN);
        down(&mut s, SHIFT);
        let shift = [ModifierKey::LeftShift];
        assert_eq!(down_with(&mut s, CAPS, &shift), Decision::Pass);
        up(&mut s, CAPS);
        up(&mut s, SHIFT);
        assert!(is_hotkey(down_with(&mut s, CAPS, &[])));
    }

    #[test]
    fn a_hotkeys_own_modifier_released_out_of_sight_does_not_trigger_it() {
        // Ctrl+Alt+Del, then Space alone.
        let mut s = state();
        down(&mut s, CTRL);
        down(&mut s, ALT);
        assert_eq!(down_with(&mut s, SPACE, &[]), Decision::Pass);
        assert!(!s.is_grabbed());
    }

    #[test]
    fn a_swallowed_modifier_counts_although_the_os_never_saw_it() {
        let mut s = caps_state();
        down(&mut s, CAPS);
        up(&mut s, CAPS);
        down(&mut s, SHIFT);
        let d = down_with(&mut s, CAPS, &[]);
        let shifted = Modifiers {
            shift: true,
            ..Modifiers::NONE
        };
        assert_eq!(reported_key(d), Some((PhysicalKey::CapsLock, shifted)));
    }

    #[test]
    fn the_os_is_asked_only_at_the_hotkey_and_only_about_modifiers_thought_down() {
        let asked = std::cell::RefCell::new(Vec::new());
        let ask = |m| {
            asked.borrow_mut().push(m);
            true
        };
        let mut s = caps_state();
        s.on_key(key(A, true), ask);
        s.on_key(key(A, false), ask);
        s.on_key(key(CAPS, true), ask);
        s.on_key(key(CAPS, true), ask); // a repeat
        s.on_key(key(CAPS, false), ask);
        s.grab.end();
        s.on_key(key(SHIFT, true), ask);
        s.on_key(key(A, true), ask);
        assert_eq!(*asked.borrow(), []);
        s.on_key(key(CAPS, true), ask);
        assert_eq!(*asked.borrow(), [ModifierKey::LeftShift]);
    }

    #[test]
    fn a_hook_that_lets_go_keeps_no_key_from_the_apps() {
        let mut s = state();
        down(&mut s, CTRL);
        down(&mut s, ALT);
        down(&mut s, SPACE);
        down(&mut s, SHIFT);
        // The hook failed on this one, and let it through.
        assert!(reported_key(down(&mut s, A)).is_some());
        s.let_go();
        assert!(!s.is_grabbed());
        for held in [A, SHIFT, SPACE, ALT, CTRL] {
            assert_eq!(up(&mut s, held), Decision::Pass, "{held:#x}");
        }
        assert_eq!(down(&mut s, A), Decision::Pass);
        // The next hotkey grabs again.
        assert!(is_hotkey(hotkey(&mut s)));
    }

    #[test]
    fn a_ctrl_only_hotkey_needs_no_disguise() {
        let hotkey = Hotkey {
            modifiers: Modifiers {
                ctrl: true,
                ..Modifiers::NONE
            },
            key: PhysicalKey::Semicolon,
        };
        let mut s = GrabState::new(hotkey, Arc::default());
        down(&mut s, CTRL);
        assert!(is_hotkey(down(&mut s, 0x27)));
        assert_eq!(up(&mut s, CTRL), Decision::Pass);
    }

    #[test]
    fn a_windows_key_hotkey_disguises_its_release() {
        let hotkey = Hotkey {
            modifiers: Modifiers {
                meta: true,
                ..Modifiers::NONE
            },
            key: PhysicalKey::Space,
        };
        let mut s = GrabState::new(hotkey, Arc::default());
        down(&mut s, LEFT_WIN);
        down(&mut s, SPACE);
        up(&mut s, SPACE);
        assert_eq!(up(&mut s, LEFT_WIN), Decision::DisguiseRelease);
    }
}

// SPDX-License-Identifier: GPL-3.0-or-later
//! Caps Lock as the Mac's hotkey (D-072): the parts of the remap that need
//! no Mac, so that every platform tests them.
//!
//! macOS holds Caps Lock back and switches caps lock in
//! `IOHIDKeyboardFilter`, before any event tap sees the key (Spike I). The
//! same filter applies `UserKeyMapping` first (TN2450, what `hidutil
//! property --set` writes). So with Caps Lock mapped to F18, the tap gets a
//! plain F18 and caps lock never changes (Spike I's run 8). `machid` sets
//! the mapping; this module has the mapping itself, the form it's saved in,
//! and the decisions around it.

use hootkey_core::PhysicalKey;

use crate::Hotkey;

/// Usage page 7 (keyboard) in the high half, the usage in the low half.
pub const CAPS_LOCK_USAGE: i64 = 0x7_0000_0039;
pub const F18_USAGE: i64 = 0x7_0000_006D;
/// `kVK_F18`: the Mac key code a remapped Caps Lock arrives as.
pub const KVK_F18: u16 = 0x4F;
/// Caps Lock's scan code, which `grab.rs` gets for a remapped Caps Lock.
pub const CAPS_LOCK_SCAN: u32 = 0x3A;

pub(crate) const KEY: &str = "UserKeyMapping";
pub(crate) const SRC: &str = "HIDKeyboardModifierMappingSrc";
pub(crate) const DST: &str = "HIDKeyboardModifierMappingDst";

/// Whether the tap needs Caps Lock remapped for this hotkey.
pub fn needs_remap(hotkey: Hotkey) -> bool {
    hotkey.key == PhysicalKey::CapsLock
}

/// A `UserKeyMapping`: pairs of source and destination usages.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mapping(pub Vec<(i64, i64)>);

impl Mapping {
    /// Where Caps Lock goes in this mapping, if anywhere.
    pub fn caps(&self) -> Option<i64> {
        self.0
            .iter()
            .find(|&&(src, _)| src == CAPS_LOCK_USAGE)
            .map(|&(_, dst)| dst)
    }

    /// This mapping with Caps Lock going to `dst`, or nowhere, and every
    /// other entry as it is.
    pub fn with_caps(&self, dst: Option<i64>) -> Self {
        let mut pairs = self.0.clone();
        pairs.retain(|&(src, _)| src != CAPS_LOCK_USAGE);
        pairs.extend(dst.map(|dst| (CAPS_LOCK_USAGE, dst)));
        Self(pairs)
    }

    /// This mapping with Caps Lock going to F18, whatever it went to before.
    pub fn merged(&self) -> Self {
        self.with_caps(Some(F18_USAGE))
    }

    pub fn has_remap(&self) -> bool {
        self.caps() == Some(F18_USAGE)
    }

    /// A key other than Caps Lock that this mapping sends to F18. While Caps
    /// Lock is F18 the tap takes every F18 for Caps Lock, so such a key would
    /// be the hotkey too.
    pub fn other_to_f18(&self) -> Option<i64> {
        self.0
            .iter()
            .find(|&&(src, dst)| dst == F18_USAGE && src != CAPS_LOCK_USAGE)
            .map(|&(src, _)| src)
    }

    /// What `hidutil property --set` takes, in decimal.
    pub fn to_json(&self) -> String {
        let pairs: Vec<String> = self
            .0
            .iter()
            .map(|(s, d)| format!("{{\"{SRC}\":{s},\"{DST}\":{d}}}"))
            .collect();
        format!("{{\"{KEY}\":[{}]}}", pairs.join(","))
    }

    /// Reads what [`Mapping::to_json`] wrote: an object whose `UserKeyMapping`
    /// is an array of entries, each with a source and a destination that are
    /// whole numbers. Anything else, an entry short of either included, is
    /// refused, so that no half-read file is ever put back.
    pub fn from_json(text: &str) -> Result<Self, String> {
        let refuse = |why: &str| format!("not a saved mapping ({why}): {text}");
        let value: serde_json::Value =
            serde_json::from_str(text).map_err(|e| refuse(&e.to_string()))?;
        let entries = value
            .get(KEY)
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| refuse("no UserKeyMapping array"))?;
        let mut pairs = Vec::with_capacity(entries.len());
        for entry in entries {
            let number = |key: &str| entry.get(key).and_then(serde_json::Value::as_i64);
            match (number(SRC), number(DST)) {
                (Some(src), Some(dst)) => pairs.push((src, dst)),
                _ => return Err(refuse("an entry lacks a source or a destination")),
            }
        }
        Ok(Self(pairs))
    }
}

impl std::fmt::Display for Mapping {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0.is_empty() {
            return f.write_str("none");
        }
        let pairs: Vec<String> = self
            .0
            .iter()
            .map(|(s, d)| format!("0x{s:X} -> 0x{d:X}"))
            .collect();
        f.write_str(&pairs.join(", "))
    }
}

/// Where Caps Lock went before the remap: the one entry Hootkey owns, and
/// all that it saves and puts back. Every other entry of the mapping is
/// read live each time, so a change made to one meanwhile stays.
pub fn describe(before: Option<i64>) -> String {
    before.map_or_else(|| "itself".to_string(), |dst| format!("0x{dst:X}"))
}

/// The saved form of `before`: a mapping of Caps Lock alone, or an empty
/// one.
pub fn save_form(before: Option<i64>) -> String {
    Mapping::default().with_caps(before).to_json()
}

/// Reads what [`save_form`] wrote. A file of a whole mapping, as before,
/// gives its Caps Lock entry. Text that isn't UTF-8, or isn't a whole saved
/// mapping, or saves F18 itself as where Caps Lock went, is refused.
pub fn read_form(bytes: &[u8]) -> Result<Option<i64>, String> {
    let text = std::str::from_utf8(bytes).map_err(|e| format!("not UTF-8: {e}"))?;
    let before = Mapping::from_json(text)?.caps();
    if before == Some(F18_USAGE) {
        return Err("it saves F18 as where Caps Lock went".into());
    }
    Ok(before)
}

/// The keyboard's mapping once the remap is undone: Caps Lock back to
/// `before`, the rest as it is now. `None` while Caps Lock isn't F18 there,
/// so nothing that isn't Hootkey's is changed.
pub fn undo(live: &Mapping, before: Option<i64>) -> Option<Mapping> {
    live.has_remap().then(|| live.with_caps(before))
}

/// The keyboard's mapping with the remap: the rest as it is now. `None`
/// while Caps Lock is F18 there already.
pub fn redo(live: &Mapping) -> Option<Mapping> {
    (!live.has_remap()).then(|| live.merged())
}

/// Where Caps Lock goes on the keyboards that don't map it to F18, which
/// the remap is about to replace. `None` inside when it goes nowhere. An
/// error when they disagree, or when every keyboard maps it to F18.
pub fn replaced(keyboards: &[Mapping]) -> Result<Option<i64>, String> {
    let mut found: Option<Option<i64>> = None;
    for m in keyboards.iter().filter(|m| !m.has_remap()) {
        match found {
            Some(before) if before != m.caps() => {
                return Err(format!(
                    "the keyboards map Caps Lock differently ({} and {})",
                    describe(before),
                    describe(m.caps())
                ));
            }
            _ => found = Some(m.caps()),
        }
    }
    found.ok_or_else(|| "every keyboard maps Caps Lock to F18 already".into())
}

/// Before a remap starts: where Caps Lock went before it, and whether that
/// must be saved first. `saved` is this run's own file, if it has one.
/// - Another key going to F18 refuses it: the tap would take that key for
///   Caps Lock.
/// - With no keyboard mapping Caps Lock to F18, what Caps Lock goes to now
///   is the one, saved afresh: an older file of this run's is out of date.
/// - With one that does, only this run's own file says where Caps Lock went
///   before, and only if every keyboard without F18 agrees with it: one
///   saved destination stands for every keyboard, so one that went
///   elsewhere meanwhile would be put back to the wrong key. Without a
///   file, or with one that can't be read, it is refused: the F18 was left
///   by a run whose remap wasn't put back, and saving it as the original
///   would keep Caps Lock F18 for good.
///
/// Run on the very mappings a write is built from, and again on those of a
/// second try, so that what is saved is what the write replaces.
pub fn plan(
    keyboards: &[Mapping],
    saved: Option<Result<Option<i64>, String>>,
) -> Result<(Option<i64>, bool), String> {
    if let Some(src) = keyboards.iter().find_map(Mapping::other_to_f18) {
        return Err(format!(
            "0x{src:X} already goes to F18, and the tap would take it for Caps Lock"
        ));
    }
    if !keyboards.iter().any(Mapping::has_remap) {
        return Ok((replaced(keyboards)?, true));
    }
    match saved {
        Some(Ok(before)) => match keyboards
            .iter()
            .find(|m| !m.has_remap() && m.caps() != before)
        {
            None => Ok((before, false)),
            Some(m) => Err(format!(
                "Caps Lock is F18 on some keyboards, and goes to {} on another rather than to {}, \
                 where the saved entry says it went",
                describe(m.caps()),
                describe(before)
            )),
        },
        Some(Err(e)) => Err(format!(
            "Caps Lock is F18 already, and this run's saved entry can't be read ({e})"
        )),
        None => Err(
            "Caps Lock is F18 already, left by a run whose remap couldn't be put back; \
             that run's file is needed first"
                .into(),
        ),
    }
}

/// Whether a lift that changed some keyboards only must be finished before
/// the remap is planned again: some keyboard still has Caps Lock as F18,
/// owed `before`, while one put back now sends it elsewhere. Planned as it
/// is, that one's new destination would be refused, or, saved, taken for
/// the others' too.
pub fn owed_first(keyboards: &[Mapping], before: Option<i64>) -> bool {
    keyboards.iter().any(Mapping::has_remap)
        && keyboards
            .iter()
            .any(|m| !m.has_remap() && m.caps() != before)
}

/// What a run that ended without putting Caps Lock back left in its file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Leftover {
    /// No file.
    Nothing,
    /// Where Caps Lock went before: it goes back there, wherever it is
    /// still F18.
    Before(Option<i64>),
    /// The file can't be read as one: Caps Lock going to F18 comes out
    /// instead, so Caps Lock is itself.
    Unreadable(String),
}

/// `saved` is the file's bytes, if there is one.
pub fn leftover(saved: Option<&[u8]>) -> Leftover {
    match saved.map(read_form) {
        None => Leftover::Nothing,
        Some(Ok(before)) => Leftover::Before(before),
        Some(Err(e)) => Leftover::Unreadable(e),
    }
}

/// What the tap does with a remapped Caps Lock after `grab.rs` decided: it
/// never reaches an app as F18. The hotkey `grab.rs` swallows itself. Any
/// other press switches caps lock, as Caps Lock would have: Shift + Caps
/// Lock, for example. A key-up or a repeat doesn't, since a real Caps Lock
/// switches on the press only.
pub fn toggles_caps_lock(swallowed: bool, down: bool, repeat: bool) -> bool {
    !swallowed && down && !repeat
}

/// What the tap takes an F18 for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum F18 {
    /// Some other key's: it stays F18.
    Itself,
    /// Caps Lock: `grab.rs` decides.
    CapsLock,
    /// The rest of a press that switched caps lock: swallowed with it.
    Rest,
}

/// The press of a remapped Caps Lock that is down, as the tap follows it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CapsPress {
    /// None is.
    #[default]
    Up,
    /// One that went to `grab.rs`. Its release goes there as Caps Lock too,
    /// even if the mapping was lifted meanwhile, or `grab.rs` would keep
    /// Caps Lock held.
    Held,
    /// One that switched caps lock ([`toggles_caps_lock`]). Its repeats and
    /// its release are swallowed with it, whatever the modifiers do
    /// meanwhile, rather than going to `grab.rs`.
    Switched,
}

impl CapsPress {
    /// Follows an F18 going down or up. `mapped` is whether Caps Lock is F18
    /// now.
    ///
    /// The key-up can get lost: to secure input, say, or while macOS has the
    /// tap switched off. A key-down that isn't a repeat is a new press all
    /// the same, so it ends the one before it, and is Caps Lock's only if
    /// Caps Lock is F18 now.
    pub fn on_f18(&mut self, down: bool, repeat: bool, mapped: bool) -> F18 {
        if down && !repeat {
            *self = Self::Up;
        }
        let before = *self;
        if before == Self::Up && !mapped {
            return F18::Itself;
        }
        if !down {
            *self = Self::Up;
        } else if before == Self::Up {
            *self = Self::Held;
        }
        if before == Self::Switched {
            F18::Rest
        } else {
            F18::CapsLock
        }
    }
}

#[cfg(test)]
mod tests {
    use hootkey_core::Modifiers;

    use super::*;
    use crate::scancode;

    const A_TO_B: (i64, i64) = (0x7_0000_0004, 0x7_0000_0005);
    const A_TO_C: (i64, i64) = (0x7_0000_0004, 0x7_0000_0006);
    const B_TO_C: (i64, i64) = (0x7_0000_0005, 0x7_0000_0006);
    const ESCAPE: i64 = 0x7_0000_0029;
    const RIGHT_CTRL: i64 = 0x7_0000_00E4;

    #[test]
    fn json_round_trips() {
        for m in [
            Mapping::default(),
            Mapping(vec![(CAPS_LOCK_USAGE, F18_USAGE)]),
            Mapping(vec![A_TO_B, (CAPS_LOCK_USAGE, F18_USAGE)]),
            Mapping(vec![(-1, -1)]),
        ] {
            assert_eq!(Mapping::from_json(&m.to_json()), Ok(m));
        }
        // What hidutil takes.
        assert_eq!(
            Mapping(vec![(CAPS_LOCK_USAGE, F18_USAGE)]).to_json(),
            r#"{"UserKeyMapping":[{"HIDKeyboardModifierMappingSrc":30064771129,"HIDKeyboardModifierMappingDst":30064771181}]}"#
        );
    }

    #[test]
    fn caps_lock_is_the_only_entry_changed() {
        let m = Mapping(vec![(CAPS_LOCK_USAGE, ESCAPE), A_TO_B]).merged();
        assert_eq!(m, Mapping(vec![A_TO_B, (CAPS_LOCK_USAGE, F18_USAGE)]));
        assert!(m.has_remap());
        assert_eq!(m.with_caps(None), Mapping(vec![A_TO_B]));
        assert_eq!(m.merged(), m);
        assert_eq!(m.caps(), Some(F18_USAGE));
        assert_eq!(Mapping(vec![A_TO_B]).caps(), None);
    }

    #[test]
    fn a_stranger_file_is_refused() {
        for text in [
            "{\"Other\":[]}",
            "{\"UserKeyMapping\":{}}",
            // An entry with a source only, then one with a destination only:
            // the counts match, but no entry is whole.
            "{\"UserKeyMapping\":[{\"HIDKeyboardModifierMappingSrc\":1},{\"HIDKeyboardModifierMappingDst\":2}]}",
            "{\"UserKeyMapping\":[{\"HIDKeyboardModifierMappingSrc\":1,\"HIDKeyboardModifierMappingDst\":\"2\"}]}",
            "{\"UserKeyMapping\":[{\"HIDKeyboardModifierMappingSrc\":1.5,\"HIDKeyboardModifierMappingDst\":2}]}",
        ] {
            assert!(Mapping::from_json(text).is_err(), "{text}");
        }
        assert_eq!(
            Mapping::from_json("{\"UserKeyMapping\":[]}"),
            Ok(Mapping::default())
        );
    }

    #[test]
    fn a_file_cut_short_is_refused() {
        let whole = Mapping(vec![A_TO_B, (CAPS_LOCK_USAGE, F18_USAGE)]).to_json();
        for end in 1..whole.len() {
            assert!(
                Mapping::from_json(&whole[..end]).is_err(),
                "{}",
                &whole[..end]
            );
        }
        assert!(Mapping::from_json(&whole).is_ok());
    }

    #[test]
    fn the_saved_form_is_where_caps_lock_went() {
        for before in [None, Some(ESCAPE)] {
            assert_eq!(read_form(save_form(before).as_bytes()), Ok(before));
        }
        // A whole mapping, as the first builds saved.
        let old = Mapping(vec![A_TO_B, (CAPS_LOCK_USAGE, ESCAPE)]).to_json();
        assert_eq!(read_form(old.as_bytes()), Ok(Some(ESCAPE)));
        assert!(
            read_form(
                Mapping(vec![(CAPS_LOCK_USAGE, F18_USAGE)])
                    .to_json()
                    .as_bytes()
            )
            .is_err()
        );
        assert!(read_form(b"{\"UserKeyMapping\":[]}\xff").is_err());
    }

    #[test]
    fn another_key_going_to_f18_is_found() {
        assert_eq!(
            Mapping(vec![(RIGHT_CTRL, F18_USAGE)]).other_to_f18(),
            Some(RIGHT_CTRL)
        );
        assert_eq!(
            Mapping(vec![(CAPS_LOCK_USAGE, F18_USAGE), A_TO_B]).other_to_f18(),
            None
        );
    }

    #[test]
    fn undoing_keeps_what_changed_meanwhile() {
        // B -> C was added while Hootkey listened: it stays.
        let live = Mapping(vec![A_TO_B, (CAPS_LOCK_USAGE, F18_USAGE), B_TO_C]);
        assert_eq!(
            undo(&live, Some(ESCAPE)),
            Some(Mapping(vec![A_TO_B, B_TO_C, (CAPS_LOCK_USAGE, ESCAPE)]))
        );
        assert_eq!(undo(&live, None), Some(Mapping(vec![A_TO_B, B_TO_C])));
        // Caps Lock isn't F18 there: nothing of Hootkey's to undo.
        assert_eq!(undo(&Mapping(vec![A_TO_B]), None), None);
        assert_eq!(undo(&Mapping(vec![(CAPS_LOCK_USAGE, ESCAPE)]), None), None);
    }

    #[test]
    fn redoing_merges_into_the_live_mapping() {
        // A -> B became A -> C while the remap was lifted: A -> C stays.
        let live = Mapping(vec![A_TO_C]);
        assert_eq!(
            redo(&live),
            Some(Mapping(vec![A_TO_C, (CAPS_LOCK_USAGE, F18_USAGE)]))
        );
        assert_eq!(redo(&live.merged()), None);
    }

    #[test]
    fn a_remap_saves_what_it_replaces() {
        let plain = || Mapping(vec![A_TO_B]);
        let escape = || Mapping(vec![(CAPS_LOCK_USAGE, ESCAPE)]);
        let remapped = || plain().merged();
        // Nothing is F18: what is there now is saved, over any older file.
        assert_eq!(plan(&[plain()], None), Ok((None, true)));
        assert_eq!(plan(&[escape()], Some(Ok(None))), Ok((Some(ESCAPE), true)));
        assert!(plan(&[escape(), plain()], None).is_err());
        // Something is F18: only this run's own file says what it replaced.
        assert_eq!(
            plan(&[remapped(), escape()], Some(Ok(Some(ESCAPE)))),
            Ok((Some(ESCAPE), false))
        );
        assert_eq!(
            plan(&[remapped(), remapped()], Some(Ok(Some(ESCAPE)))),
            Ok((Some(ESCAPE), false))
        );
        // A keyboard without F18 that went elsewhere meanwhile: the saved
        // entry isn't its, so it's refused rather than put back wrong.
        let right_ctrl = || Mapping(vec![(CAPS_LOCK_USAGE, RIGHT_CTRL)]);
        assert!(plan(&[remapped(), right_ctrl()], Some(Ok(Some(ESCAPE)))).is_err());
        assert!(plan(&[remapped()], None).is_err());
        assert!(plan(&[remapped()], Some(Err("bad".into()))).is_err());
        // Another key going to F18.
        assert!(plan(&[Mapping(vec![(RIGHT_CTRL, F18_USAGE)])], None).is_err());
        assert!(replaced(&[remapped()]).is_err());
    }

    #[test]
    fn a_partial_lift_is_finished_before_a_new_destination_counts() {
        let escape = || Mapping(vec![(CAPS_LOCK_USAGE, ESCAPE)]);
        let remapped = || Mapping::default().merged();
        // Keyboard B was put back and then set to Escape; A is still F18,
        // owed "itself".
        assert!(owed_first(&[remapped(), escape()], None));
        // B agrees with what A is owed, or every keyboard is one way.
        assert!(!owed_first(&[remapped(), escape()], Some(ESCAPE)));
        assert!(!owed_first(&[escape(), escape()], None));
        assert!(!owed_first(&[remapped(), remapped()], None));
    }

    #[test]
    fn a_leftover_file_says_what_goes_back() {
        assert_eq!(leftover(None), Leftover::Nothing);
        assert_eq!(
            leftover(Some(save_form(Some(ESCAPE)).as_bytes())),
            Leftover::Before(Some(ESCAPE))
        );
        assert_eq!(
            leftover(Some(save_form(None).as_bytes())),
            Leftover::Before(None)
        );
        // Not UTF-8, or not JSON: the same fallback.
        assert!(matches!(
            leftover(Some(b"\xff\xfe")),
            Leftover::Unreadable(_)
        ));
        assert!(matches!(
            leftover(Some(b"garbage")),
            Leftover::Unreadable(_)
        ));
    }

    #[test]
    fn only_caps_lock_alone_or_with_modifiers_needs_the_remap() {
        assert!(needs_remap(Hotkey::CAPS_LOCK));
        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::NONE
        };
        assert!(needs_remap(Hotkey {
            modifiers: ctrl,
            key: PhysicalKey::CapsLock
        }));
        assert!(!needs_remap(Hotkey::CMD_SHIFT_SPACE));
    }

    #[test]
    fn a_remapped_caps_lock_is_caps_lock_to_the_grab() {
        assert_eq!(scancode::to_physical(CAPS_LOCK_SCAN), PhysicalKey::CapsLock);
    }

    #[test]
    fn caps_lock_switches_on_a_passed_press_only() {
        // The hotkey: swallowed by grab.rs, no switch.
        assert!(!toggles_caps_lock(true, true, false));
        // Shift + Caps Lock: passed by grab.rs.
        assert!(toggles_caps_lock(false, true, false));
        assert!(!toggles_caps_lock(false, true, true));
        assert!(!toggles_caps_lock(false, false, false));
        assert!(!toggles_caps_lock(true, false, false));
    }

    /// An F18's press, a repeat of it and its release, as `on_f18` takes
    /// them.
    const PRESS: (bool, bool) = (true, false);
    const REPEAT: (bool, bool) = (true, true);
    const RELEASE: (bool, bool) = (false, false);

    /// What each of `events` is taken for, with Caps Lock `mapped` or not.
    fn follow(press: &mut CapsPress, mapped: bool, events: &[(bool, bool)]) -> Vec<F18> {
        events
            .iter()
            .map(|&(down, repeat)| press.on_f18(down, repeat, mapped))
            .collect()
    }

    /// After Shift + Caps Lock switched caps lock, with the key still down.
    fn switched() -> CapsPress {
        let mut press = CapsPress::default();
        assert_eq!(follow(&mut press, true, &[PRESS]), [F18::CapsLock]);
        assert_eq!(press, CapsPress::Held);
        CapsPress::Switched
    }

    #[test]
    fn the_rest_of_a_press_that_switched_caps_lock_is_swallowed() {
        let mut press = switched();
        assert_eq!(
            follow(&mut press, true, &[REPEAT, REPEAT, RELEASE]),
            [F18::Rest; 3]
        );
        assert_eq!(
            follow(&mut press, true, &[PRESS, REPEAT, RELEASE]),
            [F18::CapsLock; 3],
            "the next press"
        );
        // A lift while it's down: the rest of it is still swallowed.
        let mut press = switched();
        assert_eq!(
            follow(&mut press, false, &[REPEAT, RELEASE, PRESS]),
            [F18::Rest, F18::Rest, F18::Itself]
        );
    }

    #[test]
    fn a_lost_key_up_does_not_swallow_the_press_after_a_switch() {
        let mut press = switched();
        assert_eq!(
            follow(&mut press, true, &[REPEAT, PRESS, REPEAT, RELEASE]),
            [F18::Rest, F18::CapsLock, F18::CapsLock, F18::CapsLock]
        );
        assert_eq!(press, CapsPress::Up);
    }

    #[test]
    fn a_press_that_began_as_caps_lock_stays_caps_lock_through_a_lift() {
        let mut press = CapsPress::default();
        follow(&mut press, true, &[PRESS]);
        assert_eq!(
            follow(&mut press, false, &[REPEAT, RELEASE]),
            [F18::CapsLock; 2]
        );
    }

    #[test]
    fn a_lost_key_up_does_not_make_another_keys_f18_caps_lock() {
        // The key-up was lost to secure input, which lifted the mapping too.
        for mut press in [CapsPress::Held, CapsPress::Switched] {
            assert_eq!(
                follow(&mut press, false, &[PRESS, REPEAT, RELEASE]),
                [F18::Itself; 3]
            );
        }
    }
}

// SPDX-License-Identifier: GPL-3.0-or-later
//! An invoke from its hotkey to its line in `invokes.jsonl`: it starts as
//! the hints show, counts the keys typed, and ends once. Either the engine
//! ends it, by what a key or the mouse did ([`Lifecycle::handled`]), or the
//! app takes its hints down ([`Lifecycle::take_down`]), above all when it
//! stops them ([`Lifecycle::stop`]).
//!
//! The same for both apps, and platform-free, so that it is tested
//! everywhere. What each adds is its own (`win/mod.rs`, `mac/app.rs`): where
//! a click went, the log line, and when the hints have to go.

#![forbid(unsafe_code)]

use std::sync::mpsc::Receiver;

use hootkey_core::Timestamp;
use hootkey_engine::{Engine, EngineError, Outcome};
use hootkey_input::{HookEvent, KeyboardGrab};
use hootkey_overlay::{OverlayRenderer, Presented};

use crate::invokes::{Composing, Ended, Ending, Invoke, InvokeRecord, MarkerSeen, Target};

/// Once the engine and its hook are gone: what the hook sent and wasn't
/// handled yet belongs to that engine, not to the next start's, which would
/// show hints for its hotkey without the keyboard grabbed.
pub fn drop_waiting(events: &Receiver<HookEvent>) {
    let dropped = events.try_iter().count();
    if dropped > 0 {
        tracing::debug!(dropped, "key presses from the stopped hook");
    }
}

/// An invoke whose hints are up, as it was at its hotkey.
#[derive(Debug)]
pub struct Pending<T> {
    pub invoke: Invoke,
    pub composing: Option<Composing>,
    /// Whether vision ran at its hotkey. It may go on or off before the
    /// hints do.
    pub vision: bool,
    /// What the app keeps with it until it ends.
    pub kept: T,
}

/// An invoke that ended, for its line.
#[derive(Debug)]
pub struct Finished<T> {
    pub record: InvokeRecord,
    pub kept: T,
}

/// The invoke whose hints are up, if any, with the frames and markers that
/// time it.
#[derive(Debug)]
pub struct Lifecycle<T> {
    pending: Option<Pending<T>>,
    presented: Receiver<Presented>,
    seen: Receiver<MarkerSeen>,
}

impl<T> Lifecycle<T> {
    pub fn new(presented: Receiver<Presented>, seen: Receiver<MarkerSeen>) -> Self {
        Self {
            pending: None,
            presented,
            seen,
        }
    }

    /// The engine showed `pending`'s hints, or had none to show: that has a
    /// line too, so it says why when accessibility had nothing (D-077).
    pub fn start(&mut self, pending: Pending<T>) {
        self.pending = Some(pending);
    }

    pub fn pending(&self) -> Option<&Pending<T>> {
        self.pending.as_ref()
    }

    /// What the engine made of a key or the mouse. Counts a key typed, and
    /// keeps where the hint acted on came from. Gives the outcome to
    /// [`Self::finish`] the invoke with, if this ended it.
    pub fn handled(&mut self, result: &Result<Outcome, EngineError>) -> Option<Ending> {
        let typed = matches!(
            result,
            Ok(Outcome::Narrowed { .. }
                | Outcome::NoMatch
                | Outcome::Clicked { .. }
                | Outcome::Stale { .. })
                // With hints up, only a key's action can fail.
                | Err(_)
        );
        if typed && let Some(p) = &mut self.pending {
            p.invoke.keys += 1;
        }
        match result {
            Ok(
                Outcome::Ignored
                | Outcome::Shown { .. }
                | Outcome::Narrowed { .. }
                | Outcome::NoMatch,
            ) => None,
            Ok(Outcome::Clicked { action, source, .. }) => {
                if let Some(p) = &mut self.pending {
                    p.invoke.source = Some(*source);
                }
                Some((*action).into())
            }
            Ok(Outcome::Stale { .. }) => Some(Ending::Stale),
            Ok(Outcome::Cancelled) => Some(Ending::Cancel),
            Ok(Outcome::Mouse) => Some(Ending::Mouse),
            Ok(Outcome::NothingToHint) => Some(Ending::Nothing),
            Err(_) => Some(Ending::Error),
        }
    }

    /// Ends the invoke, `at` then, with `outcome` and where its action went.
    /// `None` if none is up, so that one ended twice, as by the watchdog's
    /// release and then a stop, still gets one line.
    pub fn finish(
        &mut self,
        outcome: Ending,
        at: Timestamp,
        target: Target,
    ) -> Option<Finished<T>> {
        // Read even with none up, so that they don't pile up.
        let presented: Vec<Presented> = self.presented.try_iter().collect();
        let seen: Vec<MarkerSeen> = self.seen.try_iter().collect();
        let p = self.pending.take()?;
        let ended = Ended {
            outcome,
            at,
            target,
            composing: p.composing,
            vision: p.vision,
        };
        Some(Finished {
            record: p.invoke.record(ended, &presented, &seen),
            kept: p.kept,
        })
    }

    /// Takes down the hints that `engine` has up, for a reason that isn't a
    /// key or the mouse, and ends their invoke with `outcome`. `None`, and
    /// nothing done, if none are up.
    pub fn take_down<A, I, O: OverlayRenderer, K: KeyboardGrab, G, L>(
        &mut self,
        engine: &mut Engine<A, I, O, K, G, L>,
        outcome: Ending,
    ) -> Option<Finished<T>> {
        if !engine.is_showing() {
            return None;
        }
        engine.cancel();
        self.finish(outcome, Timestamp::now(), Target::default())
    }

    /// [`Self::take_down`] before the app drops `engine`, for whatever
    /// reason: hints still up then are a cancel (#90). None are for a choice
    /// in the tray or menu bar, whose click ended them first.
    pub fn stop<A, I, O: OverlayRenderer, K: KeyboardGrab, G, L>(
        &mut self,
        engine: &mut Engine<A, I, O, K, G, L>,
    ) -> Option<Finished<T>> {
        self.take_down(engine, Ending::Cancel)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Sender, channel};
    use std::time::Duration;

    use hootkey_a11y::mock::MockA11y;
    use hootkey_core::{
        DEFAULT_ALPHABET, Element, GlobalPoint, Modifiers, Monitor, MonitorId, PhysicalKey, Rect,
        Role, Source,
    };
    use hootkey_engine::{Action, Config, Parts};
    use hootkey_gaze::NoGaze;
    use hootkey_input::mock::{MockInjector, MockKeyboard, QwertyLayout};
    use hootkey_input::{HookEvent, Hotkey, InputError, KeyboardLayout};
    use hootkey_overlay::mock::MockOverlay;

    use super::*;
    use crate::invokes::HintSource;

    const MONITOR: MonitorId = MonitorId(5);

    /// An app's part: the engine on mocks, and what a hook event does to
    /// the invoke, as in both apps.
    struct App {
        engine: Engine<MockA11y, MockInjector, MockOverlay, MockKeyboard, NoGaze, QwertyLayout>,
        keyboard: MockKeyboard,
        events: Receiver<HookEvent>,
        presented: Sender<Presented>,
        invoke: Lifecycle<u32>,
        /// What would go to `invokes.jsonl`.
        lines: Vec<InvokeRecord>,
        hotkeys: u32,
    }

    fn app(buttons: i32) -> App {
        let a11y = MockA11y::new();
        let button = |i| {
            let bounds = Rect::new(100 + 200 * i, 100, 80, 30);
            Element {
                monitor: MONITOR,
                bounds,
                click_point: bounds.center(),
                source: Source::Accessibility,
                confidence: 1.0,
                role: Role::Button,
            }
        };
        a11y.set_elements(MONITOR, (0..buttons).map(button).collect());
        let (tx, events) = channel();
        let mut keyboard = MockKeyboard::new();
        keyboard.start(Hotkey::CAPS_LOCK, tx).unwrap();
        let parts = Parts {
            a11y,
            injector: MockInjector::new(GlobalPoint::new(200.0, 200.0)),
            overlay: MockOverlay::new(),
            keyboard: keyboard.clone(),
            gaze: NoGaze,
            layout: QwertyLayout,
        };
        let monitors = vec![Monitor {
            id: MONITOR,
            name: "DISPLAY5".into(),
            size_px: (2560, 1440),
            scale: 1.0,
            origin: GlobalPoint::new(0.0, 0.0),
            px_per_global: 1.0,
            primary: true,
        }];
        let (presented, presented_rx) = channel();
        App {
            engine: Engine::new(Config::default(), monitors, parts).unwrap(),
            keyboard,
            events,
            presented,
            invoke: Lifecycle::new(presented_rx, channel().1),
            lines: Vec::new(),
            hotkeys: 0,
        }
    }

    impl App {
        fn press(&mut self, key: PhysicalKey) {
            self.keyboard.press(key, Modifiers::NONE);
            let events: Vec<HookEvent> = self.events.try_iter().collect();
            for e in events {
                self.handle(e);
            }
        }

        /// The only hint's key, and one that matches no label.
        fn keys(&self) -> (PhysicalKey, PhysicalKey) {
            let hints = self.engine.hints_up();
            assert_eq!(hints.len(), 1, "one hint's label is one key");
            let prints = |k: &PhysicalKey| {
                QwertyLayout
                    .label(*k)
                    .is_some_and(|c| hints[0].0.eq_ignore_ascii_case(&c.to_string()))
            };
            let label = *DEFAULT_ALPHABET.iter().find(|k| prints(k)).unwrap();
            let other = *DEFAULT_ALPHABET.iter().find(|k| !prints(k)).unwrap();
            (label, other)
        }

        fn handle(&mut self, e: HookEvent) {
            let result = self.engine.handle(e);
            if matches!(result, Ok(Outcome::Shown { .. } | Outcome::NothingToHint))
                && let Some(stats) = self.engine.last_invoke()
            {
                self.hotkeys += 1;
                self.invoke.start(Pending {
                    invoke: Invoke::new(stats, Timestamp::now(), || Some("Finder".into())),
                    composing: None,
                    vision: false,
                    kept: self.hotkeys,
                });
            }
            if let Some(outcome) = self.invoke.handled(&result) {
                let f = self
                    .invoke
                    .finish(outcome, Timestamp::now(), Target::default());
                self.write(f);
            }
        }

        fn write(&mut self, f: Option<Finished<u32>>) {
            if let Some(f) = f {
                assert_eq!(f.kept, self.hotkeys, "kept with its own invoke");
                self.lines.push(f.record);
            }
        }

        fn take_down(&mut self, outcome: Ending) {
            let f = self.invoke.take_down(&mut self.engine, outcome);
            self.write(f);
        }

        fn stop(&mut self) {
            let f = self.invoke.stop(&mut self.engine);
            self.write(f);
        }

        fn outcomes(&self) -> Vec<Ending> {
            self.lines.iter().map(|r| r.outcome).collect()
        }
    }

    #[test]
    fn what_a_stopped_hook_sent_never_reaches_the_next_engine() {
        let mut app = app(3);
        let key = |k| {
            app.keyboard.press(k, Modifiers::NONE);
        };
        key(PhysicalKey::CapsLock);
        key(PhysicalKey::KeyA);
        drop_waiting(&app.events);
        // The next hook sends on the same channel.
        app.press(PhysicalKey::KeyA);
        assert!(!app.engine.is_showing());
        app.press(PhysicalKey::CapsLock);
        assert!(app.engine.is_showing());
        assert_eq!(app.hotkeys, 1);
    }

    #[test]
    fn stopping_with_hints_up_is_one_cancel() {
        let mut app = app(3);
        app.press(PhysicalKey::CapsLock);
        assert!(app.engine.is_showing() && app.keyboard.is_grabbed());
        app.stop();
        assert!(!app.engine.is_showing(), "the hints are down");
        assert!(!app.keyboard.is_grabbed(), "and the keys reach the apps");
        assert_eq!(app.outcomes(), [Ending::Cancel]);
        assert_eq!((app.lines[0].hints, app.lines[0].keys), (3, 0));
        // As a quit does, which stops again once the loop has ended.
        app.stop();
        assert_eq!(app.outcomes(), [Ending::Cancel]);
    }

    #[test]
    fn stopping_without_hints_up_is_no_line() {
        let mut app = app(1);
        app.stop();
        assert!(app.lines.is_empty());
        // Nor is there a second one once a click has ended the invoke.
        app.press(PhysicalKey::CapsLock);
        let (label, _) = app.keys();
        app.press(label);
        app.stop();
        assert_eq!(app.outcomes(), [Ending::Click]);
    }

    #[test]
    fn an_invoke_that_was_released_gets_no_second_line_from_a_stop() {
        let mut app = app(3);
        app.press(PhysicalKey::CapsLock);
        // The watchdog, while the main thread hung. The engine learns of it
        // from the app.
        app.keyboard.set_grabbed(false);
        app.take_down(Ending::Released);
        app.take_down(Ending::Released);
        app.stop();
        assert_eq!(app.outcomes(), [Ending::Released]);
        // And the next invoke is its own.
        app.press(PhysicalKey::CapsLock);
        app.stop();
        assert_eq!(app.outcomes(), [Ending::Released, Ending::Cancel]);
    }

    #[test]
    fn the_keys_typed_and_the_hints_source_are_in_the_line() {
        let mut app = app(1);
        app.press(PhysicalKey::CapsLock);
        assert_eq!(app.invoke.pending().map(|p| p.kept), Some(1));
        let (label, other) = app.keys();
        app.press(other);
        assert!(app.lines.is_empty(), "the hints stay up");
        app.press(label);
        assert!(app.invoke.pending().is_none());
        let r = &app.lines[0];
        assert_eq!((r.outcome, r.keys), (Ending::Click, 2));
        assert_eq!(r.source, Some(HintSource::A11y));
    }

    #[test]
    fn the_hotkey_again_is_a_cancel_and_nothing_to_hint_has_a_line() {
        let mut some = app(3);
        some.press(PhysicalKey::CapsLock);
        some.press(PhysicalKey::CapsLock);
        assert_eq!(some.outcomes(), [Ending::Cancel]);
        assert_eq!(some.lines[0].keys, 0, "the hotkey isn't a typed key");

        let mut none = app(0);
        none.press(PhysicalKey::CapsLock);
        none.stop();
        assert_eq!(none.outcomes(), [Ending::Nothing]);
    }

    #[test]
    fn each_way_the_engine_ends_an_invoke_has_its_name() {
        let mut app = app(0);
        let at = GlobalPoint::new(1.0, 1.0);
        let clicked = |action| Outcome::Clicked {
            at,
            action,
            source: Source::Vision,
        };
        let mut name = |r| app.invoke.handled(&r);
        assert_eq!(name(Ok(clicked(Action::Click))), Some(Ending::Click));
        assert_eq!(name(Ok(clicked(Action::Move))), Some(Ending::Move));
        assert_eq!(name(Ok(Outcome::Stale { at })), Some(Ending::Stale));
        assert_eq!(name(Ok(Outcome::Cancelled)), Some(Ending::Cancel));
        assert_eq!(name(Ok(Outcome::Mouse)), Some(Ending::Mouse));
        assert_eq!(name(Ok(Outcome::NothingToHint)), Some(Ending::Nothing));
        let failed = EngineError::Input(InputError::AlreadyStarted);
        assert_eq!(name(Err(failed)), Some(Ending::Error));
        let shown = Outcome::Shown {
            hints: 1,
            target: MONITOR,
        };
        for goes_on in [
            shown,
            Outcome::Narrowed { remaining: 2 },
            Outcome::NoMatch,
            Outcome::Ignored,
        ] {
            assert_eq!(name(Ok(goes_on)), None, "{goes_on:?}");
        }
    }

    #[test]
    fn a_label_whose_click_failed_counts_as_typed() {
        let mut app = app(1);
        app.press(PhysicalKey::CapsLock);
        let failed = EngineError::Input(InputError::CursorNotThere);
        assert_eq!(app.invoke.handled(&Err(failed)), Some(Ending::Error));
        assert_eq!(app.invoke.pending().unwrap().invoke.keys, 1);
    }

    #[test]
    fn a_stopped_invoke_has_the_frames_shown_since_the_last() {
        let mut app = app(3);
        app.press(PhysicalKey::CapsLock);
        let shown = app.invoke.pending().unwrap().invoke.stats.shown;
        let at = shown.saturating_add(Duration::from_millis(4));
        app.presented
            .send(Presented {
                monitor: MONITOR,
                at,
                drawn: true,
                show: 1,
            })
            .unwrap();
        app.stop();
        app.press(PhysicalKey::CapsLock);
        app.stop();
        assert!(app.lines[0].t1_ms.is_some_and(|t| t >= 4.0));
        assert_eq!(app.lines[1].t1_ms, None, "the first one's frame is used up");
    }
}

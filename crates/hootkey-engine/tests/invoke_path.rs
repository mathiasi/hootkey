// SPDX-License-Identifier: GPL-3.0-or-later
//! The whole invoke path on mocks: hotkey → snapshot → labels → overlay →
//! typed keys → click.
#![expect(clippy::unwrap_used, reason = "test helpers should fail loudly")]

use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use hootkey_a11y::geom::ScreenRect;
use hootkey_a11y::mock::MockA11y;
use hootkey_a11y::{Unavailable, Under};
use hootkey_core::merge::VisionBox;
use hootkey_core::{
    Element, GlobalPoint, Modifiers, Monitor, MonitorId, PhysicalKey, Point, Rect, Role, Source,
    StackedWindow, Timestamp, WindowStack,
};
use hootkey_engine::{Action, Actions, ChosenBy, Config, Engine, EngineError, Outcome, Parts};
use hootkey_gaze::mock::MockGaze;
use hootkey_gaze::{GazeEstimate, MonitorOrder};
use hootkey_input::mock::{InputCall, InputLog, MockInjector, MockKeyboard, QwertyLayout};
use hootkey_input::{HookEvent, Hotkey, InputError, InputInjector, KeyboardGrab, MouseButton};
use hootkey_overlay::Presented;
use hootkey_overlay::mock::{MockOverlay, OverlayCall, OverlayLog};
use hootkey_vision::{Refresh, VisionSnapshot};

// The primary dev machine: DISPLAY6 left of the primary DISPLAY5.
const LEFT: MonitorId = MonitorId(6);
const PRIMARY: MonitorId = MonitorId(5);
const HOTKEY: Hotkey = Hotkey {
    modifiers: Modifiers {
        ctrl: true,
        alt: true,
        ..Modifiers::NONE
    },
    key: PhysicalKey::Semicolon,
};

fn monitor(id: MonitorId, x: f64, primary: bool) -> Monitor {
    Monitor {
        id,
        name: format!("DISPLAY{}", id.0),
        size_px: (2560, 1440),
        scale: 1.0,
        origin: GlobalPoint::new(x, 0.0),
        px_per_global: 1.0,
        primary,
    }
}

/// Button `i` on `monitor`: 80x30 at x = 100 + 200i, so its centre is (140 + 200i, 115).
fn button(monitor: MonitorId, i: i32) -> Element {
    let bounds = Rect::new(100 + 200 * i, 100, 80, 30);
    Element {
        monitor,
        bounds,
        click_point: bounds.center(),
        source: Source::Accessibility,
        confidence: 1.0,
        role: Role::Button,
    }
}

struct Rig {
    engine: Engine<MockA11y, MockInjector, MockOverlay, MockKeyboard, MockGaze, QwertyLayout>,
    keyboard: MockKeyboard,
    events: Receiver<HookEvent>,
    input: InputLog,
    overlay: OverlayLog,
}

fn rig(primary_buttons: i32, left_buttons: i32, gaze: Option<MonitorId>) -> Rig {
    // On PRIMARY, nearest to its button 0, then 1, 2, ...
    rig_at(
        primary_buttons,
        left_buttons,
        gaze,
        GlobalPoint::new(200.0, 200.0),
    )
}

fn rig_at(
    primary_buttons: i32,
    left_buttons: i32,
    gaze: Option<MonitorId>,
    cursor: GlobalPoint,
) -> Rig {
    rig_full(
        primary_buttons,
        left_buttons,
        gaze,
        cursor,
        Config::default(),
    )
}

fn rig_full(
    primary_buttons: i32,
    left_buttons: i32,
    gaze: Option<MonitorId>,
    cursor: GlobalPoint,
    config: Config,
) -> Rig {
    let a11y = MockA11y::new();
    a11y.set_elements(
        PRIMARY,
        (0..primary_buttons).map(|i| button(PRIMARY, i)).collect(),
    );
    a11y.set_elements(LEFT, (0..left_buttons).map(|i| button(LEFT, i)).collect());

    let injector = MockInjector::new(cursor);
    let overlay = MockOverlay::new();
    let (input, overlay_log) = (injector.log(), overlay.log());

    let (tx, events) = channel();
    let mut keyboard = MockKeyboard::new();
    keyboard.start(HOTKEY, tx).unwrap();

    let gaze = MockGaze::new(gaze.map(|monitor| GazeEstimate {
        monitor,
        confidence: 0.9,
        yaw_deg: 0.0,
        pitch_deg: 0.0,
        at: Timestamp::now(),
        order: MonitorOrder::new([monitor]),
    }));

    let monitors = vec![monitor(LEFT, -2560.0, false), monitor(PRIMARY, 0.0, true)];
    let parts = Parts {
        a11y,
        injector,
        overlay,
        keyboard: keyboard.clone(),
        gaze,
        layout: QwertyLayout,
    };
    let engine = Engine::new(config, monitors, parts).unwrap();
    Rig {
        engine,
        keyboard,
        events,
        input,
        overlay: overlay_log,
    }
}

impl Rig {
    /// `None` when the hook let the key through to the focused app.
    fn press(&mut self, key: PhysicalKey) -> Option<Outcome> {
        self.press_with(key, Modifiers::NONE)
    }

    fn press_with(&mut self, key: PhysicalKey, modifiers: Modifiers) -> Option<Outcome> {
        if !self.keyboard.press(key, modifiers) {
            return None;
        }
        let event = self.events.try_recv().unwrap();
        Some(self.engine.handle(event).unwrap())
    }

    fn hotkey(&mut self) -> Option<Outcome> {
        self.press_with(HOTKEY.key, HOTKEY.modifiers)
    }

    /// The user's mouse; `None` when the hook didn't report it.
    fn mouse(&mut self) -> Option<Outcome> {
        if !self.keyboard.mouse() {
            return None;
        }
        let event = self.events.try_recv().unwrap();
        Some(self.engine.handle(event).unwrap())
    }

    /// What the engine makes of the oldest event it hasn't handled.
    fn next(&mut self) -> Outcome {
        let event = self.events.try_recv().unwrap();
        self.engine.handle(event).unwrap()
    }

    /// What the provider finds on top at every point from now.
    fn set_under(&self, under: Option<Under>) {
        self.engine.parts().a11y.set_under(under);
    }

    fn shown_on(&self) -> Vec<(MonitorId, usize)> {
        self.overlay
            .calls()
            .into_iter()
            .filter_map(|c| match c {
                OverlayCall::Show { monitor, hints } => Some((monitor, hints.len())),
                _ => None,
            })
            .collect()
    }
}

#[test]
fn hotkey_shows_hints_on_every_monitor_and_grabs_the_keyboard() {
    let mut rig = rig(3, 2, None);

    assert_eq!(
        rig.hotkey(),
        Some(Outcome::Shown {
            hints: 5,
            target: PRIMARY
        })
    );
    assert!(rig.keyboard.is_grabbed());
    assert_eq!(rig.shown_on(), vec![(PRIMARY, 3), (LEFT, 2)]);
}

#[test]
fn typing_a_label_clicks_its_element_and_releases_everything() {
    let mut rig = rig(3, 2, None);
    rig.hotkey();

    // The cursor's monitor goes first, so "a" is PRIMARY's first button.
    let at = GlobalPoint::new(140.0, 115.0);
    assert_eq!(
        rig.press(PhysicalKey::KeyA),
        Some(Outcome::Clicked {
            at,
            action: Action::Click,
            source: Source::Accessibility,
        })
    );
    assert_eq!(
        rig.input.calls(),
        vec![
            InputCall::MoveTo(at),
            InputCall::Click(MouseButton::Left, 1)
        ]
    );
    assert!(!rig.keyboard.is_grabbed());
    assert_eq!(rig.overlay.calls().last(), Some(&OverlayCall::HideAll));
}

#[test]
fn clicks_on_the_left_monitor_use_negative_global_coordinates() {
    let mut rig = rig(3, 2, None);
    rig.hotkey();

    // A, S, D go to PRIMARY. On LEFT, button 1 (x = -2220) is nearer the
    // cursor than button 0 (x = -2420), so it gets F and button 0 gets J.
    assert_eq!(
        rig.press(PhysicalKey::KeyJ),
        Some(Outcome::Clicked {
            at: GlobalPoint::new(-2420.0, 115.0),
            action: Action::Click,
            source: Source::Accessibility,
        })
    );
}

#[test]
fn the_gazed_monitor_gets_the_first_labels() {
    let mut rig = rig(3, 2, Some(LEFT));

    assert_eq!(
        rig.hotkey(),
        Some(Outcome::Shown {
            hints: 5,
            target: LEFT
        })
    );
    // LEFT's button nearest the cursor gets A.
    assert_eq!(
        rig.press(PhysicalKey::KeyA),
        Some(Outcome::Clicked {
            at: GlobalPoint::new(-2220.0, 115.0),
            action: Action::Click,
            source: Source::Accessibility,
        })
    );
}

#[test]
fn the_element_nearest_the_cursor_gets_the_first_label() {
    // The cursor sits on PRIMARY's button 2.
    let mut rig = rig_at(3, 0, None, GlobalPoint::new(540.0, 115.0));
    rig.hotkey();

    assert_eq!(
        rig.press(PhysicalKey::KeyA),
        Some(Outcome::Clicked {
            at: GlobalPoint::new(540.0, 115.0),
            action: Action::Click,
            source: Source::Accessibility,
        })
    );
}

#[test]
fn two_key_labels_narrow_then_click() {
    // 12 elements with the ten default keys: nine single keys (A S D F J K L
    // ; G) for the nearest nine, then HA HS HD. PRIMARY's button 9 gets HA,
    // and LEFT's buttons 1 and 0 get HS and HD.
    let mut rig = rig(10, 2, None);
    rig.hotkey();

    assert_eq!(
        rig.press(PhysicalKey::KeyH),
        Some(Outcome::Narrowed { remaining: 3 })
    );
    assert_eq!(
        rig.press(PhysicalKey::Backspace),
        Some(Outcome::Narrowed { remaining: 12 })
    );
    rig.press(PhysicalKey::KeyH);
    assert_eq!(
        rig.press(PhysicalKey::KeyS),
        Some(Outcome::Clicked {
            at: GlobalPoint::new(-2220.0, 115.0),
            action: Action::Click,
            source: Source::Accessibility,
        })
    );
}

#[test]
fn a_single_key_label_clicks_even_when_longer_labels_exist() {
    let mut rig = rig(10, 2, None);
    rig.hotkey();

    assert_eq!(
        rig.press(PhysicalKey::KeyA),
        Some(Outcome::Clicked {
            at: GlobalPoint::new(140.0, 115.0),
            action: Action::Click,
            source: Source::Accessibility,
        })
    );
}

#[test]
fn escape_cancels_without_clicking() {
    let mut rig = rig(3, 2, None);
    rig.hotkey();

    assert_eq!(rig.press(PhysicalKey::Escape), Some(Outcome::Cancelled));
    assert!(rig.input.calls().is_empty());
    assert!(!rig.keyboard.is_grabbed());
}

#[test]
fn backspace_with_nothing_typed_cancels() {
    let mut rig = rig(3, 2, None);
    rig.hotkey();

    assert_eq!(rig.press(PhysicalKey::Backspace), Some(Outcome::Cancelled));
    assert!(rig.input.calls().is_empty());
    assert!(!rig.keyboard.is_grabbed());
}

#[test]
fn backspace_after_taking_back_every_key_cancels() {
    let mut rig = rig(10, 2, None);
    rig.hotkey();

    assert_eq!(
        rig.press(PhysicalKey::KeyH),
        Some(Outcome::Narrowed { remaining: 3 })
    );
    assert_eq!(
        rig.press(PhysicalKey::Backspace),
        Some(Outcome::Narrowed { remaining: 12 })
    );
    assert!(rig.keyboard.is_grabbed());
    assert_eq!(rig.press(PhysicalKey::Backspace), Some(Outcome::Cancelled));
    assert!(rig.input.calls().is_empty());
    assert!(!rig.keyboard.is_grabbed());
}

#[test]
fn the_hotkey_again_toggles_hints_off() {
    let mut rig = rig(3, 2, None);
    rig.hotkey();

    assert_eq!(rig.hotkey(), Some(Outcome::Cancelled));
    assert!(!rig.keyboard.is_grabbed());
}

#[test]
fn a_key_matching_no_label_keeps_the_hints_up() {
    let mut rig = rig(3, 2, None);
    rig.hotkey();

    assert_eq!(rig.press(PhysicalKey::KeyZ), Some(Outcome::NoMatch));
    assert!(rig.keyboard.is_grabbed());
}

#[test]
fn the_users_mouse_takes_the_hints_down_and_lets_keys_through() {
    let mut rig = rig(3, 2, None);
    rig.hotkey();

    assert_eq!(rig.mouse(), Some(Outcome::Mouse));
    assert!(!rig.engine.is_showing());
    assert!(!rig.keyboard.is_grabbed());
    assert_eq!(rig.overlay.calls().last(), Some(&OverlayCall::HideAll));
    assert!(
        rig.input.calls().is_empty(),
        "the user's click is the app's"
    );
    assert_eq!(rig.press(PhysicalKey::KeyA), None);
    assert_eq!(rig.mouse(), None, "not reported without the grab");
}

/// What ends the hints that are up, before the engine has handled any of it.
#[derive(Clone, Copy, Debug)]
enum Ends {
    Escape,
    Mouse,
    /// A label's last key.
    Label,
    /// The hotkey, which toggles them off.
    Hotkey,
}

/// Hints are up, and `ends` and then the hotkey come before the engine has
/// handled either.
fn hotkey_right_after(ends: Ends) -> Rig {
    let mut rig = rig(3, 0, None);
    rig.hotkey();
    let reported = match ends {
        Ends::Escape => rig.keyboard.press(PhysicalKey::Escape, Modifiers::NONE),
        Ends::Mouse => rig.keyboard.mouse(),
        Ends::Label => rig.keyboard.press(PhysicalKey::KeyA, Modifiers::NONE),
        Ends::Hotkey => rig.keyboard.press(HOTKEY.key, HOTKEY.modifiers),
    };
    assert!(reported, "{ends:?}");
    assert!(rig.keyboard.press(HOTKEY.key, HOTKEY.modifiers));
    rig
}

#[test]
fn a_hotkey_pressed_before_the_last_hints_end_keeps_its_grab() {
    for ends in [Ends::Escape, Ends::Mouse, Ends::Label, Ends::Hotkey] {
        let mut rig = hotkey_right_after(ends);
        let ended = rig.next();
        assert!(
            matches!(
                (ends, ended),
                (Ends::Escape | Ends::Hotkey, Outcome::Cancelled)
                    | (Ends::Mouse, Outcome::Mouse)
                    | (Ends::Label, Outcome::Clicked { .. })
            ),
            "{ends:?}: {ended:?}"
        );
        assert!(!rig.engine.is_showing(), "{ends:?}");
        // A label typed at once, before the new hints are up, is theirs and
        // not the app's.
        let label = rig.keyboard.press(PhysicalKey::KeyA, Modifiers::NONE);
        assert!(label, "{ends:?}: the key reached the app");

        assert!(matches!(rig.next(), Outcome::Shown { .. }), "{ends:?}");
        assert!(rig.keyboard.is_grabbed(), "{ends:?}: hints without a grab");
        assert!(matches!(rig.next(), Outcome::Clicked { .. }), "{ends:?}");
        assert!(!rig.keyboard.is_grabbed(), "{ends:?}: the last one's end");
    }
}

#[test]
fn hints_the_app_takes_down_leave_a_waiting_hotkey_its_grab() {
    let mut rig = rig(3, 0, None);
    rig.hotkey();
    assert!(rig.keyboard.press(HOTKEY.key, HOTKEY.modifiers));
    // Another window came to the front, for one.
    rig.engine.cancel();
    assert!(rig.keyboard.is_grabbed());
    assert!(matches!(rig.next(), Outcome::Shown { .. }));
    assert!(rig.keyboard.is_grabbed());
}

#[test]
fn nothing_to_hint_leaves_a_waiting_hotkey_its_grab() {
    let mut rig = rig(0, 0, None);
    assert!(rig.keyboard.press(HOTKEY.key, HOTKEY.modifiers));
    assert!(rig.keyboard.press(HOTKEY.key, HOTKEY.modifiers));
    assert_eq!(rig.next(), Outcome::NothingToHint);
    assert!(rig.keyboard.is_grabbed(), "the second one's");
    assert_eq!(rig.next(), Outcome::NothingToHint);
    assert!(!rig.keyboard.is_grabbed());
}

#[test]
fn a_grab_let_go_on_purpose_is_not_made_again() {
    // The main thread hung on an Esc and the hotkey, and the watchdog gave
    // the keyboard back (D-033, D-073). The user may be typing by now. The
    // app takes these hints down once it has seen the release.
    let mut rig = hotkey_right_after(Ends::Escape);
    rig.keyboard.set_grabbed(false);
    assert_eq!(rig.next(), Outcome::Cancelled);
    assert!(!rig.keyboard.is_grabbed());
    assert!(matches!(rig.next(), Outcome::Shown { .. }));
    assert!(!rig.keyboard.is_grabbed());
}

#[test]
fn a_mouse_event_without_hints_up_is_ignored() {
    let mut rig = rig(3, 2, None);
    let at = Timestamp::now();

    assert_eq!(
        rig.engine.handle(HookEvent::Mouse { at }).unwrap(),
        Outcome::Ignored
    );
    // One that was on its way when the hints went.
    rig.hotkey();
    rig.press(PhysicalKey::Escape);
    assert_eq!(
        rig.engine.handle(HookEvent::Mouse { at }).unwrap(),
        Outcome::Ignored
    );
}

#[test]
fn a_mouse_event_from_before_the_hotkey_leaves_its_hints_up() {
    let mut rig = rig(3, 2, None);
    let before = Timestamp::now();
    std::thread::sleep(std::time::Duration::from_millis(2));
    rig.hotkey();

    // Seen while the hints before were up, and reported after this hotkey.
    assert_eq!(
        rig.engine.handle(HookEvent::Mouse { at: before }).unwrap(),
        Outcome::Ignored
    );
    assert!(rig.engine.is_showing());
    assert!(rig.keyboard.is_grabbed());
    assert_eq!(rig.mouse(), Some(Outcome::Mouse));
}

const WINDOW: Under = Under::Window {
    id: 7,
    frame: ScreenRect::new(0, 0, 1280, 800),
};

#[test]
fn a_label_clicks_when_the_same_window_is_still_under_it() {
    let mut rig = rig(3, 2, None);
    rig.set_under(Some(WINDOW));
    rig.hotkey();

    assert!(matches!(
        rig.press(PhysicalKey::KeyA),
        Some(Outcome::Clicked { .. })
    ));
}

#[test]
fn a_label_clicks_nothing_once_its_window_changed_under_it() {
    let at = GlobalPoint::new(140.0, 115.0);
    let changes = [
        // Mission Control closed: the window is back at its own frame.
        Some(Under::Window {
            id: 7,
            frame: ScreenRect::new(0, 0, 1440, 900),
        }),
        // Another window came above it.
        Some(Under::Window {
            id: 8,
            frame: ScreenRect::new(0, 0, 1280, 800),
        }),
        // It closed, and the desktop is there.
        Some(Under::Nothing),
    ];
    for now in changes {
        let mut rig = rig(3, 2, None);
        rig.set_under(Some(WINDOW));
        rig.hotkey();
        rig.set_under(now);

        assert_eq!(
            rig.press(PhysicalKey::KeyA),
            Some(Outcome::Stale { at }),
            "{now:?}"
        );
        assert!(rig.input.calls().is_empty(), "no move or click");
        assert!(!rig.keyboard.is_grabbed());
        assert!(!rig.engine.is_showing());
        assert_eq!(rig.overlay.calls().last(), Some(&OverlayCall::HideAll));
    }
}

#[test]
fn a_label_clicks_where_the_provider_cant_tell_what_is_under_it() {
    // Not at the invoke: nothing to compare with.
    let mut at_invoke = rig(3, 2, None);
    at_invoke.hotkey();
    at_invoke.set_under(Some(Under::Nothing));
    assert!(matches!(
        at_invoke.press(PhysicalKey::KeyA),
        Some(Outcome::Clicked { .. })
    ));

    // Not at the pick.
    let mut at_pick = rig(3, 2, None);
    at_pick.set_under(Some(WINDOW));
    at_pick.hotkey();
    at_pick.set_under(None);
    assert!(matches!(
        at_pick.press(PhysicalKey::KeyA),
        Some(Outcome::Clicked { .. })
    ));
}

#[test]
fn keys_pass_through_while_no_hints_are_shown() {
    let mut rig = rig(3, 2, None);
    assert_eq!(rig.press(PhysicalKey::KeyA), None);
}

#[test]
fn nothing_to_hint_releases_the_keyboard() {
    let mut rig = rig(0, 0, None);

    assert_eq!(rig.hotkey(), Some(Outcome::NothingToHint));
    assert!(!rig.keyboard.is_grabbed());
}

#[test]
fn engine_needs_at_least_one_monitor() {
    let parts = Parts {
        a11y: MockA11y::new(),
        injector: MockInjector::new(GlobalPoint::default()),
        overlay: MockOverlay::new(),
        keyboard: MockKeyboard::new(),
        gaze: MockGaze::default(),
        layout: QwertyLayout,
    };
    assert!(Engine::new(Config::default(), vec![], parts).is_err());
}

#[test]
fn hints_sit_at_element_top_left_corners() {
    let mut rig = rig(1, 0, None);
    rig.hotkey();

    let Some(OverlayCall::Show { hints, .. }) = rig.overlay.calls().into_iter().next() else {
        panic!("no show call");
    };
    assert_eq!(hints[0].anchor, Point::new(100, 100));
}

#[test]
fn hints_carry_what_their_keys_print_upper_cased() {
    // 12 elements: PRIMARY's button 9 gets the two-key label HA.
    let mut rig = rig(10, 2, None);
    rig.hotkey();

    let Some(OverlayCall::Show { hints, .. }) = rig.overlay.calls().into_iter().next() else {
        panic!("no show call");
    };
    assert_eq!(hints[0].text(), "A");
    assert_eq!(hints[9].text(), "HA");
}

#[test]
fn hints_up_gives_each_label_as_drawn_with_its_element_until_they_go() {
    // 12 elements: PRIMARY's button 9 gets the two-key label HA.
    let mut rig = rig(10, 2, None);
    assert!(rig.engine.hints_up().is_empty());
    rig.hotkey();

    let up = rig.engine.hints_up();
    assert_eq!(up.len(), 12);
    assert_eq!(up[0], ("A".to_string(), button(PRIMARY, 0)));
    assert_eq!(up[9], ("HA".to_string(), button(PRIMARY, 9)));

    // Typing H leaves only the labels that start with it, as drawn.
    rig.press(PhysicalKey::KeyH);
    let typed = rig.engine.hints_up();
    assert!(!typed.is_empty() && typed.len() < 12);
    assert!(typed.iter().all(|(label, _)| label.starts_with('H')));
    assert_eq!(typed[0], ("HA".to_string(), button(PRIMARY, 9)));
    // Backspace brings them all back.
    rig.press(PhysicalKey::Backspace);
    assert_eq!(rig.engine.hints_up(), up);

    rig.press(PhysicalKey::Escape);
    assert!(rig.engine.hints_up().is_empty());
}

#[test]
fn shift_on_the_last_key_right_clicks() {
    let mut rig = rig(3, 2, None);
    rig.hotkey();
    let shift = Modifiers {
        shift: true,
        ..Modifiers::NONE
    };

    let at = GlobalPoint::new(140.0, 115.0);
    assert_eq!(
        rig.press_with(PhysicalKey::KeyA, shift),
        Some(Outcome::Clicked {
            at,
            action: Action::RightClick,
            source: Source::Accessibility,
        })
    );
    assert_eq!(
        rig.input.calls(),
        vec![
            InputCall::MoveTo(at),
            InputCall::Click(MouseButton::Right, 1)
        ]
    );
}

#[test]
fn ctrl_double_clicks_and_alt_only_moves() {
    let ctrl = Modifiers {
        ctrl: true,
        ..Modifiers::NONE
    };
    let alt = Modifiers {
        alt: true,
        ..Modifiers::NONE
    };
    let at = GlobalPoint::new(140.0, 115.0);

    let mut doubling = rig(3, 2, None);
    doubling.hotkey();
    doubling.press_with(PhysicalKey::KeyA, ctrl);
    assert_eq!(
        doubling.input.calls(),
        vec![
            InputCall::MoveTo(at),
            InputCall::Click(MouseButton::Left, 2)
        ]
    );

    let mut moving = rig(3, 2, None);
    moving.hotkey();
    assert_eq!(
        moving.press_with(PhysicalKey::KeyA, alt),
        Some(Outcome::Clicked {
            at,
            action: Action::Move,
            source: Source::Accessibility,
        })
    );
    assert_eq!(moving.input.calls(), vec![InputCall::MoveTo(at)]);
}

#[test]
fn only_the_modifiers_on_the_last_key_count() {
    // 12 elements: HS is a two-key label. Shift on H, nothing on S.
    let mut rig = rig(10, 2, None);
    rig.hotkey();
    let shift = Modifiers {
        shift: true,
        ..Modifiers::NONE
    };
    rig.press_with(PhysicalKey::KeyH, shift);
    assert_eq!(
        rig.press(PhysicalKey::KeyS),
        Some(Outcome::Clicked {
            at: GlobalPoint::new(-2220.0, 115.0),
            action: Action::Click,
            source: Source::Accessibility,
        })
    );
}

#[test]
fn restore_cursor_moves_back_after_a_click_but_not_after_a_move() {
    let config = Config {
        actions: Actions {
            restore_cursor: true,
            ..Actions::default()
        },
        ..Config::default()
    };
    let start = GlobalPoint::new(200.0, 200.0);
    let at = GlobalPoint::new(140.0, 115.0);

    let mut rig = rig_full(3, 0, None, start, config.clone());
    rig.hotkey();
    rig.press(PhysicalKey::KeyA);
    assert_eq!(
        rig.input.calls(),
        vec![
            InputCall::MoveTo(at),
            InputCall::Click(MouseButton::Left, 1),
            InputCall::MoveTo(start)
        ]
    );

    let mut moving = rig_full(3, 0, None, start, config);
    moving.hotkey();
    let alt = Modifiers {
        alt: true,
        ..Modifiers::NONE
    };
    moving.press_with(PhysicalKey::KeyA, alt);
    assert_eq!(moving.input.calls(), vec![InputCall::MoveTo(at)]);
}

#[test]
fn a_move_that_does_not_arrive_gives_no_click_and_releases_everything() {
    let mut rig = rig(3, 0, None);
    let at = GlobalPoint::new(140.0, 115.0);
    rig.input.set_out_of_reach(at);
    rig.hotkey();
    assert!(rig.keyboard.press(PhysicalKey::KeyA, Modifiers::NONE));
    let label = rig.events.try_recv().unwrap();
    let result = rig.engine.handle(label);
    assert!(
        matches!(result, Err(EngineError::Input(InputError::CursorNotThere))),
        "{result:?}"
    );
    assert_eq!(rig.input.calls(), vec![InputCall::MoveTo(at)]);
    assert!(!rig.engine.is_showing() && !rig.keyboard.is_grabbed());
    assert_eq!(rig.overlay.calls().last(), Some(&OverlayCall::HideAll));
    // The next hotkey works as usual.
    assert!(matches!(rig.hotkey(), Some(Outcome::Shown { .. })));
}

/// The user presses the hotkey while a move waits for the cursor, which
/// doesn't get there.
struct HotkeyDuringMove(MockKeyboard);

impl InputInjector for HotkeyDuringMove {
    fn cursor(&self) -> Result<GlobalPoint, InputError> {
        Ok(GlobalPoint::new(200.0, 200.0))
    }
    fn move_to(&mut self, _: GlobalPoint) -> Result<(), InputError> {
        assert!(!self.0.is_grabbed(), "released before the move");
        self.0.press(HOTKEY.key, HOTKEY.modifiers);
        Err(InputError::CursorNotThere)
    }
    fn click(&mut self, _: MouseButton, _: u8) -> Result<(), InputError> {
        panic!("a click after a move that failed");
    }
}

#[test]
fn a_hotkey_during_a_move_that_fails_keeps_its_grab() {
    let a11y = MockA11y::new();
    a11y.set_elements(PRIMARY, vec![button(PRIMARY, 0)]);
    let (tx, events) = channel();
    let mut keyboard = MockKeyboard::new();
    keyboard.start(HOTKEY, tx).unwrap();
    let parts = Parts {
        a11y,
        injector: HotkeyDuringMove(keyboard.clone()),
        overlay: MockOverlay::new(),
        keyboard: keyboard.clone(),
        gaze: MockGaze::new(None),
        layout: QwertyLayout,
    };
    let monitors = vec![monitor(PRIMARY, 0.0, true)];
    let mut engine = Engine::new(Config::default(), monitors, parts).unwrap();

    keyboard.press(HOTKEY.key, HOTKEY.modifiers);
    engine.handle(events.try_recv().unwrap()).unwrap();
    keyboard.press(PhysicalKey::KeyA, Modifiers::NONE);
    assert!(engine.handle(events.try_recv().unwrap()).is_err());
    assert!(keyboard.is_grabbed(), "the second hotkey's grab");
    let second = engine.handle(events.try_recv().unwrap()).unwrap();
    assert!(matches!(second, Outcome::Shown { .. }));
    assert!(keyboard.is_grabbed());
}

#[test]
fn a_click_whose_cursor_was_not_put_back_is_still_a_click() {
    let config = Config {
        actions: Actions {
            restore_cursor: true,
            ..Actions::default()
        },
        ..Config::default()
    };
    let start = GlobalPoint::new(200.0, 200.0);
    let at = GlobalPoint::new(140.0, 115.0);
    let mut rig = rig_full(3, 0, None, start, config);
    rig.input.set_out_of_reach(start);
    rig.hotkey();
    assert_eq!(
        rig.press(PhysicalKey::KeyA),
        Some(Outcome::Clicked {
            at,
            action: Action::Click,
            source: Source::Accessibility,
        })
    );
    assert_eq!(
        rig.input.calls(),
        vec![
            InputCall::MoveTo(at),
            InputCall::Click(MouseButton::Left, 1),
            InputCall::MoveTo(start)
        ]
    );
}

#[test]
fn an_action_can_be_turned_off() {
    let actions = Actions {
        right_click: None,
        ..Actions::default()
    };
    let shift = Modifiers {
        shift: true,
        ..Modifiers::NONE
    };
    assert_eq!(actions.pick(shift), Action::Click);
    let both = Modifiers {
        shift: true,
        ctrl: true,
        ..Modifiers::NONE
    };
    assert_eq!(Actions::default().pick(both), Action::RightClick);
}

#[test]
fn an_invoke_records_its_step_times() {
    let mut rig = rig(3, 2, None);
    assert!(rig.engine.last_invoke().is_none());
    rig.hotkey();

    let stats = rig.engine.last_invoke().unwrap();
    assert_eq!((stats.hints, stats.target), (5, PRIMARY));
    assert!(stats.complete());
    assert!(stats.unavailable.is_empty());
    assert!(stats.at <= stats.started);
    assert!(stats.started <= stats.snapshots);
    assert!(stats.snapshots <= stats.vision);
    assert!(stats.vision <= stats.labelled);
    assert!(stats.labelled <= stats.shown);
    assert!(stats.shown <= stats.marked);
    assert!(stats.oldest_snapshot <= stats.started);
    // No vision: nothing from it.
    assert_eq!((stats.vision_hints, stats.vision_boxes), (0, 0));
    assert!(stats.refresh.is_none());
}

/// Records what the engine tells vision.
#[derive(Default)]
struct Told(std::sync::Mutex<Vec<&'static str>>);

impl hootkey_vision::VisionProvider for Told {
    fn hints_shown(&self) {
        self.0.lock().unwrap().push("shown");
    }
    fn hints_hidden(&self, _at: Timestamp) {
        self.0.lock().unwrap().push("hidden");
    }
}

#[test]
fn vision_hears_when_hints_go_up_and_come_down() {
    let told = std::sync::Arc::new(Told::default());
    let mut rig = rig(3, 2, None);
    rig.engine.set_vision(told.clone());
    rig.hotkey();
    assert_eq!(*told.0.lock().unwrap(), ["shown"]);
    rig.press(PhysicalKey::Escape);
    assert_eq!(*told.0.lock().unwrap(), ["shown", "hidden"]);
}

/// Vision with set boxes, which records the refreshes asked of it.
#[derive(Default)]
struct Seen {
    boxes: Vec<(MonitorId, VisionBox)>,
    dropped: Vec<(MonitorId, VisionBox)>,
    /// The windows each snapshot was asked with.
    now: std::sync::Mutex<Vec<(MonitorId, Option<WindowStack>)>>,
    asked: std::sync::Mutex<Vec<(MonitorId, Option<Point>, Duration)>>,
}

impl hootkey_vision::VisionProvider for Seen {
    fn hints_shown(&self) {}
    fn hints_hidden(&self, _at: Timestamp) {}

    fn refresh(
        &self,
        monitor: MonitorId,
        cursor: Option<Point>,
        at: Timestamp,
        deadline: Timestamp,
    ) {
        let budget = deadline.duration_since(at);
        self.asked.lock().unwrap().push((monitor, cursor, budget));
    }

    fn snapshot(
        &self,
        monitor: MonitorId,
        now: Option<&std::sync::Arc<WindowStack>>,
    ) -> VisionSnapshot {
        let windows = now.map(|w| WindowStack::clone(w));
        self.now.lock().unwrap().push((monitor, windows));
        let asked = self.asked.lock().unwrap().iter().any(|a| a.0 == monitor);
        let on_it = |boxes: &[(MonitorId, VisionBox)]| {
            let on_it = boxes.iter().filter(|(m, _)| *m == monitor);
            on_it.map(|&(_, b)| b).collect()
        };
        VisionSnapshot {
            boxes: on_it(&self.boxes),
            dropped: on_it(&self.dropped),
            refresh: asked.then_some(Refresh {
                wanted: 3,
                ..Refresh::default()
            }),
        }
    }
}

fn vb(x: i32, y: i32, w: u32, h: u32, confidence: f32) -> VisionBox {
    let bounds = Rect::new(x, y, w, h);
    VisionBox {
        bounds,
        click_point: bounds.center(),
        confidence,
    }
}

#[test]
fn vision_boxes_in_gaps_become_hints_and_say_so_when_clicked() {
    let mut rig = rig(3, 0, None);
    // Accessibility knows its three buttons; below them it is blind.
    let known: Vec<Rect> = (0..3).map(|i| button(PRIMARY, i).bounds).collect();
    let gaps = vec![Rect::new(0, 300, 2560, 1000)];
    rig.engine.parts().a11y.set_known(PRIMARY, known, gaps);
    let found = vb(100, 400, 60, 20, 0.8);
    let seen = std::sync::Arc::new(Seen {
        boxes: vec![
            (PRIMARY, found),
            // Not in a gap.
            (PRIMARY, vb(700, 100, 60, 20, 0.9)),
            // In a gap, but not sure enough.
            (PRIMARY, vb(300, 400, 60, 20, 0.3)),
            // On LEFT, which has no gaps.
            (LEFT, vb(100, 400, 60, 20, 0.9)),
        ],
        ..Seen::default()
    });
    rig.engine.set_vision(seen.clone());

    assert_eq!(
        rig.hotkey(),
        Some(Outcome::Shown {
            hints: 4,
            target: PRIMARY
        })
    );
    // Only the cursor's monitor is refreshed, from its own pixels, for
    // the budget.
    assert_eq!(
        *seen.asked.lock().unwrap(),
        [(
            PRIMARY,
            Some(Point::new(200, 200)),
            Duration::from_millis(10)
        )]
    );
    let stats = rig.engine.last_invoke().unwrap();
    assert_eq!((stats.vision_hints, stats.vision_boxes), (1, 4));
    assert_eq!(stats.refresh.unwrap().wanted, 3);

    let label = rig
        .overlay
        .calls()
        .into_iter()
        .find_map(|c| match c {
            OverlayCall::Show { hints, .. } => hints.into_iter().find(|h| h.target == found.bounds),
            _ => None,
        })
        .unwrap()
        .label;
    let mut outcome = None;
    for &k in label.keys() {
        outcome = rig.press(k);
    }
    assert_eq!(
        outcome,
        Some(Outcome::Clicked {
            at: GlobalPoint::new(130.0, 410.0),
            action: Action::Click,
            source: Source::Vision,
        })
    );
}

#[test]
fn vision_hears_which_windows_are_there_now_and_what_it_dropped_is_counted() {
    let mut rig = rig(3, 0, None);
    let app = WindowStack::new(vec![StackedWindow {
        id: 7,
        frame: Rect::new(0, 0, 2560, 1440),
    }]);
    let a11y = &rig.engine.parts().a11y;
    a11y.set_known(PRIMARY, Vec::new(), vec![Rect::new(0, 300, 2560, 1000)]);
    a11y.set_windows(PRIMARY, app.clone());
    let seen = std::sync::Arc::new(Seen {
        boxes: vec![(PRIMARY, vb(100, 400, 60, 20, 0.8))],
        dropped: vec![
            (PRIMARY, vb(300, 400, 60, 20, 0.8)),
            (PRIMARY, vb(500, 400, 60, 20, 0.8)),
            // Not in a gap, and not sure enough: no hints anyway.
            (PRIMARY, vb(700, 100, 60, 20, 0.9)),
            (PRIMARY, vb(900, 400, 60, 20, 0.3)),
        ],
        ..Seen::default()
    });
    rig.engine.set_vision(seen.clone());

    assert_eq!(
        rig.hotkey(),
        Some(Outcome::Shown {
            hints: 4,
            target: PRIMARY
        })
    );
    // LEFT's provider can't tell.
    assert_eq!(
        *seen.now.lock().unwrap(),
        [(PRIMARY, Some(app)), (LEFT, None)]
    );
    let stats = rig.engine.last_invoke().unwrap();
    assert_eq!((stats.vision_hints, stats.vision_boxes), (1, 1));
    assert_eq!((stats.vision_dropped, stats.vision_dropped_hints), (4, 2));
}

/// A monitor gets 200 vision hints at most, the surest first: a box left out
/// that wouldn't have been among them cost no hint.
#[test]
fn a_dropped_box_counts_as_a_hint_only_among_those_that_would_have_fit() {
    let mut rig = rig(0, 0, None);
    let gaps = vec![Rect::new(0, 0, 2560, 1440)];
    rig.engine.parts().a11y.set_known(PRIMARY, Vec::new(), gaps);
    let at = |i: i32, confidence| {
        let (x, y) = (10 + 80 * (i % 25), 10 + 40 * (i / 25));
        (PRIMARY, vb(x, y, 60, 20, confidence))
    };
    rig.engine.set_vision(std::sync::Arc::new(Seen {
        boxes: (0..199).map(|i| at(i, 0.8)).collect(),
        dropped: vec![at(300, 0.9), at(301, 0.7), at(302, 0.6)],
        ..Seen::default()
    }));

    assert!(matches!(rig.hotkey(), Some(Outcome::Shown { .. })));
    let stats = rig.engine.last_invoke().unwrap();
    assert_eq!(stats.vision_hints, 199);
    assert_eq!((stats.vision_dropped, stats.vision_dropped_hints), (3, 1));
}

/// A press right after a switch to a window that nothing has read yet: the
/// log should say that the old window's hints were left out (D-079).
#[test]
fn what_vision_dropped_is_counted_when_nothing_is_left_to_hint() {
    let mut rig = rig(0, 0, None);
    let gaps = vec![Rect::new(0, 0, 2560, 1440)];
    rig.engine.parts().a11y.set_known(PRIMARY, Vec::new(), gaps);
    rig.engine.set_vision(std::sync::Arc::new(Seen {
        dropped: vec![
            (PRIMARY, vb(300, 400, 60, 20, 0.8)),
            (PRIMARY, vb(500, 400, 60, 20, 0.3)),
        ],
        ..Seen::default()
    }));

    assert_eq!(rig.hotkey(), Some(Outcome::NothingToHint));
    let stats = rig.engine.last_invoke().unwrap();
    assert_eq!((stats.vision_dropped, stats.vision_dropped_hints), (2, 1));
}

#[test]
fn vision_alone_has_hints_to_show() {
    let mut rig = rig(0, 0, None);
    let gaps = vec![Rect::new(0, 0, 2560, 1440)];
    rig.engine.parts().a11y.set_known(PRIMARY, Vec::new(), gaps);
    rig.engine.set_vision(std::sync::Arc::new(Seen {
        boxes: vec![(PRIMARY, vb(100, 400, 60, 20, 0.8))],
        ..Seen::default()
    }));
    assert_eq!(
        rig.hotkey(),
        Some(Outcome::Shown {
            hints: 1,
            target: PRIMARY
        })
    );
}

#[test]
fn vision_runs_alone_on_a_monitor_accessibility_has_nothing_for() {
    let mut rig = rig(3, 2, None);
    // LEFT's window list failed; PRIMARY knows its buttons and has no gaps.
    rig.engine
        .parts()
        .a11y
        .set_unavailable(LEFT, Unavailable::NoWindowList);
    rig.engine.set_vision(std::sync::Arc::new(Seen {
        boxes: vec![
            // Anywhere on LEFT: all of it is a gap.
            (LEFT, vb(100, 100, 60, 20, 0.8)),
            (LEFT, vb(2400, 1300, 60, 20, 0.9)),
            // Still not sure enough.
            (LEFT, vb(1000, 700, 60, 20, 0.3)),
            // Not in a gap on PRIMARY.
            (PRIMARY, vb(1000, 700, 60, 20, 0.9)),
        ],
        ..Seen::default()
    }));

    // PRIMARY's 3 buttons and LEFT's 2 boxes; LEFT's own buttons went
    // with its snapshot.
    assert_eq!(
        rig.hotkey(),
        Some(Outcome::Shown {
            hints: 5,
            target: PRIMARY
        })
    );
    let stats = rig.engine.last_invoke().unwrap();
    assert_eq!(stats.vision_hints, 2);
    assert_eq!(
        stats.unavailable.iter().collect::<Vec<_>>(),
        [(LEFT, Unavailable::NoWindowList)]
    );
    assert!(stats.composed_complete);
    assert!(!stats.complete());
}

#[test]
fn a_press_with_nothing_to_hint_records_why() {
    let mut rig = rig(0, 0, None);
    let a11y = &rig.engine.parts().a11y;
    a11y.set_unavailable(PRIMARY, Unavailable::UnknownMonitor);
    a11y.set_unavailable(LEFT, Unavailable::UnknownMonitor);

    assert_eq!(rig.hotkey(), Some(Outcome::NothingToHint));
    let stats = rig.engine.last_invoke().unwrap();
    assert_eq!((stats.hints, stats.vision_hints), (0, 0));
    // The target first, then as the monitors are listed.
    assert_eq!(
        stats.unavailable.iter().collect::<Vec<_>>(),
        [
            (PRIMARY, Unavailable::UnknownMonitor),
            (LEFT, Unavailable::UnknownMonitor)
        ]
    );
    // Nothing was labelled, shown or marked.
    assert!(stats.snapshots <= stats.vision);
    assert_eq!(stats.vision, stats.labelled);
    assert_eq!(stats.labelled, stats.shown);
    assert_eq!(stats.shown, stats.marked);
}

#[test]
fn an_invokes_first_frame_is_its_own_and_a_press_with_nothing_has_none() {
    let frame = |monitor, at, show| Presented {
        monitor,
        at,
        drawn: true,
        show,
    };
    let later = |t: Timestamp, ms| t.saturating_add(Duration::from_millis(ms));

    let mut shown = rig(3, 2, None);
    shown.hotkey();
    let s = shown.engine.last_invoke().unwrap();
    let first = frame(PRIMARY, later(s.labelled, 5), 2);
    let presented = [
        // An older show's, the other monitor's, and a later one.
        frame(PRIMARY, s.at, 1),
        frame(LEFT, later(s.labelled, 1), 1),
        frame(PRIMARY, later(s.labelled, 9), 3),
        first,
    ];
    assert_eq!(s.first_frame(&presented), Some(first));
    assert_eq!(s.first_frame(&presented[..2]), None);

    // One that couldn't be drawn is no frame, and is this invoke's only if
    // it came after the hints were ready.
    let undrawn = |p: Presented| Presented { drawn: false, ..p };
    let failed = presented.map(undrawn);
    assert_eq!(s.first_frame(&failed), None);
    assert_eq!(s.undrawn(&failed[..2]), [LEFT]);
    assert_eq!(s.undrawn(&presented), []);

    // The last invoke's frame, drawn only after the press with nothing.
    let mut nothing = rig(0, 0, None);
    assert_eq!(nothing.hotkey(), Some(Outcome::NothingToHint));
    let s = nothing.engine.last_invoke().unwrap();
    let late = frame(s.target, later(s.marked, 5), 1);
    assert_eq!(s.first_frame(&[late]), None);
    assert_eq!(s.undrawn(&[undrawn(late)]), []);
}

#[test]
fn the_gazed_monitor_is_refreshed_from_its_middle_when_the_cursor_is_elsewhere() {
    let mut rig = rig(3, 2, Some(LEFT));
    let seen = std::sync::Arc::new(Seen::default());
    rig.engine.set_vision(seen.clone());
    assert_eq!(
        rig.hotkey(),
        Some(Outcome::Shown {
            hints: 5,
            target: LEFT
        })
    );
    // Not the cursor's PRIMARY (M4's step 7).
    assert_eq!(
        *seen.asked.lock().unwrap(),
        [(LEFT, None, Duration::from_millis(10))]
    );
}

#[test]
fn the_gazed_monitor_is_refreshed_from_the_cursor_when_it_is_there() {
    // The cursor at LEFT's (100, 100).
    let mut rig = rig_at(3, 2, Some(LEFT), GlobalPoint::new(-2460.0, 100.0));
    let seen = std::sync::Arc::new(Seen::default());
    rig.engine.set_vision(seen.clone());
    rig.hotkey();
    assert_eq!(
        *seen.asked.lock().unwrap(),
        [(LEFT, Some(Point::new(100, 100)), Duration::from_millis(10))]
    );
}

fn estimate(monitor: MonitorId) -> GazeEstimate {
    GazeEstimate {
        monitor,
        confidence: 0.55,
        yaw_deg: 20.0,
        pitch_deg: -4.0,
        at: Timestamp::now(),
        order: MonitorOrder::new([monitor, PRIMARY]),
    }
}

#[test]
fn an_invoke_records_what_chose_its_monitor_and_what_gaze_said() {
    let mut rig = rig(3, 2, Some(LEFT));
    rig.hotkey();
    let c = rig.engine.last_invoke().unwrap().choice;
    assert_eq!(
        (c.by, c.target(), c.cursor),
        (ChosenBy::Gaze, Some(LEFT), Some(PRIMARY))
    );
    assert_eq!(c.order.as_slice(), [LEFT]);
    assert_eq!(c.gaze_unused(), None);
    assert_eq!(c.gaze.estimate().map(|e| e.monitor), Some(LEFT));
    rig.press(PhysicalKey::Escape);

    // Too unsure to use: the cursor's monitor, and the estimate kept.
    rig.engine.parts().gaze.set_unusable(estimate(LEFT));
    assert_eq!(
        rig.hotkey(),
        Some(Outcome::Shown {
            hints: 5,
            target: PRIMARY
        })
    );
    let c = rig.engine.last_invoke().unwrap().choice;
    assert_eq!((c.by, c.gaze_unused()), (ChosenBy::Cursor, Some("unsure")));
    assert_eq!(c.gaze.newest.any().map(|e| e.yaw_deg), Some(20.0));
    rig.press(PhysicalKey::Escape);

    // Sure, but of a monitor the engine doesn't have.
    rig.engine.parts().gaze.set(Some(estimate(MonitorId(9))));
    rig.hotkey();
    let c = rig.engine.last_invoke().unwrap().choice;
    assert_eq!(
        (c.by, c.target(), c.gaze_unused()),
        (ChosenBy::Cursor, Some(PRIMARY), Some("unknown monitor"))
    );
    rig.press(PhysicalKey::Escape);

    // No face.
    rig.engine.parts().gaze.set(None);
    rig.hotkey();
    let c = rig.engine.last_invoke().unwrap().choice;
    assert_eq!(c.gaze_unused(), Some("no face"));
}

#[test]
fn with_the_cursor_off_every_monitor_the_primary_gets_the_first_labels() {
    let mut rig = rig_at(1, 3, None, GlobalPoint::new(-9000.0, 0.0));
    assert_eq!(
        rig.hotkey(),
        Some(Outcome::Shown {
            hints: 4,
            target: PRIMARY
        })
    );
    let c = rig.engine.last_invoke().unwrap().choice;
    assert_eq!((c.by, c.cursor), (ChosenBy::Primary, None));
    // PRIMARY's one button gets A.
    assert_eq!(
        rig.press(PhysicalKey::KeyA),
        Some(Outcome::Clicked {
            at: GlobalPoint::new(140.0, 115.0),
            action: Action::Click,
            source: Source::Accessibility,
        })
    );
}

#[test]
fn the_gazed_monitor_is_shown_first() {
    let mut rig = rig(3, 2, Some(LEFT));
    rig.hotkey();
    assert_eq!(rig.shown_on(), [(LEFT, 2), (PRIMARY, 3)]);
}

/// Element `i` on `monitor`, by how near it is to a cursor on the line
/// between the two: rightwards on PRIMARY, and leftwards on LEFT.
fn nearest(monitor: MonitorId, i: usize) -> Element {
    let step = 2 * i32::try_from(i).unwrap();
    let x = if monitor == PRIMARY {
        10 + step
    } else {
        2530 - step
    };
    let bounds = Rect::new(x, 100, 20, 20);
    Element {
        bounds,
        click_point: bounds.center(),
        ..button(monitor, 0)
    }
}

/// A rig with `alphabet` and the cursor on PRIMARY's left edge, where
/// accessibility lists the [`nearest`] `primary` and `left` elements,
/// farthest first.
fn rig_with_keys(alphabet: &[PhysicalKey], primary: usize, left: usize) -> Rig {
    let config = Config {
        alphabet: alphabet.to_vec(),
        ..Config::default()
    };
    let rig = rig_full(0, 0, None, GlobalPoint::new(0.0, 110.0), config);
    for (monitor, n) in [(PRIMARY, primary), (LEFT, left)] {
        let elements = (0..n).rev().map(|i| nearest(monitor, i)).collect();
        rig.engine.parts().a11y.set_elements(monitor, elements);
    }
    rig
}

/// k keys make k^4 labels of up to four keys. With more elements than that,
/// one or many, the best-ranked have hints: the cursor's monitor before the
/// other, and on each the nearest to the cursor first.
#[test]
fn with_too_few_labels_the_best_ranked_elements_get_them() {
    use PhysicalKey::{KeyA, KeyD, KeyF, KeyS};
    let two: &[PhysicalKey] = &[KeyA, KeyS];
    let four: &[PhysicalKey] = &[KeyA, KeyS, KeyD, KeyF];
    for (alphabet, primary, left, shown, left_out) in [
        // As many as there are labels: nothing is left out.
        (two, 13, 3, (13, 3), 0),
        (two, 13, 4, (13, 3), 1),
        (two, 17, 0, (16, 0), 1),
        (two, 13, 864, (13, 3), 861),
        (two, 777, 100, (16, 0), 861),
        (four, 250, 6, (250, 6), 0),
        (four, 250, 7, (250, 6), 1),
        (four, 257, 0, (256, 0), 1),
        (four, 250, 627, (250, 6), 621),
        (four, 777, 100, (256, 0), 621),
    ] {
        let case = format!("{} keys, {primary} and {left}", alphabet.len());
        let mut rig = rig_with_keys(alphabet, primary, left);
        let hints = shown.0 + shown.1;
        assert_eq!(
            rig.hotkey(),
            Some(Outcome::Shown {
                hints,
                target: PRIMARY
            }),
            "{case}"
        );
        let stats = rig.engine.last_invoke().unwrap();
        assert_eq!((stats.hints, stats.left_out), (hints, left_out), "{case}");

        let mut labels = std::collections::HashSet::new();
        let mut on = std::collections::HashMap::<MonitorId, Vec<Rect>>::new();
        for call in rig.overlay.calls() {
            if let OverlayCall::Show { monitor, hints } = call {
                labels.extend(hints.iter().map(|h| h.label));
                on.insert(monitor, hints.iter().map(|h| h.target).collect());
            }
        }
        assert_eq!(labels.len(), hints, "{case}");
        for (monitor, n) in [(PRIMARY, shown.0), (LEFT, shown.1)] {
            let want: Vec<Rect> = (0..n).map(|i| nearest(monitor, i).bounds).collect();
            assert_eq!(on.remove(&monitor).unwrap_or_default(), want, "{case}");
        }
    }
}

#[test]
fn vision_hints_without_a_label_are_not_counted_as_shown() {
    let mut rig = rig_with_keys(&[PhysicalKey::KeyA, PhysicalKey::KeyS], 10, 0);
    let gaps = vec![Rect::new(0, 300, 2560, 1000)];
    rig.engine.parts().a11y.set_known(PRIMARY, Vec::new(), gaps);
    // Ten boxes, all farther from the cursor than the ten elements, whose
    // 16 labels leave room for six.
    rig.engine.set_vision(std::sync::Arc::new(Seen {
        boxes: (0..10)
            .map(|i| (PRIMARY, vb(100 + 200 * i, 400, 60, 20, 0.8)))
            .collect(),
        ..Seen::default()
    }));

    assert!(matches!(rig.hotkey(), Some(Outcome::Shown { .. })));
    let stats = rig.engine.last_invoke().unwrap();
    assert_eq!((stats.hints, stats.vision_hints), (16, 6));
    assert_eq!((stats.vision_boxes, stats.left_out), (10, 4));
}

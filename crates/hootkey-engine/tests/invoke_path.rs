// SPDX-License-Identifier: GPL-3.0-or-later
//! The whole invoke path on mocks: hotkey → snapshot → labels → overlay →
//! typed keys → click.
#![expect(clippy::unwrap_used, reason = "test helpers should fail loudly")]

use std::sync::mpsc::{Receiver, channel};

use hootkey_a11y::mock::MockA11y;
use hootkey_core::{
    Element, GlobalPoint, Modifiers, Monitor, MonitorId, PhysicalKey, Point, Rect, Role, Source,
    Timestamp,
};
use hootkey_engine::{Action, Actions, Config, Engine, Outcome, Parts};
use hootkey_gaze::GazeEstimate;
use hootkey_gaze::mock::MockGaze;
use hootkey_input::mock::{InputCall, InputLog, MockInjector, MockKeyboard, QwertyLayout};
use hootkey_input::{HookEvent, Hotkey, KeyboardGrab, MouseButton};
use hootkey_overlay::mock::{MockOverlay, OverlayCall, OverlayLog};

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
            action: Action::Click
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
            action: Action::Click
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
            action: Action::Click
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
            action: Action::Click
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
            action: Action::Click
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
            action: Action::Click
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
            action: Action::RightClick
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
            action: Action::Move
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
            action: Action::Click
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
    assert!(stats.complete);
    assert!(stats.at <= stats.started);
    assert!(stats.started <= stats.snapshots);
    assert!(stats.snapshots <= stats.labelled);
    assert!(stats.labelled <= stats.shown);
    assert!(stats.oldest_snapshot <= stats.started);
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

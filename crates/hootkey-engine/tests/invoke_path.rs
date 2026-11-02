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
use hootkey_engine::{Config, Engine, Outcome};
use hootkey_gaze::GazeEstimate;
use hootkey_gaze::mock::MockGaze;
use hootkey_input::mock::{InputCall, InputLog, MockInjector, MockKeyboard};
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
    engine: Engine<MockA11y, MockInjector, MockOverlay, MockKeyboard, MockGaze>,
    keyboard: MockKeyboard,
    events: Receiver<HookEvent>,
    input: InputLog,
    overlay: OverlayLog,
}

fn rig(primary_buttons: i32, left_buttons: i32, gaze: Option<MonitorId>) -> Rig {
    let a11y = MockA11y::new();
    a11y.set_elements(
        PRIMARY,
        (0..primary_buttons).map(|i| button(PRIMARY, i)).collect(),
    );
    a11y.set_elements(LEFT, (0..left_buttons).map(|i| button(LEFT, i)).collect());

    let injector = MockInjector::new(GlobalPoint::new(200.0, 200.0)); // on PRIMARY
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
    let engine = Engine::new(
        Config::default(),
        monitors,
        a11y,
        injector,
        overlay,
        keyboard.clone(),
        gaze,
    )
    .unwrap();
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
    assert_eq!(rig.press(PhysicalKey::KeyA), Some(Outcome::Clicked { at }));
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

    // Labels a, s, d go to PRIMARY; f, j to LEFT.
    assert_eq!(
        rig.press(PhysicalKey::KeyF),
        Some(Outcome::Clicked {
            at: GlobalPoint::new(-2420.0, 115.0)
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
    assert_eq!(
        rig.press(PhysicalKey::KeyA),
        Some(Outcome::Clicked {
            at: GlobalPoint::new(-2420.0, 115.0)
        })
    );
}

#[test]
fn two_key_labels_narrow_then_click() {
    // 12 elements with 8 home-row keys need two-key labels: aa, as, ad, ...
    let mut rig = rig(10, 2, None);
    rig.hotkey();

    assert_eq!(
        rig.press(PhysicalKey::KeyA),
        Some(Outcome::Narrowed { remaining: 8 })
    );
    assert_eq!(
        rig.press(PhysicalKey::Backspace),
        Some(Outcome::Narrowed { remaining: 12 })
    );
    rig.press(PhysicalKey::KeyA);
    assert_eq!(
        rig.press(PhysicalKey::KeyS),
        Some(Outcome::Clicked {
            at: GlobalPoint::new(340.0, 115.0)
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
    let result = Engine::new(
        Config::default(),
        vec![],
        MockA11y::new(),
        MockInjector::new(GlobalPoint::default()),
        MockOverlay::new(),
        MockKeyboard::new(),
        MockGaze::default(),
    );
    assert!(result.is_err());
}

#[test]
fn hint_anchors_are_element_click_points() {
    let mut rig = rig(1, 0, None);
    rig.hotkey();

    let Some(OverlayCall::Show { hints, .. }) = rig.overlay.calls().into_iter().next() else {
        panic!("no show call");
    };
    assert_eq!(hints[0].anchor, Point::new(140, 115));
}

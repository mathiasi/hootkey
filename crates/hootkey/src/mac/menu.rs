// SPDX-License-Identifier: GPL-3.0-or-later
//! The menu bar item: Windows' tray menu, with a line at the top for each
//! permission that is off: Accessibility, Screen Recording while vision is
//! wanted, and the camera once it was refused for gaze. The last two are
//! optional, so the owl says nothing of them.
//!
//! "Camera" switches gaze and says what it is doing, in Windows' words
//! (M4's step 12, [`CameraView`]). While gaze is on and asks for a
//! calibration, the owl has its dot.
//! tray-icon draws the item as an `NSStatusItem`; it needs only AppKit's run
//! loop to be running (M3 step 6).
//!
//! Secure input has no line, only the closed eyes and the tooltip: opening
//! the menu takes the keyboard from the password field, which ends secure
//! input, so the line went within a second (seen 2026-11-28).
//!
//! The icon is the owl (D-055), as a template that macOS draws in the menu
//! bar's own colours.

#![forbid(unsafe_code)]

use std::sync::Arc;

use tray_icon::menu::{CheckMenuItem, IsMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::icons::{self, Look};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// The pause item was clicked; its check mark says which way.
    TogglePause,
    /// The vision item was clicked; its check mark says which way.
    ToggleVision,
    /// "Camera": gaze on or off, written to the config (M4 step 12).
    ToggleCamera,
    /// "Calibrate camera" (M4 step 11).
    Calibrate,
    OpenConfig,
    ReloadConfig,
    OpenLogs,
    /// "Save hints at each hotkey" was clicked: while it's ticked, each
    /// hotkey's hints and the front window's elements go to a file in the
    /// log folder (`crate::dump`).
    SaveHints,
    Quit,
    /// The Accessibility line was clicked.
    ShowAccess,
    /// The Screen Recording line was clicked.
    ShowRecording,
    /// The camera's line was clicked.
    ShowCamera,
}

/// The line at the top of the menu while Accessibility is off.
pub const ACCESS_LINE: &str = "Accessibility is off. Switch it on…";
/// And the one while vision lacks Screen Recording.
pub const RECORDING_LINE: &str = "Vision needs Screen Recording. Switch it on…";
/// And the one once the camera was refused.
pub const CAMERA_LINE: &str = "Gaze needs the camera. Switch it on…";

/// The calibration item's words, and when asked to calibrate again.
const CALIBRATE: &str = "Calibrate camera";
const CALIBRATE_AGAIN: &str = "Calibrate camera again";

/// What the menu shows of gaze (M4 step 12).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CameraView {
    /// Gaze is switched on: the item's tick.
    pub on: bool,
    /// What gaze is doing, after "Camera: ".
    pub words: String,
    /// The switch can be clicked: not while macOS asks for the camera.
    pub can_switch: bool,
    /// "Calibrate camera" can start.
    pub can_calibrate: bool,
    /// It says "Calibrate camera again".
    pub again: bool,
    /// What gaze asks of the user, such as a calibration: the owl's dot,
    /// and the tooltip.
    pub ask: Option<String>,
    /// The camera was refused: the line at the top of the menu.
    pub refused: bool,
}

/// What the menu bar item shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    pub paused: bool,
    pub trusted: bool,
    pub secure_input: bool,
    /// The hints couldn't start; the log says why.
    pub failed: bool,
    /// A config value couldn't be used, and its default is; the log says
    /// which.
    pub bad_config: bool,
    /// Accessibility's worker or vision's panicked, and isn't restarted yet.
    pub worker_panicked: bool,
    /// Hints are up.
    pub showing: bool,
    /// Vision is wanted, and Screen Recording is off. Only the menu says so.
    pub needs_recording: bool,
}

impl State {
    /// The lines at the top of the menu.
    fn lines(self, camera: &CameraView) -> Lines {
        Lines {
            access: !self.trusted,
            recording: self.needs_recording,
            camera: camera.refused,
        }
    }

    /// What the owl shows: a dot when the user has something to do, closed
    /// eyes when the hotkey can't work, filled in while hints are up.
    pub fn look(self, camera: &CameraView) -> Look {
        if !self.trusted
            || self.failed
            || self.worker_panicked
            || self.bad_config
            || camera.ask.is_some()
        {
            Look::Attention
        } else if self.paused || self.secure_input {
            Look::Off
        } else if self.showing {
            Look::Hints
        } else {
            Look::On
        }
    }

    /// A problem first, then gaze's ask, the pause, and what gaze is doing.
    pub fn tooltip(self, camera: &CameraView) -> String {
        let fixed = if !self.trusted {
            "Hootkey: Accessibility is off"
        } else if self.failed {
            "Hootkey: the hints couldn't start; the log says why"
        } else if self.worker_panicked {
            "Hootkey: part of it stopped working; \"Reload config\" starts it again"
        } else if self.bad_config {
            "Hootkey: a value in config.toml is wrong; the log says which"
        } else if let Some(ask) = &camera.ask {
            return format!("Hootkey: {ask}");
        } else if self.secure_input {
            "Hootkey: secure input is on, so the hotkey can't work"
        } else if self.paused {
            "Hootkey (paused)"
        } else if camera.on {
            return format!("Hootkey. Camera: {}", camera.words);
        } else {
            "Hootkey"
        };
        fixed.into()
    }
}

/// The lines at the top of the menu, above a separator, if any.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Lines {
    access: bool,
    recording: bool,
    camera: bool,
}

impl Lines {
    fn any(self) -> bool {
        self.access || self.recording || self.camera
    }
}

pub struct MenuBar {
    icon: TrayIcon,
    menu: Menu,
    pause: CheckMenuItem,
    vision: CheckMenuItem,
    /// "Camera", ticked while gaze is on.
    camera: CheckMenuItem,
    /// "Calibrate camera", greyed while it can't start.
    calibrate: MenuItem,
    save: CheckMenuItem,
    access: MenuItem,
    recording: MenuItem,
    camera_line: MenuItem,
    separator: PredefinedMenuItem,
    /// What was last shown.
    state: State,
    camera_view: CameraView,
    /// The lines in the menu now.
    lines: Lines,
    look: Look,
    tooltip: String,
}

impl std::fmt::Debug for MenuBar {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MenuBar")
            .field("lines", &self.lines)
            .field("look", &self.look)
            .finish_non_exhaustive()
    }
}

fn err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

impl MenuBar {
    /// On the main thread, once AppKit's run loop runs. `commands` gets
    /// each command, on the main thread, from inside AppKit's menu
    /// handling; it should only queue it.
    pub fn new(
        commands: impl Fn(Command) + Send + Sync + 'static,
        state: State,
    ) -> Result<Self, String> {
        let pause = CheckMenuItem::new("Pause hints", true, false, None);
        let vision = CheckMenuItem::new("Pause vision", true, false, None);
        let camera = CheckMenuItem::new(camera_text("off"), true, false, None);
        let calibrate = MenuItem::new(CALIBRATE, true, None);
        let open_config = MenuItem::new("Open config file", true, None);
        let reload = MenuItem::new("Reload config", true, None);
        let open_logs = MenuItem::new("Open log folder", true, None);
        let save = CheckMenuItem::new("Save hints at each hotkey", true, false, None);
        let quit = MenuItem::new("Quit Hootkey", true, None);
        let access = MenuItem::new(ACCESS_LINE, true, None);
        let recording = MenuItem::new(RECORDING_LINE, true, None);
        let camera_line = MenuItem::new(CAMERA_LINE, true, None);
        let menu = Menu::new();
        menu.append_items(&[
            &pause,
            &vision,
            &camera,
            &calibrate,
            &PredefinedMenuItem::separator(),
            &open_config,
            &reload,
            &open_logs,
            &save,
            &PredefinedMenuItem::separator(),
            &quit,
        ])
        .map_err(err)?;

        let ids = [
            (pause.id().clone(), Command::TogglePause),
            (vision.id().clone(), Command::ToggleVision),
            (camera.id().clone(), Command::ToggleCamera),
            (calibrate.id().clone(), Command::Calibrate),
            (open_config.id().clone(), Command::OpenConfig),
            (reload.id().clone(), Command::ReloadConfig),
            (open_logs.id().clone(), Command::OpenLogs),
            (save.id().clone(), Command::SaveHints),
            (quit.id().clone(), Command::Quit),
            (access.id().clone(), Command::ShowAccess),
            (recording.id().clone(), Command::ShowRecording),
            (camera_line.id().clone(), Command::ShowCamera),
        ];
        MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
            if let Some((_, c)) = ids.iter().find(|(id, _)| *id == e.id) {
                commands(*c);
            }
        })));
        // Clicks and mouse moves over the icon would queue up unread.
        TrayIconEvent::set_event_handler(Some(|_: TrayIconEvent| {}));

        let camera_view = CameraView {
            words: "off".into(),
            can_switch: true,
            can_calibrate: true,
            ..CameraView::default()
        };
        let tooltip = state.tooltip(&camera_view);
        let look = state.look(&camera_view);
        let icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu.clone()))
            .with_tooltip(&tooltip)
            .with_icon_templated(icon(look)?)
            .build()
            .map_err(err)?;
        let mut bar = Self {
            icon,
            menu,
            pause,
            vision,
            camera,
            calibrate,
            save,
            access,
            recording,
            camera_line,
            separator: PredefinedMenuItem::separator(),
            state,
            camera_view,
            lines: Lines::default(),
            look,
            tooltip,
        };
        bar.show(state);
        Ok(bar)
    }

    pub fn show(&mut self, state: State) {
        self.state = state;
        self.pause.set_checked(state.paused);
        self.refresh();
    }

    /// Shows what gaze is doing (M4 step 12). The item's tick is looked at
    /// each time, as a click ticks or unticks it by itself, also when the
    /// app keeps the switch as it was.
    pub fn show_camera(&mut self, view: CameraView) {
        if self.camera.is_checked() != view.on {
            self.camera.set_checked(view.on);
        }
        let old = &self.camera_view;
        if view.words != old.words {
            self.camera.set_text(camera_text(&view.words));
        }
        if view.can_switch != old.can_switch {
            self.camera.set_enabled(view.can_switch);
        }
        if view.can_calibrate != old.can_calibrate {
            self.calibrate.set_enabled(view.can_calibrate);
        }
        if view.again != old.again {
            self.calibrate.set_text(if view.again {
                CALIBRATE_AGAIN
            } else {
                CALIBRATE
            });
        }
        self.camera_view = view;
        self.refresh();
    }

    /// The owl, its tooltip and the lines at the top, for what was last
    /// shown: each set only when it changed.
    fn refresh(&mut self) {
        let (state, camera) = (self.state, &self.camera_view);
        let tooltip = state.tooltip(camera);
        if tooltip != self.tooltip && self.icon.set_tooltip(Some(&tooltip)).is_ok() {
            self.tooltip = tooltip;
        }
        let look = state.look(camera);
        if look != self.look {
            self.look = look;
            match icon(self.look) {
                Ok(icon) => {
                    let _ = self.icon.set_icon_templated(Some(icon));
                }
                Err(e) => tracing::warn!("the menu bar icon: {e}"),
            }
        }
        let lines = state.lines(camera);
        if lines != self.lines
            && let Err(e) = self.show_lines(lines)
        {
            tracing::warn!("the lines at the top of the menu: {e}");
        }
    }

    /// Shows whether vision is paused. With `vision = "off"` in the config
    /// there is nothing to resume, so the item is ticked and greyed.
    pub fn show_vision(&self, paused: bool, off_in_config: bool) {
        self.vision.set_checked(paused || off_in_config);
        self.vision.set_enabled(!off_in_config);
    }

    /// Ticks "Save hints at each hotkey" while hotkeys' hints are saved. A
    /// click ticks or unticks it by itself, so this follows each.
    pub fn show_saving(&self, on: bool) {
        self.save.set_checked(on);
    }

    /// Takes the lines that are there out, and puts `lines` at the top with
    /// a separator under them.
    fn show_lines(&mut self, lines: Lines) -> Result<(), String> {
        let items = |l: Lines| -> Vec<&dyn IsMenuItem> {
            let mut items: Vec<&dyn IsMenuItem> = Vec::new();
            if l.access {
                items.push(&self.access);
            }
            if l.recording {
                items.push(&self.recording);
            }
            if l.camera {
                items.push(&self.camera_line);
            }
            if l.any() {
                items.push(&self.separator);
            }
            items
        };
        for item in items(self.lines) {
            self.menu.remove(item).map_err(err)?;
        }
        for (i, item) in items(lines).into_iter().enumerate() {
            self.menu.insert(item, i).map_err(err)?;
        }
        self.lines = lines;
        Ok(())
    }
}

/// The camera item's words.
fn camera_text(state: &str) -> String {
    format!("Camera: {state}")
}

fn icon(look: Look) -> Result<Icon, String> {
    let side = icons::MENU_BAR_SIDE;
    Icon::from_rgba(icons::menu_bar(look)?, side, side).map_err(err)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OFF: CameraView = CameraView {
        on: false,
        words: String::new(),
        can_switch: true,
        can_calibrate: true,
        again: false,
        ask: None,
        refused: false,
    };

    #[test]
    fn every_look_has_an_icon() {
        for look in [Look::On, Look::Hints, Look::Off, Look::Attention] {
            assert!(icon(look).is_ok(), "{look:?}");
        }
    }

    #[test]
    fn the_tooltip_and_the_owl_follow_the_state() {
        let fine = State {
            paused: false,
            trusted: true,
            secure_input: false,
            failed: false,
            bad_config: false,
            worker_panicked: false,
            showing: false,
            needs_recording: false,
        };
        assert_eq!(fine.look(&OFF), Look::On);
        assert_eq!(fine.tooltip(&OFF), "Hootkey");
        assert!(!fine.lines(&OFF).any());

        let no_vision = State {
            needs_recording: true,
            ..fine
        };
        assert_eq!(no_vision.look(&OFF), Look::On, "it's optional, so no dot");
        assert_eq!(no_vision.tooltip(&OFF), "Hootkey");
        assert!(no_vision.lines(&OFF).recording && !no_vision.lines(&OFF).access);

        let showing = State {
            showing: true,
            ..fine
        };
        assert_eq!(showing.look(&OFF), Look::Hints);
        assert_eq!(showing.tooltip(&OFF), "Hootkey");

        let paused = State {
            paused: true,
            ..fine
        };
        assert_eq!(paused.look(&OFF), Look::Off);
        assert_eq!(paused.tooltip(&OFF), "Hootkey (paused)");

        let secure = State {
            secure_input: true,
            ..paused
        };
        assert_eq!(secure.look(&OFF), Look::Off);
        assert_eq!(
            State {
                showing: true,
                ..secure
            }
            .look(&OFF),
            Look::Off,
            "closed eyes win over hints"
        );
        assert_eq!(
            secure.tooltip(&OFF),
            "Hootkey: secure input is on, so the hotkey can't work"
        );

        let bad_config = State {
            bad_config: true,
            ..secure
        };
        assert_eq!(bad_config.look(&OFF), Look::Attention, "the dot wins too");
        assert_eq!(
            bad_config.tooltip(&OFF),
            "Hootkey: a value in config.toml is wrong; the log says which"
        );

        let worker_panicked = State {
            worker_panicked: true,
            ..bad_config
        };
        assert_eq!(worker_panicked.look(&OFF), Look::Attention);
        assert_eq!(
            worker_panicked.tooltip(&OFF),
            "Hootkey: part of it stopped working; \"Reload config\" starts it again"
        );
        assert_eq!(
            State {
                worker_panicked: true,
                ..fine
            }
            .look(&OFF),
            Look::Attention
        );

        let failed = State {
            failed: true,
            ..worker_panicked
        };
        assert_eq!(failed.look(&OFF), Look::Attention);
        assert_eq!(
            failed.tooltip(&OFF),
            "Hootkey: the hints couldn't start; the log says why"
        );
        assert_eq!(
            State {
                failed: true,
                ..fine
            }
            .look(&OFF),
            Look::Attention
        );

        let off = State {
            trusted: false,
            ..failed
        };
        assert_eq!(off.look(&OFF), Look::Attention);
        assert_eq!(off.tooltip(&OFF), "Hootkey: Accessibility is off");
        assert!(off.lines(&OFF).access && !off.lines(&OFF).recording);
    }

    #[test]
    fn gaze_shows_in_the_tooltip_and_its_ask_puts_a_dot_on_the_owl() {
        let fine = State {
            paused: false,
            trusted: true,
            secure_input: false,
            failed: false,
            bad_config: false,
            worker_panicked: false,
            showing: false,
            needs_recording: false,
        };
        let on = CameraView {
            on: true,
            words: "the left display".into(),
            ..OFF
        };
        assert_eq!(fine.look(&on), Look::On);
        assert_eq!(fine.tooltip(&on), "Hootkey. Camera: the left display");
        let paused = State {
            paused: true,
            ..fine
        };
        assert_eq!(paused.tooltip(&on), "Hootkey (paused)");

        let ask = CameraView {
            ask: Some("calibrate the camera to use it".into()),
            ..on.clone()
        };
        assert_eq!(fine.look(&ask), Look::Attention);
        assert_eq!(
            fine.tooltip(&ask),
            "Hootkey: calibrate the camera to use it"
        );
        assert_eq!(paused.look(&ask), Look::Attention, "the dot wins");
        let off = State {
            trusted: false,
            ..fine
        };
        assert_eq!(off.tooltip(&ask), "Hootkey: Accessibility is off");

        // A refused camera has its line, and no dot: gaze is optional.
        let refused = CameraView {
            refused: true,
            words: "not allowed".into(),
            ..OFF
        };
        assert_eq!(fine.look(&refused), Look::On);
        assert_eq!(fine.tooltip(&refused), "Hootkey");
        let lines = fine.lines(&refused);
        assert!(lines.camera && !lines.access && !lines.recording);
        assert!(!fine.lines(&on).any());
    }
}

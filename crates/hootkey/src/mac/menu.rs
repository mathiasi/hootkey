// SPDX-License-Identifier: GPL-3.0-or-later
//! The menu bar item: Windows' tray menu, with a line at the top for each
//! permission that is off: Accessibility, and Screen Recording while vision
//! is wanted. The second is optional, so the owl says nothing of it.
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
}

/// The line at the top of the menu while Accessibility is off.
pub const ACCESS_LINE: &str = "Accessibility is off. Switch it on…";
/// And the one while vision lacks Screen Recording.
pub const RECORDING_LINE: &str = "Vision needs Screen Recording. Switch it on…";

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
    fn lines(self) -> Lines {
        Lines {
            access: !self.trusted,
            recording: self.needs_recording,
        }
    }

    /// What the owl shows: a dot when the user has something to do, closed
    /// eyes when the hotkey can't work, filled in while hints are up.
    pub fn look(self) -> Look {
        if !self.trusted || self.failed || self.worker_panicked || self.bad_config {
            Look::Attention
        } else if self.paused || self.secure_input {
            Look::Off
        } else if self.showing {
            Look::Hints
        } else {
            Look::On
        }
    }

    pub fn tooltip(self) -> &'static str {
        if !self.trusted {
            "Hootkey: Accessibility is off"
        } else if self.failed {
            "Hootkey: the hints couldn't start; the log says why"
        } else if self.worker_panicked {
            "Hootkey: part of it stopped working; \"Reload config\" starts it again"
        } else if self.bad_config {
            "Hootkey: a value in config.toml is wrong; the log says which"
        } else if self.secure_input {
            "Hootkey: secure input is on, so the hotkey can't work"
        } else if self.paused {
            "Hootkey (paused)"
        } else {
            "Hootkey"
        }
    }
}

/// The lines at the top of the menu, above a separator, if any.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Lines {
    access: bool,
    recording: bool,
}

impl Lines {
    fn any(self) -> bool {
        self.access || self.recording
    }
}

pub struct MenuBar {
    icon: TrayIcon,
    menu: Menu,
    pause: CheckMenuItem,
    vision: CheckMenuItem,
    /// "Calibrate camera", greyed while it can't start.
    calibrate: MenuItem,
    calibrate_enabled: bool,
    save: CheckMenuItem,
    access: MenuItem,
    recording: MenuItem,
    separator: PredefinedMenuItem,
    /// The lines in the menu now.
    lines: Lines,
    look: Look,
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
        let calibrate = MenuItem::new("Calibrate camera", true, None);
        let open_config = MenuItem::new("Open config file", true, None);
        let reload = MenuItem::new("Reload config", true, None);
        let open_logs = MenuItem::new("Open log folder", true, None);
        let save = CheckMenuItem::new("Save hints at each hotkey", true, false, None);
        let quit = MenuItem::new("Quit Hootkey", true, None);
        let access = MenuItem::new(ACCESS_LINE, true, None);
        let recording = MenuItem::new(RECORDING_LINE, true, None);
        let menu = Menu::new();
        menu.append_items(&[
            &pause,
            &vision,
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
            (calibrate.id().clone(), Command::Calibrate),
            (open_config.id().clone(), Command::OpenConfig),
            (reload.id().clone(), Command::ReloadConfig),
            (open_logs.id().clone(), Command::OpenLogs),
            (save.id().clone(), Command::SaveHints),
            (quit.id().clone(), Command::Quit),
            (access.id().clone(), Command::ShowAccess),
            (recording.id().clone(), Command::ShowRecording),
        ];
        MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
            if let Some((_, c)) = ids.iter().find(|(id, _)| *id == e.id) {
                commands(*c);
            }
        })));
        // Clicks and mouse moves over the icon would queue up unread.
        TrayIconEvent::set_event_handler(Some(|_: TrayIconEvent| {}));

        let icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu.clone()))
            .with_tooltip(state.tooltip())
            .with_icon_templated(icon(state.look())?)
            .build()
            .map_err(err)?;
        let mut bar = Self {
            icon,
            menu,
            pause,
            vision,
            calibrate,
            calibrate_enabled: true,
            save,
            access,
            recording,
            separator: PredefinedMenuItem::separator(),
            lines: Lines::default(),
            look: state.look(),
        };
        bar.show(state);
        Ok(bar)
    }

    pub fn show(&mut self, state: State) {
        self.pause.set_checked(state.paused);
        let _ = self.icon.set_tooltip(Some(state.tooltip()));
        if state.look() != self.look {
            self.look = state.look();
            match icon(self.look) {
                Ok(icon) => {
                    let _ = self.icon.set_icon_templated(Some(icon));
                }
                Err(e) => tracing::warn!("the menu bar icon: {e}"),
            }
        }
        if state.lines() != self.lines
            && let Err(e) = self.show_lines(state.lines())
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

    /// Greys "Calibrate camera" while it can't start: without hints or
    /// while its dots are up, as Windows' tray does, and while macOS asks
    /// for the camera.
    pub fn show_calibrate(&mut self, enabled: bool) {
        if enabled != self.calibrate_enabled {
            self.calibrate.set_enabled(enabled);
            self.calibrate_enabled = enabled;
        }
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

fn icon(look: Look) -> Result<Icon, String> {
    let side = icons::MENU_BAR_SIDE;
    Icon::from_rgba(icons::menu_bar(look)?, side, side).map_err(err)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(fine.look(), Look::On);
        assert_eq!(fine.tooltip(), "Hootkey");
        assert!(!fine.lines().any());

        let no_vision = State {
            needs_recording: true,
            ..fine
        };
        assert_eq!(no_vision.look(), Look::On, "it's optional, so no dot");
        assert_eq!(no_vision.tooltip(), "Hootkey");
        assert!(no_vision.lines().recording && !no_vision.lines().access);

        let showing = State {
            showing: true,
            ..fine
        };
        assert_eq!(showing.look(), Look::Hints);
        assert_eq!(showing.tooltip(), "Hootkey");

        let paused = State {
            paused: true,
            ..fine
        };
        assert_eq!(paused.look(), Look::Off);
        assert_eq!(paused.tooltip(), "Hootkey (paused)");

        let secure = State {
            secure_input: true,
            ..paused
        };
        assert_eq!(secure.look(), Look::Off);
        assert_eq!(
            State {
                showing: true,
                ..secure
            }
            .look(),
            Look::Off,
            "closed eyes win over hints"
        );
        assert_eq!(
            secure.tooltip(),
            "Hootkey: secure input is on, so the hotkey can't work"
        );

        let bad_config = State {
            bad_config: true,
            ..secure
        };
        assert_eq!(bad_config.look(), Look::Attention, "the dot wins too");
        assert_eq!(
            bad_config.tooltip(),
            "Hootkey: a value in config.toml is wrong; the log says which"
        );

        let worker_panicked = State {
            worker_panicked: true,
            ..bad_config
        };
        assert_eq!(worker_panicked.look(), Look::Attention);
        assert_eq!(
            worker_panicked.tooltip(),
            "Hootkey: part of it stopped working; \"Reload config\" starts it again"
        );
        assert_eq!(
            State {
                worker_panicked: true,
                ..fine
            }
            .look(),
            Look::Attention
        );

        let failed = State {
            failed: true,
            ..worker_panicked
        };
        assert_eq!(failed.look(), Look::Attention);
        assert_eq!(
            failed.tooltip(),
            "Hootkey: the hints couldn't start; the log says why"
        );
        assert_eq!(
            State {
                failed: true,
                ..fine
            }
            .look(),
            Look::Attention
        );

        let off = State {
            trusted: false,
            ..failed
        };
        assert_eq!(off.look(), Look::Attention);
        assert_eq!(off.tooltip(), "Hootkey: Accessibility is off");
        assert!(off.lines().access && !off.lines().recording);
    }
}

// SPDX-License-Identifier: GPL-3.0-or-later
//! The menu bar item: Windows' tray menu, with a line at the top while
//! Accessibility is off. tray-icon draws it as an `NSStatusItem`; it needs
//! only AppKit's run loop to be running (M3 step 6).
//!
//! Secure input has no line, only the outline and the tooltip: opening the
//! menu takes the keyboard from the password field, which ends secure
//! input, so the line went within a second (seen 2026-11-28).

#![forbid(unsafe_code)]

use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// The pause item was clicked; its check mark says which way.
    TogglePause,
    OpenConfig,
    ReloadConfig,
    OpenLogs,
    Quit,
    /// The Accessibility line was clicked.
    ShowAccess,
}

/// The line at the top of the menu while Accessibility is off.
pub const ACCESS_LINE: &str = "Accessibility is off. Switch it on…";

/// What the menu bar item shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    pub paused: bool,
    pub trusted: bool,
    pub secure_input: bool,
    /// The hints couldn't start; the log says why.
    pub failed: bool,
}

impl State {
    /// Paused, or something stops the hotkey: the icon shows an outline.
    pub fn dimmed(self) -> bool {
        self.paused || !self.trusted || self.secure_input || self.failed
    }

    pub fn tooltip(self) -> &'static str {
        if !self.trusted {
            "Hootkey: Accessibility is off"
        } else if self.failed {
            "Hootkey: the hints couldn't start; the log says why"
        } else if self.secure_input {
            "Hootkey: secure input is on, so the hotkey can't work"
        } else if self.paused {
            "Hootkey (paused)"
        } else {
            "Hootkey"
        }
    }
}

pub struct MenuBar {
    icon: TrayIcon,
    menu: Menu,
    pause: CheckMenuItem,
    access: MenuItem,
    separator: PredefinedMenuItem,
    /// Whether the Accessibility line is in the menu now.
    access_shown: bool,
    dimmed: bool,
}

impl std::fmt::Debug for MenuBar {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MenuBar")
            .field("access_shown", &self.access_shown)
            .field("dimmed", &self.dimmed)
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
        let open_config = MenuItem::new("Open config file", true, None);
        let reload = MenuItem::new("Reload config", true, None);
        let open_logs = MenuItem::new("Open log folder", true, None);
        let quit = MenuItem::new("Quit Hootkey", true, None);
        let access = MenuItem::new(ACCESS_LINE, true, None);
        let menu = Menu::new();
        menu.append_items(&[
            &pause,
            &PredefinedMenuItem::separator(),
            &open_config,
            &reload,
            &open_logs,
            &PredefinedMenuItem::separator(),
            &quit,
        ])
        .map_err(err)?;

        let ids = [
            (pause.id().clone(), Command::TogglePause),
            (open_config.id().clone(), Command::OpenConfig),
            (reload.id().clone(), Command::ReloadConfig),
            (open_logs.id().clone(), Command::OpenLogs),
            (quit.id().clone(), Command::Quit),
            (access.id().clone(), Command::ShowAccess),
        ];
        MenuEvent::set_event_handler(Some(move |e: MenuEvent| {
            if let Some((_, c)) = ids.iter().find(|(id, _)| *id == e.id) {
                commands(*c);
            }
        }));
        // Clicks and mouse moves over the icon would queue up unread.
        TrayIconEvent::set_event_handler(Some(|_: TrayIconEvent| {}));

        let icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu.clone()))
            .with_tooltip(state.tooltip())
            .with_icon_templated(icon(state.dimmed())?)
            .build()
            .map_err(err)?;
        let mut bar = Self {
            icon,
            menu,
            pause,
            access,
            separator: PredefinedMenuItem::separator(),
            access_shown: false,
            dimmed: state.dimmed(),
        };
        bar.show(state);
        Ok(bar)
    }

    pub fn show(&mut self, state: State) {
        self.pause.set_checked(state.paused);
        let _ = self.icon.set_tooltip(Some(state.tooltip()));
        if state.dimmed() != self.dimmed {
            self.dimmed = state.dimmed();
            match icon(self.dimmed) {
                Ok(icon) => {
                    let _ = self.icon.set_icon_templated(Some(icon));
                }
                Err(e) => tracing::warn!("the menu bar icon: {e}"),
            }
        }
        if state.trusted == self.access_shown
            && let Err(e) = self.show_access_line(!state.trusted)
        {
            tracing::warn!("the menu's Accessibility line: {e}");
        }
    }

    /// Puts the Accessibility line and a separator at the top, or takes
    /// them out.
    fn show_access_line(&mut self, show: bool) -> Result<(), String> {
        if show {
            self.menu.insert(&self.access, 0).map_err(err)?;
            self.menu.insert(&self.separator, 1).map_err(err)?;
        } else {
            self.menu.remove(&self.separator).map_err(err)?;
            self.menu.remove(&self.access).map_err(err)?;
        }
        self.access_shown = show;
        Ok(())
    }
}

/// The icon's side in pixels: the menu bar's 22 points at 2×. tray-icon
/// scales it to the menu bar's height.
const SIDE: u32 = 44;

/// A rounded square with an H cut out, black on clear, for macOS to draw
/// as a template in the menu bar's own colours. Dimmed, only its outline
/// and the H. 32 pixels across (16 points), as Apple's guidelines suggest.
fn icon_rgba(dimmed: bool) -> Vec<u8> {
    // Inside a rounded square of half-size `half` and corner radius `r`.
    let inside = |x: f32, y: f32, half: f32, r: f32| {
        let qx = (x.abs() - (half - r)).max(0.0);
        let qy = (y.abs() - (half - r)).max(0.0);
        qx * qx + qy * qy <= r * r && x.abs() <= half && y.abs() <= half
    };
    let mut rgba = Vec::with_capacity((SIDE * SIDE * 4) as usize);
    for py in 0..SIDE {
        for px in 0..SIDE {
            let (x, y) = (px as f32 + 0.5 - 22.0, py as f32 + 0.5 - 22.0);
            let letter = ((15..19).contains(&px) || (25..29).contains(&px))
                && (14..30).contains(&py)
                || (15..29).contains(&px) && (20..24).contains(&py);
            let ink = if dimmed {
                letter || inside(x, y, 16.0, 7.0) && !inside(x, y, 13.0, 4.0)
            } else {
                inside(x, y, 16.0, 7.0) && !letter
            };
            rgba.extend_from_slice(&[0, 0, 0, if ink { 255 } else { 0 }]);
        }
    }
    rgba
}

fn icon(dimmed: bool) -> Result<Icon, String> {
    Icon::from_rgba(icon_rgba(dimmed), SIDE, SIDE).map_err(err)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha(rgba: &[u8], x: u32, y: u32) -> u8 {
        rgba[((y * SIDE + x) * 4 + 3) as usize]
    }

    #[test]
    fn the_icon_is_a_square_with_the_h_cut_out() {
        let on = icon_rgba(false);
        assert_eq!(on.len(), (SIDE * SIDE * 4) as usize);
        assert_eq!(alpha(&on, 0, 0), 0, "clear margin");
        assert_eq!(alpha(&on, 6, 6), 0, "rounded corner");
        assert_eq!(alpha(&on, 10, 22), 255, "the square");
        assert_eq!(alpha(&on, 16, 22), 0, "the H");
        assert_eq!(alpha(&on, 22, 21), 0, "the H's bar");
        assert_eq!(alpha(&on, 22, 10), 255, "above the bar");
        assert!(on.chunks(4).all(|p| p[..3] == [0, 0, 0]), "black only");
    }

    #[test]
    fn the_dimmed_icon_is_an_outline_with_the_h() {
        let off = icon_rgba(true);
        assert_eq!(alpha(&off, 7, 22), 255, "the outline");
        assert_eq!(alpha(&off, 11, 22), 0, "inside the outline");
        assert_eq!(alpha(&off, 16, 22), 255, "the H");
        assert_eq!(alpha(&off, 22, 10), 0, "above the bar");
    }

    #[test]
    fn the_tooltip_and_the_outline_follow_the_state() {
        let fine = State {
            paused: false,
            trusted: true,
            secure_input: false,
            failed: false,
        };
        assert!(!fine.dimmed());
        assert_eq!(fine.tooltip(), "Hootkey");

        let paused = State {
            paused: true,
            ..fine
        };
        assert!(paused.dimmed());
        assert_eq!(paused.tooltip(), "Hootkey (paused)");

        let secure = State {
            secure_input: true,
            ..paused
        };
        assert!(secure.dimmed());
        assert_eq!(
            secure.tooltip(),
            "Hootkey: secure input is on, so the hotkey can't work"
        );

        let failed = State {
            failed: true,
            ..secure
        };
        assert!(failed.dimmed());
        assert_eq!(
            failed.tooltip(),
            "Hootkey: the hints couldn't start; the log says why"
        );
        assert!(
            State {
                failed: true,
                ..fine
            }
            .dimmed()
        );

        let off = State {
            trusted: false,
            ..failed
        };
        assert!(off.dimmed());
        assert_eq!(off.tooltip(), "Hootkey: Accessibility is off");
    }
}

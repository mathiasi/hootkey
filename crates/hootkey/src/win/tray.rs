// SPDX-License-Identifier: GPL-3.0-or-later
//! The tray icon and its menu. The icon is the owl (D-055), at the size the
//! taskbar shows it and in its colours.

#![forbid(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::sync::mpsc::Sender;

use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};

use super::sys;
use crate::config;
use crate::icons::{self, Look};

/// The message Explorer sends tray-icon's window for clicks on the icon:
/// `WM_USER_TRAYICON` in tray-icon 0.28's Windows code, which doesn't
/// export it. Check it again when tray-icon is upgraded.
const TRAY_CALLBACK: u32 = 6002;

/// The tooltip's length in UTF-16 units. Windows holds 127; this leaves a
/// margin.
const TOOLTIP_MAX: usize = 120;
/// What [`Tray::show_state`] puts before a problem.
const PROBLEM_PREFIX: &str = "Hootkey: ";
/// The most of a problem the tooltip shows.
pub const PROBLEM_MAX: usize = TOOLTIP_MAX - PROBLEM_PREFIX.len();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// The pause item was clicked; its check mark says which way.
    TogglePause,
    /// The vision item was clicked; its check mark says which way.
    ToggleVision,
    /// "Camera": gaze on or off, written to the config (M4's step 7).
    ToggleCamera,
    /// "Calibrate camera" (M4).
    Calibrate,
    OpenConfig,
    ReloadConfig,
    OpenLogs,
    Quit,
}

pub struct Tray {
    icon: TrayIcon,
    pause: CheckMenuItem,
    vision: CheckMenuItem,
    camera: CheckMenuItem,
    calibrate: MenuItem,
    look: Cell<Look>,
    /// What was last set, so that the one-second tick changes only what
    /// changed.
    tooltip: RefCell<String>,
    camera_shown: RefCell<Option<(bool, String)>>,
    calibrate_shown: Cell<Option<(bool, bool)>>,
}

/// The calibration item's words, and when asked to calibrate again.
const CALIBRATE: &str = "Calibrate camera";
const CALIBRATE_AGAIN: &str = "Calibrate camera again";

fn err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

impl Tray {
    /// `wake` runs after each command is sent, on the thread that owns the
    /// tray (this one), to have the app look at its commands.
    pub fn new(
        commands: Sender<Command>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self, String> {
        let pause = CheckMenuItem::new("Pause hints", true, false, None);
        let vision = CheckMenuItem::new("Pause vision", true, false, None);
        let camera = CheckMenuItem::new(camera_text("off"), true, false, None);
        let calibrate = MenuItem::new(CALIBRATE, true, None);
        let open_config = MenuItem::new("Open config file", true, None);
        let reload = MenuItem::new("Reload config", true, None);
        let open_logs = MenuItem::new("Open log folder", true, None);
        let quit = MenuItem::new("Quit Hootkey", true, None);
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
            (quit.id().clone(), Command::Quit),
        ];
        MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
            if let Some((_, c)) = ids.iter().find(|(id, _)| *id == e.id) {
                let _ = commands.send(*c);
                wake();
            }
        })));

        // Clicks and mouse moves over the icon would queue up unread.
        TrayIconEvent::set_event_handler(Some(|_: TrayIconEvent| {}));

        let icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("Hootkey")
            .with_icon(icon(Look::On)?)
            .build()
            .map_err(err)?;
        Ok(Self {
            icon,
            pause,
            vision,
            camera,
            calibrate,
            look: Cell::new(Look::On),
            tooltip: RefCell::new("Hootkey".into()),
            camera_shown: RefCell::new(None),
            calibrate_shown: Cell::new(None),
        })
    }

    /// Lets Explorer's clicks on the icon through, for a Hootkey above
    /// medium integrity (D-048): Explorer runs at medium, so Windows would
    /// drop them (UIPI). tray-icon already lets `TaskbarCreated` through.
    pub fn let_clicks_through(&self) -> Result<(), String> {
        sys::let_through(self.icon.window_handle() as isize, TRAY_CALLBACK)
    }

    /// Shows whether vision is paused. With `vision = "off"` in the config
    /// there is nothing to resume, so the item is checked and greyed.
    pub fn show_vision(&self, paused: bool, off_in_config: bool) {
        self.vision.set_checked(paused || off_in_config);
        self.vision.set_enabled(!off_in_config);
    }

    /// The calibration item: greyed while it can't start, as when hints are
    /// paused or it is already running, and worded to ask when the camera
    /// or the monitors changed since the last calibration.
    pub fn show_calibrate(&self, enabled: bool, again: bool) {
        if self.calibrate_shown.replace(Some((enabled, again))) == Some((enabled, again)) {
            return;
        }
        self.calibrate.set_enabled(enabled);
        self.calibrate
            .set_text(if again { CALIBRATE_AGAIN } else { CALIBRATE });
    }

    /// The camera item: checked while gaze is on, and what gaze is doing
    /// in its words.
    pub fn show_camera(&self, on: bool, state: &str) {
        let mut shown = self.camera_shown.borrow_mut();
        if shown
            .as_ref()
            .is_some_and(|(o, s)| *o == on && s.as_str() == state)
        {
            return;
        }
        self.camera.set_checked(on);
        self.camera.set_text(camera_text(state));
        *shown = Some((on, state.to_owned()));
    }

    /// Shows whether hints are paused, and why if something is wrong: a
    /// problem puts a dot on the owl, and pausing closes its eyes. With
    /// gaze on, the tooltip says what it is doing (`camera`).
    pub fn show_state(&self, paused: bool, problem: Option<&str>, camera: Option<&str>) {
        self.pause.set_checked(paused);
        let look = if problem.is_some() {
            Look::Attention
        } else if paused {
            Look::Off
        } else {
            Look::On
        };
        if look != self.look.get() {
            self.look.set(look);
            self.redraw();
        }
        let tooltip = tooltip(paused, problem, camera);
        let tooltip = config::utf16_prefix(&tooltip, TOOLTIP_MAX);
        // Kept only once set, so a failed set is tried again next time.
        if *self.tooltip.borrow() != tooltip && self.icon.set_tooltip(Some(&tooltip)).is_ok() {
            *self.tooltip.borrow_mut() = tooltip;
        }
    }

    /// Draws the icon again, for a taskbar whose scale or colours changed.
    pub fn redraw(&self) {
        match icon(self.look.get()) {
            Ok(icon) => {
                let _ = self.icon.set_icon(Some(icon));
            }
            Err(e) => tracing::warn!("the tray icon: {e}"),
        }
    }
}

/// The camera item's words.
fn camera_text(state: &str) -> String {
    format!("Camera: {state}")
}

/// The tooltip: a problem first, then the pause, then the camera.
fn tooltip(paused: bool, problem: Option<&str>, camera: Option<&str>) -> String {
    match (problem, paused, camera) {
        (Some(p), ..) => format!("{PROBLEM_PREFIX}{p}"),
        (None, true, _) => "Hootkey (paused)".to_owned(),
        (None, false, Some(c)) => format!("Hootkey. {}", camera_text(c)),
        (None, false, None) => "Hootkey".to_owned(),
    }
}

/// The owl at the taskbar's icon size: near-black on a light taskbar, white
/// on a dark one.
fn icon(look: Look) -> Result<Icon, String> {
    let ink = if sys::light_taskbar() {
        [26, 26, 26]
    } else {
        [255, 255, 255]
    };
    let (rgba, side) = icons::tray(look, sys::tray_icon_side(), ink)?;
    Icon::from_rgba(rgba, side, side).map_err(err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tooltip_says_the_problem_then_the_pause_then_the_camera() {
        let cam = Some("the left monitor");
        assert_eq!(
            tooltip(false, Some("vision: no GPU"), cam),
            "Hootkey: vision: no GPU"
        );
        assert_eq!(tooltip(true, None, cam), "Hootkey (paused)");
        assert_eq!(
            tooltip(false, None, cam),
            "Hootkey. Camera: the left monitor"
        );
        assert_eq!(tooltip(false, None, None), "Hootkey");
    }
}

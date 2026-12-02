// SPDX-License-Identifier: GPL-3.0-or-later
//! The tray icon and its menu.

#![forbid(unsafe_code)]

use std::sync::mpsc::Sender;

use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// The pause item was clicked; its check mark says which way.
    TogglePause,
    /// The vision item was clicked; its check mark says which way.
    ToggleVision,
    OpenConfig,
    ReloadConfig,
    OpenLogs,
    Quit,
}

pub struct Tray {
    icon: TrayIcon,
    pause: CheckMenuItem,
    vision: CheckMenuItem,
}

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
        let open_config = MenuItem::new("Open config file", true, None);
        let reload = MenuItem::new("Reload config", true, None);
        let open_logs = MenuItem::new("Open log folder", true, None);
        let quit = MenuItem::new("Quit Hootkey", true, None);
        let menu = Menu::new();
        menu.append_items(&[
            &pause,
            &vision,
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
            (open_config.id().clone(), Command::OpenConfig),
            (reload.id().clone(), Command::ReloadConfig),
            (open_logs.id().clone(), Command::OpenLogs),
            (quit.id().clone(), Command::Quit),
        ];
        MenuEvent::set_event_handler(Some(move |e: MenuEvent| {
            if let Some((_, c)) = ids.iter().find(|(id, _)| *id == e.id) {
                let _ = commands.send(*c);
                wake();
            }
        }));

        // Clicks and mouse moves over the icon would queue up unread.
        TrayIconEvent::set_event_handler(Some(|_: TrayIconEvent| {}));

        let icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("Hootkey")
            .with_icon(icon(false)?)
            .build()
            .map_err(err)?;
        Ok(Self {
            icon,
            pause,
            vision,
        })
    }

    /// Shows whether vision is paused. With `vision = "off"` in the config
    /// there is nothing to resume, so the item is checked and greyed.
    pub fn show_vision(&self, paused: bool, off_in_config: bool) {
        self.vision.set_checked(paused || off_in_config);
        self.vision.set_enabled(!off_in_config);
    }

    /// Shows whether hints are paused, and why if something is wrong.
    pub fn show_state(&self, paused: bool, problem: Option<&str>) {
        self.pause.set_checked(paused);
        if let Ok(icon) = icon(paused || problem.is_some()) {
            let _ = self.icon.set_icon(Some(icon));
        }
        let tooltip = match (problem, paused) {
            (Some(p), _) => format!("Hootkey: {p}"),
            (None, true) => "Hootkey (paused)".to_string(),
            (None, false) => "Hootkey".to_string(),
        };
        // The tooltip is limited to 127 characters.
        let tooltip: String = tooltip.chars().take(120).collect();
        let _ = self.icon.set_tooltip(Some(tooltip));
    }
}

/// A 32 × 32 yellow rounded square with a dark H, or grey when off.
fn icon(off: bool) -> Result<Icon, String> {
    const N: u32 = 32;
    let (fill, edge, ink): ([u8; 3], [u8; 3], [u8; 3]) = if off {
        ([170, 170, 170], [110, 110, 110], [60, 60, 60])
    } else {
        ([255, 217, 26], [140, 107, 0], [26, 26, 26])
    };
    // Inside a rounded square of half-size `half` and corner radius `r`.
    let inside = |x: f32, y: f32, half: f32, r: f32| {
        let qx = (x.abs() - (half - r)).max(0.0);
        let qy = (y.abs() - (half - r)).max(0.0);
        qx * qx + qy * qy <= r * r && x.abs() <= half && y.abs() <= half
    };
    let mut rgba = Vec::with_capacity((N * N * 4) as usize);
    for py in 0..N {
        for px in 0..N {
            let (x, y) = (px as f32 + 0.5 - 16.0, py as f32 + 0.5 - 16.0);
            let letter = ((9..13).contains(&px) || (19..23).contains(&px)) && (8..24).contains(&py)
                || (9..23).contains(&px) && (14..18).contains(&py);
            let pixel = if !inside(x, y, 15.0, 6.0) {
                [0, 0, 0, 0]
            } else if letter {
                [ink[0], ink[1], ink[2], 255]
            } else if !inside(x, y, 13.0, 4.0) {
                [edge[0], edge[1], edge[2], 255]
            } else {
                [fill[0], fill[1], fill[2], 255]
            };
            rgba.extend_from_slice(&pixel);
        }
    }
    Icon::from_rgba(rgba, N, N).map_err(err)
}

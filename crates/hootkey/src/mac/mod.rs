// SPDX-License-Identifier: GPL-3.0-or-later
//! The Mac app (M3 step 6). So far it runs the menu bar item and the
//! Accessibility window; the hotkey and the hints come after M2 step 8.

mod access;
mod app;
mod menu;
pub mod signals;
mod timer;

pub use app::run;

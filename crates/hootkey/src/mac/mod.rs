// SPDX-License-Identifier: GPL-3.0-or-later
//! The Mac app (M3 step 6). So far it runs the menu bar item, the
//! Accessibility window and the overlay's empty panels; the hotkey and the
//! hints come after M2 step 8.

mod access;
mod app;
mod displays;
mod menu;
pub mod signals;
mod timer;

pub use app::run;

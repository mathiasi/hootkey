// SPDX-License-Identifier: GPL-3.0-or-later
//! The Mac app (M3 step 6): the menu bar item, the Accessibility window,
//! and the hints from the engine with the Mac's backends.

mod access;
mod app;
mod clicks;
mod displays;
mod front;
pub mod guard;
mod hint_dump;
mod measure;
mod menu;
mod power;
mod qos;
pub mod signals;
mod timer;
mod walks;
mod watched;

pub use app::run;

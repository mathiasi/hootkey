// SPDX-License-Identifier: GPL-3.0-or-later
//! The Mac app (M3 step 6): the menu bar item, the window that asks for
//! permissions, and the hints from the engine with the Mac's backends.

mod access;
mod app;
mod clicks;
mod displays;
mod front;
pub mod guard;
mod hint_dump;
mod measure;
mod menu;
mod notified;
mod power;
mod qos;
mod recording;
pub mod signals;
mod timer;
mod walks;
mod watched;

pub use app::run;

// SPDX-License-Identifier: GPL-3.0-or-later
//! Types shared by every Hootkey crate, and [`whole_file`], for the crates
//! that write files.
//!
//! Coordinates are monitor-local physical pixels: each element, hint and dirty
//! rect belongs to one monitor, with its origin at that monitor's top-left
//! pixel. Only input injection uses [`GlobalPoint`], via [`Monitor::to_global`].

#![forbid(unsafe_code)]

mod element;
mod geometry;
mod keys;
pub mod labels;
pub mod merge;
pub mod rank;
mod stack;
mod time;
pub mod whole_file;

pub use element::{Element, Role, Source};
pub use geometry::{GlobalPoint, Monitor, MonitorId, Point, Rect};
pub use keys::{DEFAULT_ALPHABET, HOME_ROW, Modifiers, PhysicalKey};
pub use labels::{Label, Narrowed};
pub use stack::{StackedWindow, WindowStack};
pub use time::Timestamp;

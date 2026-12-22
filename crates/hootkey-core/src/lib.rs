// SPDX-License-Identifier: GPL-3.0-or-later
//! Types shared by every Hootkey crate, [`whole_file`], for the crates that
//! write files, and [`lock`], for those that share state between threads.
//!
//! Coordinates are monitor-local: each element, hint and dirty rect belongs
//! to one monitor, with its origin at that monitor's top-left pixel. They are
//! in its physical pixels, but for vision's, whose types name another
//! [`space`]. Only input injection uses [`GlobalPoint`], via
//! [`Monitor::to_global`].

#![forbid(unsafe_code)]

mod element;
mod geometry;
mod keys;
pub mod labels;
pub mod merge;
pub mod rank;
pub mod space;
mod stack;
mod sync;
mod time;
pub mod whole_file;

pub use element::{Element, Role, Source};
pub use geometry::{GlobalPoint, Monitor, MonitorId, Point, Rect, Scale};
pub use keys::{DEFAULT_ALPHABET, HOME_ROW, Modifiers, PhysicalKey};
pub use labels::{Label, Narrowed};
pub use stack::{StackedWindow, WindowStack};
pub use sync::{lock, unpoisoned};
pub use time::Timestamp;

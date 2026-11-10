// SPDX-License-Identifier: GPL-3.0-or-later
//! Spike A's harness, as a library so the Tauri candidate
//! (`spikes/overlay-tauri`) uses the same hook, driver, observer and report.
#![cfg(windows)]

pub mod checks;
pub mod common;
pub mod harness;
pub mod input;
pub mod native;
pub mod observer;

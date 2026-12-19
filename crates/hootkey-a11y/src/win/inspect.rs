// SPDX-License-Identifier: GPL-3.0-or-later
//! One-shot reads for tools such as `hootkey-bench collect`: the windows a
//! hint could be on, and one walk of a window with Hootkey's own query.
//! The provider doesn't use this.
//!
//! Executable names and window classes only: never titles, element names
//! or text.

use std::fmt;
use std::time::Duration;

use super::desk;
pub use super::uia::{Com, WalkError};
use crate::clickable::RawElement;
use crate::geom::ScreenRect;

/// A top-level window, as the provider lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Window {
    /// The window's handle, as a number.
    pub key: isize,
    /// DWM's frame bounds, in physical pixels.
    pub rect: ScreenRect,
    pub exe: String,
    pub class: String,
    pub foreground: bool,
    /// `IsHungAppWindow`: don't walk it.
    pub hung: bool,
}

/// The windows a hint could be on, topmost first: shown, not minimised,
/// not cloaked, not ours and not transparent to the mouse. Some may be
/// covered by others entirely.
pub fn windows() -> Vec<Window> {
    let front = desk::foreground();
    desk::list()
        .into_iter()
        .map(|w| Window {
            key: w.key,
            rect: w.rect,
            exe: desk::exe_of(w.key),
            class: desk::class_of(w.key),
            foreground: Some(w.key) == front,
            hung: desk::is_hung(w.key),
        })
        .collect()
}

/// Walks windows with the provider's query: one `BuildUpdatedCache` over
/// the window's subtree, for the control elements that aren't off screen.
pub struct Walker(super::uia::Query);

impl fmt::Debug for Walker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Walker")
    }
}

impl Walker {
    /// COM must be started on this thread ([`Com::start`]).
    pub fn new(connection: Duration, transaction: Duration) -> Result<Self, String> {
        super::uia::Query::new(connection, transaction).map(Self)
    }

    /// Each element with its UI Automation control type ID. A tiny
    /// clickable one has the box around it instead, where it can
    /// ([`crate::clickable::grow_tiny`]).
    pub fn walk(&self, key: isize) -> Result<Vec<(RawElement, i32)>, WalkError> {
        let window =
            desk::window_rect(key).ok_or_else(|| WalkError::Failed("the window is gone".into()))?;
        self.0.walk_typed(desk::hwnd(key), window)
    }
}

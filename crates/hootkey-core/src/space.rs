// SPDX-License-Identifier: GPL-3.0-or-later
//! The coordinate spaces of one monitor. A [`Rect`](crate::Rect) or a
//! [`Point`](crate::Point) carries the one it is in as a type, so using it in
//! another is a compile error:
//!
//! - [`Physical`]: the monitor's own pixels. What a plain `Rect` is in, and
//!   everything but vision: elements, gaps, windows, hints and the cursor.
//! - [`Image`]: the pixels of capture's images: what changed, and what is
//!   read. The monitor's own pixels on Windows, its points on the Mac, where
//!   a Retina display has two pixels to a point (D-050).
//! - [`Logical`]: the monitor's logical pixels, which tiles are laid out in.
//! - [`Tile`]: logical pixels from one tile's corner: what the detector
//!   finds.
//!
//! A [`Scale`](crate::Scale) converts between logical pixels and those of an
//! image or a monitor, and only a tile's place takes what is in it to the
//! monitor. [`GlobalPoint`](crate::GlobalPoint) is a type of its own, since
//! it isn't of one monitor.

use std::fmt::Debug;
use std::hash::Hash;

/// A coordinate space, as a type.
pub trait Space: Copy + Debug + Default + Eq + Hash + Send + Sync + 'static {}

/// A space of real pixels, which a logical one may have several of.
pub trait Pixels: Space {}

/// The monitor's own pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Physical;

/// The pixels of capture's images of the monitor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Image;

/// The monitor's logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Logical;

/// Logical pixels from the top left of one tile.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Tile;

impl Space for Physical {}
impl Space for Image {}
impl Space for Logical {}
impl Space for Tile {}

impl Pixels for Physical {}
impl Pixels for Image {}

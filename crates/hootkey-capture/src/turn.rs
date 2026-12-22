// SPDX-License-Identifier: GPL-3.0-or-later
//! A turned monitor's image, which Desktop Duplication gives unturned: as
//! large as the monitor is at 0°, with the desktop sideways or upside down in
//! it. Here its rects and pixels become the monitor's. Platform-free, so that
//! every turn is tested everywhere.

#![forbid(unsafe_code)]

use hootkey_core::Rect;
use hootkey_core::space::{Image, Space};

/// The pixels of the image as it comes. Those of [`Image`] are the monitor's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Unturned;

impl Space for Unturned {}

/// How far a monitor is turned, as Windows counts it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Rotation {
    #[default]
    By0,
    /// The monitor's left edge is the image's bottom one.
    By90,
    By180,
    /// The monitor's left edge is the image's top one.
    By270,
}

impl Rotation {
    pub fn degrees(self) -> u32 {
        match self {
            Self::By0 => 0,
            Self::By90 => 90,
            Self::By180 => 180,
            Self::By270 => 270,
        }
    }

    /// The monitor's size from its image's, or the image's from the monitor's.
    pub fn size(self, (w, h): (u32, u32)) -> (u32, u32) {
        match self {
            Self::By0 | Self::By180 => (w, h),
            Self::By90 | Self::By270 => (h, w),
        }
    }

    /// Where on the monitor `r` is, which lies inside an image of `size`.
    pub fn to_monitor(self, r: &Rect<Unturned>, size: (u32, u32)) -> Rect<Image> {
        self.turn(r, size)
    }

    /// Where in an image of `size` the monitor's `r` is, which lies inside
    /// the monitor.
    pub fn to_image(self, r: &Rect<Image>, size: (u32, u32)) -> Rect<Unturned> {
        let back = match self {
            Self::By90 => Self::By270,
            Self::By270 => Self::By90,
            same => same,
        };
        back.turn(r, self.size(size))
    }

    fn turn<A: Space, B: Space>(self, r: &Rect<A>, (w, h): (u32, u32)) -> Rect<B> {
        let from_right = w as i32 - (r.x + r.w as i32);
        let from_bottom = h as i32 - (r.y + r.h as i32);
        match self {
            Self::By0 => Rect::at(r.x, r.y, r.w, r.h),
            Self::By90 => Rect::at(from_bottom, r.x, r.h, r.w),
            Self::By180 => Rect::at(from_right, from_bottom, r.w, r.h),
            Self::By270 => Rect::at(r.y, from_right, r.h, r.w),
        }
    }

    /// Copies the monitor's `area` out of `image` into `out`, the right way up
    /// and packed. False, copying nothing, if the area isn't inside the
    /// monitor or `out` has the wrong size.
    pub fn copy(self, image: &InMemory<'_>, area: &Rect<Image>, out: &mut [u8]) -> bool {
        let (w, h) = self.size(image.size);
        let inside = area.x >= 0
            && area.y >= 0
            && u64::from(area.x as u32) + u64::from(area.w) <= u64::from(w)
            && u64::from(area.y as u32) + u64::from(area.h) <= u64::from(h);
        if !inside || out.len() as u64 != area.area() * 4 {
            return false;
        }
        if out.is_empty() {
            return true;
        }
        let from = self.to_image(area, image.size);
        let lines = out.as_chunks_mut().0.chunks_exact_mut(area.w as usize);
        match self {
            Self::By0 => {
                for (y, line) in lines.enumerate() {
                    line.copy_from_slice(image.row(&from, y));
                }
            }
            Self::By180 => {
                for (y, line) in lines.rev().enumerate() {
                    for (to, pixel) in line.iter_mut().zip(image.row(&from, y).iter().rev()) {
                        *to = *pixel;
                    }
                }
            }
            Self::By90 => on_its_side(image, &from, out, |y| y, |x| from.h as usize - 1 - x),
            Self::By270 => on_its_side(image, &from, out, |y| from.w as usize - 1 - y, |x| x),
        }
        true
    }
}

type Pixel = [u8; 4];

/// An image as it comes, in memory the CPU can read.
#[derive(Clone, Copy, Debug)]
pub struct InMemory<'a> {
    bytes: &'a [u8],
    /// Bytes from one row to the next.
    pitch: usize,
    size: (u32, u32),
}

impl<'a> InMemory<'a> {
    /// `None` if `bytes` doesn't hold an image of `size`.
    pub fn new(bytes: &'a [u8], pitch: usize, size: (u32, u32)) -> Option<Self> {
        let fits = pitch >= size.0 as usize * 4 && bytes.len() >= bytes_of(pitch, size);
        fits.then_some(Self { bytes, pitch, size })
    }

    /// Row `y` of `area`, which lies inside the image.
    fn row(&self, area: &Rect<Unturned>, y: usize) -> &'a [Pixel] {
        let at = (area.y as usize + y) * self.pitch + area.x as usize * 4;
        self.bytes[at..at + area.w as usize * 4].as_chunks().0
    }
}

/// The bytes from an image's first pixel to its last: nothing follows the
/// last row.
pub fn bytes_of(pitch: usize, (w, h): (u32, u32)) -> usize {
    (h as usize).saturating_sub(1) * pitch + w as usize * 4
}

/// The columns that a quarter turn copies at a time, each from a row of its
/// own: a cache line of them. A line at a time, every pixel would come from
/// another cache line than the one before it.
const COLUMNS: usize = 16;

/// Copies `from`, turned by a quarter. The monitor's line `y` is the image's
/// column `column(y)`, and its column `x` the image's row `row(x)`, all
/// counted from the corner of what is copied.
fn on_its_side(
    image: &InMemory<'_>,
    from: &Rect<Unturned>,
    out: &mut [u8],
    column: impl Fn(usize) -> usize,
    row: impl Fn(usize) -> usize,
) {
    let (w, out) = (from.h as usize, out.as_chunks_mut::<4>().0);
    for left in (0..w).step_by(COLUMNS) {
        let n = COLUMNS.min(w - left);
        let mut rows: [&[Pixel]; COLUMNS] = [&[]; COLUMNS];
        for (i, r) in rows[..n].iter_mut().enumerate() {
            *r = image.row(from, row(left + i));
        }
        for (y, line) in out.chunks_exact_mut(w).enumerate() {
            let x = column(y);
            for (to, r) in line[left..left + n].iter_mut().zip(&rows) {
                *to = r[x];
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const ALL: [Rotation; 4] = [
        Rotation::By0,
        Rotation::By90,
        Rotation::By180,
        Rotation::By270,
    ];

    /// Where the monitor's pixel (x, y) is in its image, by what a real panel
    /// showed at 90° and 180°: as fractions of the width and height, at
    /// (y, 1 - x) and at (1 - x, 1 - y). 270° is the other way round from 90°.
    pub(crate) fn found_at(turn: Rotation, (x, y): (u32, u32), monitor: (u32, u32)) -> (u32, u32) {
        let (right, below) = (monitor.0 - 1 - x, monitor.1 - 1 - y);
        match turn {
            Rotation::By0 => (x, y),
            Rotation::By90 => (y, right),
            Rotation::By180 => (right, below),
            Rotation::By270 => (below, x),
        }
    }

    /// Every monitor pixel in `r`, and where it is in the image.
    fn pixels(turn: Rotation, r: &Rect<Image>, monitor: (u32, u32)) -> Vec<(u32, u32)> {
        let (x, y) = (r.x as u32, r.y as u32);
        (y..y + r.h)
            .flat_map(|y| (x..x + r.w).map(move |x| (x, y)))
            .map(|p| found_at(turn, p, monitor))
            .collect()
    }

    /// The tiles of a monitor as vision lays them out at 100%: 256 pixels
    /// wide, each 224 after the one before, but the last ends at the edge.
    pub(crate) fn tiles((w, h): (u32, u32)) -> Vec<Rect<Image>> {
        let starts = |len: u32| {
            let last = len.saturating_sub(256);
            (0..last).step_by(224).chain([last])
        };
        starts(h)
            .flat_map(|y| starts(w).map(move |x| (x, y)))
            .map(|(x, y)| Rect::at(x as i32, y as i32, w.min(256), h.min(256)))
            .collect()
    }

    /// An image of `size` whose pixels all differ, with `gap` bytes between
    /// its rows that are no pixel's.
    fn image((w, h): (u32, u32), gap: usize) -> (Vec<u8>, usize) {
        let mut bytes = Vec::new();
        for y in 0..h {
            for x in 0..w {
                bytes.extend(pixel(x, y));
            }
            bytes.resize(bytes.len() + gap, 0xEE);
        }
        (bytes, w as usize * 4 + gap)
    }

    fn pixel(x: u32, y: u32) -> [u8; 4] {
        (x << 16 | y).to_le_bytes()
    }

    /// Not a multiple of a tile, nor of what is copied at a time.
    const SIZES: [(u32, u32); 4] = [(531, 309), (256, 224), (17, 33), (1, 5)];

    #[test]
    fn a_quarter_turn_swaps_the_sides() {
        let sizes = ALL.map(|t| t.size((2560, 1600)));
        let (lying, standing) = ((2560, 1600), (1600, 2560));
        assert_eq!(sizes, [lying, standing, lying, standing]);
        assert_eq!(ALL.map(Rotation::degrees), [0, 90, 180, 270]);
    }

    #[test]
    fn a_rect_covers_the_same_pixels_on_the_monitor_and_in_the_image() {
        for (turn, size) in ALL.iter().flat_map(|t| SIZES.map(|s| (*t, s))) {
            let monitor = turn.size(size);
            for r in tiles(monitor) {
                let there = turn.to_image(&r, size);
                let on = |v: i32, len: u32, p: u32| (v as u32..v as u32 + len).contains(&p);
                let found = pixels(turn, &r, monitor);
                assert_eq!(found.len() as u64, there.area());
                assert!(
                    found
                        .iter()
                        .all(|p| on(there.x, there.w, p.0) && on(there.y, there.h, p.1)),
                    "{turn:?} {size:?}: {r:?} at {there:?}"
                );
                assert_eq!(turn.to_monitor(&there, size), r, "{turn:?} and back");
            }
        }
    }

    #[test]
    fn an_area_is_copied_the_right_way_up() {
        for (turn, size) in ALL.iter().flat_map(|t| SIZES.map(|s| (*t, s))) {
            let (bytes, pitch) = image(size, 12);
            // The last row's gap needn't be there.
            let bytes = &bytes[..bytes_of(pitch, size)];
            let image = InMemory::new(bytes, pitch, size).unwrap();
            let monitor = turn.size(size);
            let mut areas = tiles(monitor);
            areas.push(Rect::at(0, 0, monitor.0, monitor.1));
            for area in areas {
                let mut out = vec![0; area.area() as usize * 4];
                assert!(turn.copy(&image, &area, &mut out));
                let right: Vec<u8> = pixels(turn, &area, monitor)
                    .into_iter()
                    .flat_map(|(x, y)| pixel(x, y))
                    .collect();
                assert!(out == right, "{turn:?} {size:?}: {area:?}");
            }
        }
    }

    #[test]
    fn what_is_not_on_the_monitor_is_not_copied() {
        let (bytes, pitch) = image((8, 6), 0);
        let image = InMemory::new(&bytes, pitch, (8, 6)).unwrap();
        for turn in ALL {
            let (w, h) = turn.size((8, 6));
            for (area, bytes) in [
                (Rect::at(1, 0, w, h), 8 * 6 * 4),
                (Rect::at(0, 1, w, h), 8 * 6 * 4),
                (Rect::at(-1, 0, 2, 2), 16),
                (Rect::at(0, -1, 2, 2), 16),
                (Rect::at(0, 0, 2, 2), 15),
                (Rect::at(0, 0, 2, 2), 20),
            ] {
                let mut out = vec![7; bytes];
                assert!(!turn.copy(&image, &area, &mut out), "{turn:?} {area:?}");
                assert!(out.iter().all(|&b| b == 7));
            }
            assert!(turn.copy(&image, &Rect::at(2, 2, 0, 3), &mut []));
        }
    }

    #[test]
    fn too_few_bytes_are_no_image() {
        let bytes = [0; 40];
        assert!(InMemory::new(&bytes, 16, (4, 2)).is_some());
        assert!(InMemory::new(&bytes, 24, (4, 2)).is_some(), "just enough");
        assert!(InMemory::new(&bytes, 28, (4, 2)).is_none());
        assert!(InMemory::new(&bytes, 12, (4, 2)).is_none(), "rows overlap");
    }
}

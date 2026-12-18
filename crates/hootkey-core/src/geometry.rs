// SPDX-License-Identifier: GPL-3.0-or-later

use std::fmt;
use std::marker::PhantomData;

use crate::space::{Logical, Physical, Pixels, Space, Tile};

/// Identifies a monitor for the life of one display configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MonitorId(pub u32);

/// A point on a monitor, in its own physical pixels unless `S` says another
/// [`space`](crate::space).
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Point<S = Physical> {
    pub x: i32,
    pub y: i32,
    space: PhantomData<S>,
}

impl Point {
    /// In the monitor's physical pixels. [`Point::at`] makes one in another
    /// space.
    pub const fn new(x: i32, y: i32) -> Self {
        Self::at(x, y)
    }
}

impl<S: Space> Point<S> {
    /// In the space that is asked for where it's used.
    pub const fn at(x: i32, y: i32) -> Self {
        Self {
            x,
            y,
            space: PhantomData,
        }
    }
}

impl Point<Logical> {
    /// The pixel nearest to it.
    pub fn to_pixels<P: Pixels>(self, scale: Scale<P>) -> Point<P> {
        let s = scale.get();
        Point::at(
            (f64::from(self.x) * s).round() as i32,
            (f64::from(self.y) * s).round() as i32,
        )
    }
}

impl Point<Tile> {
    /// The same point on the monitor that `tile` is of.
    pub fn on_monitor(self, tile: &Rect<Logical>) -> Point<Logical> {
        Point::at(tile.x + self.x, tile.y + self.y)
    }
}

/// Without its space, which the compiler has checked.
impl<S> fmt::Debug for Point<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Point")
            .field("x", &self.x)
            .field("y", &self.y)
            .finish()
    }
}

/// A rectangle on a monitor, in its own physical pixels unless `S` says
/// another [`space`](crate::space). Two in different spaces don't mix:
///
/// ```
/// use hootkey_core::{Rect, space};
///
/// let gap = Rect::new(0, 0, 300, 300);
/// let dirty = Rect::<space::Physical>::at(10, 10, 20, 20);
/// assert!(gap.intersection(&dirty).is_some());
/// ```
///
/// ```compile_fail,E0308
/// use hootkey_core::{Rect, space};
///
/// let gap = Rect::new(0, 0, 300, 300);
/// let dirty = Rect::<space::Image>::at(10, 10, 20, 20);
/// assert!(gap.intersection(&dirty).is_some());
/// ```
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Rect<S = Physical> {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    space: PhantomData<S>,
}

impl Rect {
    /// In the monitor's physical pixels. [`Rect::at`] makes one in another
    /// space.
    pub const fn new(x: i32, y: i32, w: u32, h: u32) -> Self {
        Self::at(x, y, w, h)
    }
}

impl<S: Space> Rect<S> {
    /// In the space that is asked for where it's used.
    pub const fn at(x: i32, y: i32, w: u32, h: u32) -> Self {
        Self {
            x,
            y,
            w,
            h,
            space: PhantomData,
        }
    }

    // Edges in i64 so that x + w cannot overflow.
    fn right(&self) -> i64 {
        i64::from(self.x) + i64::from(self.w)
    }

    fn bottom(&self) -> i64 {
        i64::from(self.y) + i64::from(self.h)
    }

    pub fn area(&self) -> u64 {
        u64::from(self.w) * u64::from(self.h)
    }

    pub fn contains(&self, p: Point<S>) -> bool {
        let (x, y) = (i64::from(p.x), i64::from(p.y));
        x >= i64::from(self.x) && x < self.right() && y >= i64::from(self.y) && y < self.bottom()
    }

    pub fn center(&self) -> Point<S> {
        Point::at(
            clamp_i32(i64::from(self.x) + i64::from(self.w / 2)),
            clamp_i32(i64::from(self.y) + i64::from(self.h / 2)),
        )
    }

    /// The overlapping part of two rects, or `None` if they don't overlap.
    pub fn intersection(&self, other: &Self) -> Option<Self> {
        let left = i64::from(self.x).max(i64::from(other.x));
        let top = i64::from(self.y).max(i64::from(other.y));
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        if right <= left || bottom <= top {
            return None;
        }
        Some(Self::at(
            clamp_i32(left),
            clamp_i32(top),
            clamp_u32(right - left),
            clamp_u32(bottom - top),
        ))
    }

    /// Intersection over union, 0.0 to 1.0.
    pub fn iou(&self, other: &Self) -> f32 {
        let inter = self.intersection(other).map_or(0, |r| r.area());
        let union = self.area() + other.area() - inter;
        if union == 0 {
            return 0.0;
        }
        (inter as f64 / union as f64) as f32
    }
}

impl<P: Pixels> Rect<P> {
    /// Every logical pixel it touches.
    pub fn to_logical(self, scale: Scale<P>) -> Rect<Logical> {
        let s = scale.get();
        self.outward(|v| v / s)
    }
}

impl Rect<Logical> {
    /// Every pixel it covers, in whole or in part: at 150%, a logical pixel
    /// can end in the middle of one. The only way from logical pixels to
    /// those of a monitor or an image, so that what the bench scores is what
    /// Hootkey shows.
    pub fn to_pixels<P: Pixels>(self, scale: Scale<P>) -> Rect<P> {
        let s = scale.get();
        self.outward(|v| v * s)
    }
}

impl Rect<Tile> {
    /// The same rect on the monitor that `tile` is of.
    pub fn on_monitor(self, tile: &Rect<Logical>) -> Rect<Logical> {
        Rect::at(tile.x + self.x, tile.y + self.y, self.w, self.h)
    }
}

impl<S: Space> Rect<S> {
    /// Each edge by `to`, then out to whole pixels.
    fn outward<T: Space>(self, to: impl Fn(f64) -> f64) -> Rect<T> {
        let x0 = to(f64::from(self.x)).floor();
        let y0 = to(f64::from(self.y)).floor();
        let x1 = to(f64::from(self.x) + f64::from(self.w)).ceil();
        let y1 = to(f64::from(self.y) + f64::from(self.h)).ceil();
        Rect::at(x0 as i32, y0 as i32, (x1 - x0) as u32, (y1 - y0) as u32)
    }
}

/// Without its space, which the compiler has checked.
impl<S> fmt::Debug for Rect<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Rect")
            .field("x", &self.x)
            .field("y", &self.y)
            .field("w", &self.w)
            .field("h", &self.h)
            .finish()
    }
}

/// How many of `P`'s pixels a logical pixel has, each way: at least 1. A
/// monitor and capture's images of it can differ, as on the Mac (D-050), so
/// each has its own, and converts only to its own pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scale<P> {
    per_logical: f64,
    space: PhantomData<P>,
}

impl<P: Pixels> Scale<P> {
    /// 1 if `per_logical` is less, or no number: a logical pixel would be
    /// read from fewer pixels than it has.
    pub fn new(per_logical: f32) -> Self {
        let ok = per_logical.is_finite() && per_logical >= 1.0;
        Self {
            per_logical: if ok { f64::from(per_logical) } else { 1.0 },
            space: PhantomData,
        }
    }

    pub fn get(self) -> f64 {
        self.per_logical
    }
}

fn clamp_i32(v: i64) -> i32 {
    i32::try_from(v).unwrap_or(if v < 0 { i32::MIN } else { i32::MAX })
}

fn clamp_u32(v: i64) -> u32 {
    u32::try_from(v).unwrap_or(if v < 0 { 0 } else { u32::MAX })
}

/// A point in the OS's global desktop space: physical pixels on Windows and
/// X11, points on macOS.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GlobalPoint {
    pub x: f64,
    pub y: f64,
}

impl GlobalPoint {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Monitor {
    pub id: MonitorId,
    pub name: String,
    pub size_px: (u32, u32),
    /// 1.0 = 96 dpi on Windows; 2.0 on a Retina display.
    pub scale: f32,
    /// Where pixel (0, 0) sits in global space.
    pub origin: GlobalPoint,
    /// Physical pixels per global unit: 1.0 on Windows and X11, `scale` on macOS.
    pub px_per_global: f64,
    pub primary: bool,
}

impl Monitor {
    pub fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.size_px.0, self.size_px.1)
    }

    pub fn to_global(&self, p: Point) -> GlobalPoint {
        let k = positive_or_one(self.px_per_global);
        GlobalPoint::new(
            self.origin.x + f64::from(p.x) / k,
            self.origin.y + f64::from(p.y) / k,
        )
    }

    /// The monitor-local pixel under `g`, or `None` if `g` is on another monitor.
    pub fn to_local(&self, g: GlobalPoint) -> Option<Point> {
        let k = positive_or_one(self.px_per_global);
        let x = ((g.x - self.origin.x) * k).floor();
        let y = ((g.y - self.origin.y) * k).floor();
        if !(x.is_finite() && y.is_finite()) {
            return None;
        }
        let p = Point::new(x as i32, y as i32);
        self.bounds().contains(p).then_some(p)
    }

    /// Size in logical pixels: what the vision model sees.
    pub fn logical_size(&self) -> (u32, u32) {
        let s = positive_or_one(f64::from(self.scale));
        let w = (f64::from(self.size_px.0) / s).round();
        let h = (f64::from(self.size_px.1) / s).round();
        (w as u32, h as u32)
    }
}

fn positive_or_one(v: f64) -> f64 {
    if v.is_finite() && v > 0.0 { v } else { 1.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor(origin: (f64, f64), size: (u32, u32), scale: f32, px_per_global: f64) -> Monitor {
        Monitor {
            id: MonitorId(1),
            name: "test".into(),
            size_px: size,
            scale,
            origin: GlobalPoint::new(origin.0, origin.1),
            px_per_global,
            primary: false,
        }
    }

    #[test]
    fn rect_contains_is_half_open() {
        let r = Rect::new(10, 10, 5, 5);
        assert!(r.contains(Point::new(10, 10)));
        assert!(r.contains(Point::new(14, 14)));
        assert!(!r.contains(Point::new(15, 10)));
    }

    #[test]
    fn rect_intersection_of_disjoint_rects_is_none() {
        let a = Rect::new(0, 0, 10, 10);
        let b = Rect::new(10, 0, 10, 10);
        assert_eq!(a.intersection(&b), None);
    }

    #[test]
    fn rect_intersection_of_overlapping_rects() {
        let a = Rect::new(0, 0, 10, 10);
        let b = Rect::new(5, -5, 10, 10);
        assert_eq!(a.intersection(&b), Some(Rect::new(5, 0, 5, 5)));
    }

    #[test]
    fn rect_iou_of_half_overlap_is_one_third() {
        let a = Rect::new(0, 0, 10, 10);
        let b = Rect::new(5, 0, 10, 10);
        assert!((a.iou(&b) - 1.0 / 3.0).abs() < 1e-6);
    }

    #[test]
    fn rect_edges_do_not_overflow() {
        let r = Rect::new(i32::MAX - 1, 0, u32::MAX, 1);
        assert!(r.contains(Point::new(i32::MAX, 0)));
    }

    #[test]
    fn logical_rects_cover_every_pixel_under_them() {
        let to = |r: Rect<Logical>, s| r.to_pixels(Scale::new(s));
        assert_eq!(to(Rect::at(7, 3, 5, 2), 1.0), Rect::new(7, 3, 5, 2));
        assert_eq!(to(Rect::at(10, 20, 30, 40), 1.5), Rect::new(15, 30, 45, 60));
        // From 1.5 to 3: half of pixel 1, and pixel 2.
        assert_eq!(to(Rect::at(1, 1, 1, 1), 1.5), Rect::new(1, 1, 2, 2));
        // From 1.25 to 3.75.
        assert_eq!(to(Rect::at(1, 1, 2, 2), 1.25), Rect::new(1, 1, 3, 3));
    }

    #[test]
    fn pixels_touch_the_logical_pixels_they_lie_in() {
        let to = |r: Rect, s| r.to_logical(Scale::new(s));
        assert_eq!(to(Rect::new(7, 3, 5, 2), 1.0), Rect::at(7, 3, 5, 2));
        // Pixel 1 lies from 0.67 to 1.33.
        assert_eq!(to(Rect::new(1, 1, 1, 1), 1.5), Rect::at(0, 0, 2, 2));
        assert_eq!(to(Rect::new(15, 30, 45, 60), 1.5), Rect::at(10, 20, 30, 40));
    }

    #[test]
    fn a_logical_point_goes_to_the_nearest_pixel() {
        let p = Point::<Logical>::at(5, 6);
        assert_eq!(p.to_pixels(Scale::new(1.5)), Point::new(8, 9));
        assert_eq!(p.to_pixels(Scale::new(1.25)), Point::new(6, 8));
    }

    #[test]
    fn what_is_in_a_tile_is_on_the_monitor_at_the_tiles_place() {
        let tile = Rect::at(224, 448, 256, 256);
        let (r, p) = (Rect::<Tile>::at(6, 10, 20, 12), Point::<Tile>::at(16, 16));
        assert_eq!(r.on_monitor(&tile), Rect::at(230, 458, 20, 12));
        assert_eq!(p.on_monitor(&tile), Point::at(240, 464));
    }

    #[test]
    fn a_scale_is_at_least_one() {
        let scale = |s| Scale::<Physical>::new(s).get();
        assert_eq!(scale(1.25), 1.25);
        for s in [0.0, 0.5, -2.0, f32::NAN, f32::INFINITY] {
            assert_eq!(scale(s), 1.0, "{s}");
        }
    }

    #[test]
    fn a_rect_prints_without_its_space() {
        let r = Rect::<Logical>::at(1, 2, 3, 4);
        assert_eq!(format!("{r:?}"), "Rect { x: 1, y: 2, w: 3, h: 4 }");
        assert_eq!(format!("{:?}", r.center()), "Point { x: 2, y: 4 }");
    }

    #[test]
    fn windows_monitor_left_of_primary_maps_to_negative_global_x() {
        // DISPLAY6 on the primary dev machine: 2560 px wide, left of primary.
        let m = monitor((-2560.0, 0.0), (2560, 1440), 1.0, 1.0);
        assert_eq!(
            m.to_global(Point::new(100, 50)),
            GlobalPoint::new(-2460.0, 50.0)
        );
    }

    #[test]
    fn macos_retina_monitor_maps_pixels_to_points() {
        let m = monitor((1440.0, 0.0), (2880, 1800), 2.0, 2.0);
        assert_eq!(
            m.to_global(Point::new(200, 100)),
            GlobalPoint::new(1540.0, 50.0)
        );
    }

    #[test]
    fn to_local_round_trips_to_global() {
        let m = monitor((2560.0, 0.0), (2560, 1600), 1.5, 1.0);
        let p = Point::new(1234, 567);
        assert_eq!(m.to_local(m.to_global(p)), Some(p));
    }

    #[test]
    fn to_local_outside_monitor_is_none() {
        let m = monitor((0.0, 0.0), (2560, 1440), 1.0, 1.0);
        assert_eq!(m.to_local(GlobalPoint::new(2560.0, 0.0)), None);
    }

    #[test]
    fn logical_size_divides_by_scale() {
        // The laptop panel: 2560x1600 at 150%.
        let m = monitor((0.0, 0.0), (2560, 1600), 1.5, 1.0);
        assert_eq!(m.logical_size(), (1707, 1067));
    }

    #[test]
    fn zero_scale_is_treated_as_one() {
        let m = monitor((0.0, 0.0), (800, 600), 0.0, 0.0);
        assert_eq!(m.logical_size(), (800, 600));
    }
}

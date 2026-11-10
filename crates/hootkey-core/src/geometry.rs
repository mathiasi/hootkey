// SPDX-License-Identifier: GPL-3.0-or-later

/// Identifies a monitor for the life of one display configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MonitorId(pub u32);

/// A point in a monitor's own physical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

impl Point {
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

/// A rectangle in a monitor's own physical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: u32, h: u32) -> Self {
        Self { x, y, w, h }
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

    pub fn contains(&self, p: Point) -> bool {
        let (x, y) = (i64::from(p.x), i64::from(p.y));
        x >= i64::from(self.x) && x < self.right() && y >= i64::from(self.y) && y < self.bottom()
    }

    pub fn center(&self) -> Point {
        Point::new(
            clamp_i32(i64::from(self.x) + i64::from(self.w / 2)),
            clamp_i32(i64::from(self.y) + i64::from(self.h / 2)),
        )
    }

    /// The overlapping part of two rects, or `None` if they don't overlap.
    pub fn intersection(&self, other: &Rect) -> Option<Rect> {
        let left = i64::from(self.x).max(i64::from(other.x));
        let top = i64::from(self.y).max(i64::from(other.y));
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        if right <= left || bottom <= top {
            return None;
        }
        Some(Rect::new(
            clamp_i32(left),
            clamp_i32(top),
            clamp_u32(right - left),
            clamp_u32(bottom - top),
        ))
    }

    /// Intersection over union, 0.0 to 1.0.
    pub fn iou(&self, other: &Rect) -> f32 {
        let inter = self.intersection(other).map_or(0, |r| r.area());
        let union = self.area() + other.area() - inter;
        if union == 0 {
            return 0.0;
        }
        (inter as f64 / union as f64) as f32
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

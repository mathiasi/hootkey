// SPDX-License-Identifier: GPL-3.0-or-later
//! Whether each click reached an app (M3 step 6). The click watch reports
//! the button events Hootkey sent as they pass the session; a click's
//! invoke line waits [`WAIT`] for them, then says how many downs and ups
//! passed, how far from the click point, and which app the window server
//! sent them to. With the element's place and role beside it, a click that
//! "didn't happen" shows whether it went astray before the app or the app
//! didn't act on it.

#![forbid(unsafe_code)]

use std::time::Duration;

use hootkey_core::{Element, GlobalPoint, Monitor, Point, Role, Timestamp};
use hootkey_input::mac::ClickSeen;

use crate::invokes::{ChoiceRecord, ClickSeenRecord, InvokeRecord, Target};

/// How long a click's invoke line waits for its events.
pub const WAIT: Duration = Duration::from_millis(300);

pub fn role_name(r: Role) -> &'static str {
    match r {
        Role::Button => "button",
        Role::Link => "link",
        Role::MenuItem => "menu_item",
        Role::Tab => "tab",
        Role::CheckBox => "check_box",
        Role::RadioButton => "radio_button",
        Role::ComboBox => "combo_box",
        Role::Edit => "edit",
        Role::ListItem => "list_item",
        Role::TreeItem => "tree_item",
        Role::Other => "other",
    }
}

/// Adds the element a label went to: its role, its visible part in global
/// points, and where the action went.
pub fn describe(target: &mut Target, e: &Element, monitors: &[Monitor], at: GlobalPoint) {
    target.target_role = Some(role_name(e.role).into());
    target.click_at = Some([at.x, at.y]);
    if let Some(m) = monitors.iter().find(|m| m.id == e.monitor) {
        let b = e.bounds;
        let w = i32::try_from(b.w).unwrap_or(i32::MAX);
        let h = i32::try_from(b.h).unwrap_or(i32::MAX);
        let tl = m.to_global(Point::new(b.x, b.y));
        let br = m.to_global(Point::new(b.x.saturating_add(w), b.y.saturating_add(h)));
        target.target_rect = Some([tl.x, tl.y, br.x - tl.x, br.y - tl.y]);
    }
}

fn ms_between(a: Timestamp, b: Timestamp) -> f64 {
    b.duration_since(a).as_secs_f64() * 1000.0
}

/// What passed between `from` and `until`, for a click at `at`.
pub fn summarize(
    seen: &[ClickSeen],
    from: Timestamp,
    until: Timestamp,
    at: GlobalPoint,
    exe_of: impl Fn(i32) -> String,
) -> ClickSeenRecord {
    let ours: Vec<&ClickSeen> = seen
        .iter()
        .filter(|c| c.at >= from && c.at <= until)
        .collect();
    let downs: Vec<&ClickSeen> = ours.iter().copied().filter(|c| c.down).collect();
    let first = downs.first().copied();
    let up = first.and_then(|d| ours.iter().find(|c| !c.down && c.at >= d.at));
    let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    ClickSeenRecord {
        downs: count(downs.len()),
        ups: count(ours.len() - downs.len()),
        after_ms: first.map(|d| ms_between(from, d.at)),
        held_ms: first.zip(up).map(|(d, u)| ms_between(d.at, u.at)),
        off: first.map(|d| (d.point.x - at.x).hypot(d.point.y - at.y)),
        to: first.filter(|d| d.to_pid > 0).map(|d| exe_of(d.to_pid)),
        counts: downs.iter().map(|d| d.count).collect(),
    }
}

struct Check {
    record: InvokeRecord,
    /// What chose its display, written beside it.
    choice: ChoiceRecord,
    from: Timestamp,
    until: Timestamp,
    at: GlobalPoint,
}

/// Click invoke lines waiting for their events, and the events so far.
#[derive(Default)]
pub struct Checks {
    waiting: Vec<Check>,
    seen: Vec<ClickSeen>,
}

impl Checks {
    /// A click sent after `from`, at `at`.
    pub fn add(
        &mut self,
        record: InvokeRecord,
        choice: ChoiceRecord,
        from: Timestamp,
        at: GlobalPoint,
    ) {
        self.waiting.push(Check {
            record,
            choice,
            from,
            until: from.saturating_add(WAIT),
            at,
        });
    }

    /// The records whose wait is over, or all of them, with what reached
    /// the apps, each with what chose its display.
    pub fn settle(
        &mut self,
        new: impl IntoIterator<Item = ClickSeen>,
        now: Timestamp,
        all: bool,
        exe_of: impl Fn(i32) -> String,
    ) -> Vec<(InvokeRecord, ChoiceRecord)> {
        self.seen.extend(new);
        let (due, waiting): (Vec<Check>, Vec<Check>) = std::mem::take(&mut self.waiting)
            .into_iter()
            .partition(|c| all || c.until <= now);
        self.waiting = waiting;
        let done = due
            .into_iter()
            .map(|c| {
                let mut r = c.record;
                r.target.click_seen = Some(summarize(&self.seen, c.from, c.until, c.at, &exe_of));
                (r, c.choice)
            })
            .collect();
        // Only what a waiting click could still want.
        let oldest = self.waiting.iter().map(|c| c.from).min();
        self.seen.retain(|s| oldest.is_some_and(|o| s.at >= o));
        done
    }
}

#[cfg(test)]
mod tests {
    use hootkey_core::{MonitorId, Rect, Source};
    use hootkey_input::MouseButton;

    use super::*;

    fn at_ms(base: Timestamp, ms: u64) -> Timestamp {
        base.saturating_add(Duration::from_millis(ms))
    }

    fn event(at: Timestamp, down: bool, x: f64, count: i64) -> ClickSeen {
        ClickSeen {
            at,
            down,
            button: MouseButton::Left,
            point: GlobalPoint::new(x, 100.0),
            count,
            to_pid: 42,
        }
    }

    fn exe(pid: i32) -> String {
        format!("app {pid}")
    }

    #[test]
    fn a_click_that_arrived_has_its_down_and_up() {
        let t = Timestamp::now();
        let seen = [
            event(at_ms(t, 1), true, 103.0, 1),
            event(at_ms(t, 2), false, 103.0, 1),
        ];
        let s = summarize(&seen, t, at_ms(t, 300), GlobalPoint::new(100.0, 104.0), exe);
        assert_eq!((s.downs, s.ups), (1, 1));
        assert_eq!(s.off, Some(5.0));
        assert_eq!(s.to.as_deref(), Some("app 42"));
        assert_eq!(s.counts, [1]);
        assert!(s.after_ms.is_some_and(|ms| (ms - 1.0).abs() < 0.01));
        assert!(s.held_ms.is_some_and(|ms| (ms - 1.0).abs() < 0.01));
    }

    #[test]
    fn a_click_that_never_passed_has_nothing() {
        let t = Timestamp::now();
        let before = event(t, true, 100.0, 1);
        let s = summarize(
            &[before],
            at_ms(t, 10),
            at_ms(t, 310),
            GlobalPoint::new(0.0, 0.0),
            exe,
        );
        assert_eq!(s, ClickSeenRecord::default());
    }

    #[test]
    fn a_double_click_counts_one_then_two() {
        let t = Timestamp::now();
        let seen = [
            event(at_ms(t, 1), true, 100.0, 1),
            event(at_ms(t, 1), false, 100.0, 1),
            event(at_ms(t, 2), true, 100.0, 2),
            event(at_ms(t, 2), false, 100.0, 2),
        ];
        let s = summarize(&seen, t, at_ms(t, 300), GlobalPoint::new(100.0, 100.0), exe);
        assert_eq!((s.downs, s.ups), (2, 2));
        assert_eq!(s.counts, [1, 2]);
    }

    #[test]
    fn a_check_waits_its_time_and_keeps_only_what_it_may_want() {
        let t = Timestamp::now();
        let mut checks = Checks::default();
        let choice = ChoiceRecord {
            cursor_monitor: Some(2),
            ..ChoiceRecord::default()
        };
        let at = GlobalPoint::new(100.0, 100.0);
        checks.add(InvokeRecord::default(), choice.clone(), t, at);
        let first = [event(at_ms(t, 1), true, 100.0, 1)];
        assert!(checks.settle(first, at_ms(t, 100), false, exe).is_empty());
        let up = [event(at_ms(t, 2), false, 100.0, 1)];
        let done = checks.settle(up, at_ms(t, 300), false, exe);
        let seen = done.first().and_then(|(r, _)| r.target.click_seen.clone());
        assert_eq!(seen.map(|s| (s.downs, s.ups)), Some((1, 1)));
        assert_eq!(done.first().map(|(_, c)| c), Some(&choice), "kept with it");
        assert!(checks.seen.is_empty() && checks.waiting.is_empty());
    }

    #[test]
    fn the_element_is_described_in_global_points() {
        let m = Monitor {
            id: MonitorId(2),
            name: String::new(),
            size_px: (6016, 3384),
            scale: 2.0,
            origin: GlobalPoint::new(0.0, 0.0),
            px_per_global: 2.0,
            primary: true,
        };
        let e = Element {
            monitor: MonitorId(2),
            bounds: Rect::new(200, 100, 60, 40),
            click_point: Point::new(230, 120),
            source: Source::Accessibility,
            confidence: 1.0,
            role: Role::Button,
        };
        let mut target = Target::default();
        describe(&mut target, &e, &[m], GlobalPoint::new(115.0, 60.0));
        assert_eq!(target.target_role.as_deref(), Some("button"));
        assert_eq!(target.target_rect, Some([100.0, 50.0, 30.0, 20.0]));
        assert_eq!(target.click_at, Some([115.0, 60.0]));
    }
}

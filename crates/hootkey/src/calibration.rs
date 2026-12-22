// SPDX-License-Identifier: GPL-3.0-or-later
//! Calibrating the camera, as both apps do it (M4's step 6 on Windows, step
//! 11 on the Mac): what they say and decide. Each starts it from its menu,
//! times its ticks and notes and plays the sounds in its own way; the rest
//! is here.
//!
//! The gaze thread reads the camera for calibration whether gaze is on or
//! not, and [`Flow`] says which dot is up. The dots are drawn on the hint
//! overlays, so no window is made and none takes focus, and the keyboard is
//! grabbed as for hints: Esc or the hotkey cancels, and other keys go
//! nowhere ([`take_input`]). Its end ends that grab, but not one made by a
//! hotkey that still waits for the main thread ([`grab`]).
//!
//! At the end the report is drawn on the primary monitor and logged, and a
//! calibration that fits is saved to `gaze.json` beside the config
//! ([`save`]). Any key or a click closes the report; it goes by itself
//! after [`NOTE_FOR_MS`].
//!
//! Its samples are for the dots drawn: each dot's time starts when its
//! overlay says it was drawn, a dot that can't be drawn ends it, and the
//! displays are read again before it is saved.

#![forbid(unsafe_code)]
#![cfg_attr(
    not(any(windows, target_os = "macos")),
    allow(dead_code, reason = "only the apps on Windows and the Mac calibrate")
)]

use std::path::Path;
use std::sync::mpsc::Receiver;

use hootkey_core::{Monitor, MonitorId, PhysicalKey, Timestamp};
use hootkey_gaze::{Calibration, CalibrationEvent, Finished, Flow, MONITOR, Sound, View};
use hootkey_input::grab::NO_HOTKEY;
use hootkey_input::{HookEvent, KeyboardGrab};
use hootkey_overlay::OverlayRenderer;

/// How often the flow is looked at while the dots are up.
pub const TICK_MS: u32 = 50;
/// How long a note or the report stays up, unless a key closes it.
pub const NOTE_FOR_MS: u32 = 30_000;
/// How long a note has to be drawn, as a dot has: the keyboard waits on it.
pub const NOTE_DRAWN_MS: u32 = 3_000;

/// The last line of every note.
pub const CLOSE: &str = "Any key closes this.";

/// Calibrating, or its note on screen. `S` is what the app noted at the
/// start, to tell what changed since.
pub enum Calibrate<S> {
    /// Boxed: the flow holds every dot's samples.
    Dots(Box<Dots<S>>),
    /// A note or the report, until a key, a click or [`NOTE_FOR_MS`].
    Note,
}

/// The dots, while they are up.
pub struct Dots<S> {
    flow: Flow,
    events: Receiver<CalibrationEvent>,
    /// The dot last sent to the overlay, so only a change is sent.
    sent: Option<View>,
    /// What the app noted at the start. The Mac's is kept only for what it
    /// holds while the dots are up.
    #[cfg_attr(
        not(windows),
        allow(dead_code, reason = "only Windows reads what it noted")
    )]
    pub start: S,
}

/// What one tick of the dots asks of the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tick {
    /// A sound to play now.
    pub sound: Option<Sound>,
    /// The dots are over; None while they go on.
    pub end: Option<End>,
}

/// How the dots ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum End {
    /// Every dot is done: [`Dots::finish`] makes the calibration.
    Done,
    /// It can't go on, and why, in words that follow "Calibration
    /// stopped: ".
    Failed(String),
}

impl<S> Dots<S> {
    /// The dots of `flow`, whose frames come on `events`.
    pub fn new(flow: Flow, events: Receiver<CalibrationEvent>, start: S) -> Self {
        Self {
            flow,
            events,
            sent: None,
            start,
        }
    }

    /// The monitors' IDs, left to right, as the report numbers them.
    pub fn monitor_ids(&self) -> Vec<u32> {
        self.flow.monitors().iter().map(|m| m.id.0).collect()
    }

    /// Every [`TICK_MS`] while the dots are up: whether the dot is drawn
    /// yet, the frames since, the dot to show, its sound, and the end.
    /// `now` is read before the overlay is asked: a dot drawn by then is
    /// seen, so a dot drawn in time isn't timed out.
    pub fn tick(&mut self, overlay: &mut impl OverlayRenderer, now: Timestamp) -> Tick {
        // Whether the dot is up yet, before the frames read since: those
        // read after it was drawn then count for it.
        if let Some(View::Dot { monitor, at, .. }) = &self.sent
            && let Some(drawn) = overlay.target_drawn(*monitor, *at)
        {
            self.flow.drawn(drawn);
        }
        for e in self.events.try_iter() {
            self.flow.event(e);
        }
        let tick = self.flow.tick(now);
        let sound = tick.sound;
        let end = match tick.view {
            View::Dot {
                monitor,
                at,
                ref caption,
            } => {
                if self.sent.as_ref() == Some(&tick.view) {
                    return Tick { sound, end: None };
                }
                let moved = !matches!(
                    self.sent,
                    Some(View::Dot { monitor: m, .. }) if m == monitor
                );
                if moved {
                    overlay.hide_all();
                }
                match overlay.show_target(monitor, at, caption) {
                    Ok(()) => {
                        self.sent = Some(tick.view);
                        None
                    }
                    // The samples would be for a dot that isn't there.
                    Err(e) => Some(End::Failed(format!("the dot couldn't be drawn: {e}"))),
                }
            }
            View::Done => Some(End::Done),
            View::Failed(why) => Some(End::Failed(why)),
        };
        Tick { sound, end }
    }

    /// The calibration, once the app has ended the dots. Ended, the gaze
    /// thread sends nothing more: events go out under its control's lock.
    /// So a loss sent since the last tick is here now, and the flow then
    /// refuses to finish.
    pub fn finish(mut self, made_unix_ms: u64) -> Result<Finished, String> {
        for e in self.events.try_iter() {
            self.flow.event(e);
        }
        self.flow.finish(made_unix_ms)
    }
}

/// The monitor a note goes on: the primary, or the first.
pub fn note_monitor(monitors: &[Monitor]) -> Option<MonitorId> {
    monitors
        .iter()
        .find(|m| m.primary)
        .or(monitors.first())
        .map(|m| m.id)
}

/// Shows `text` on `monitor`, the one [`note_monitor`] picked, in place of
/// everything on the overlays. Not over a full-screen app in front, which
/// it would cover. Err says why it isn't shown; the overlays are empty
/// then.
pub fn show_note(
    overlay: &mut impl OverlayRenderer,
    monitor: Option<MonitorId>,
    text: &str,
    fullscreen: bool,
) -> Result<(), String> {
    overlay.hide_all();
    if fullscreen {
        return Err("not shown, as a full-screen app is in front".to_owned());
    }
    let monitor = monitor.ok_or_else(|| format!("there is no {MONITOR}"))?;
    overlay.show_note(monitor, text).map_err(|e| e.to_string())
}

/// The report's note: whether it was saved, what [`Finished::lines`] says,
/// and how to close it.
pub fn report_note(finished: &Finished, saved: &Result<(), String>) -> String {
    let head = match (&finished.report, saved) {
        (Err(_), _) => "Not calibrated: try again from the menu.".to_owned(),
        (Ok(_), Ok(())) => "Calibrated and saved.".to_owned(),
        (Ok(_), Err(why)) => format!("Calibrated, but not saved: {why}."),
    };
    std::iter::once(head)
        .chain(finished.lines())
        .chain(std::iter::once(CLOSE.to_owned()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// A note that calibration couldn't start or go on.
pub fn stopped_note(why: &str) -> String {
    format!("Calibration stopped: {why}.\n{CLOSE}")
}

/// Saves the calibration to `path` if it fits and `unchanged` says that the
/// displays are still the ones it was made on, read afresh. Says whether it
/// was saved, or why not.
pub fn save(
    finished: &Finished,
    path: &Path,
    unchanged: impl FnOnce(&Calibration) -> bool,
) -> Result<(), String> {
    match &finished.report {
        Ok(_) if !unchanged(&finished.calibration) => {
            Err("the displays changed during it".to_owned())
        }
        Ok(_) => finished
            .calibration
            .save(path)
            .map(|()| tracing::info!("gaze: calibration saved to {}", path.display()))
            .map_err(|e| e.to_string()),
        Err(e) => Err(e.to_string()),
    }
}

/// The report in the log: counts and numbers only. `ids` are the
/// monitors' IDs, left to right.
pub fn log_report(finished: &Finished, ids: &[u32], saved: &Result<(), String>) {
    let id = |i: usize| ids.get(i).copied().unwrap_or(0);
    match &finished.report {
        Ok(r) => {
            for p in &r.points {
                tracing::info!(
                    monitor = id(p.monitor),
                    at = ?p.at,
                    frames = p.frames,
                    found = p.found,
                    right = p.right,
                    weak = p.weak(),
                    "gaze: a calibration dot"
                );
            }
            let closest = r.closest.map(|s| {
                let d = (s.distance * 100.0).round() / 100.0;
                (id(s.a), id(s.b), d, format!("{:?}", s.verdict()))
            });
            tracing::info!(
                ?closest,
                saved = saved.is_ok(),
                "gaze: calibrated: the closest two monitors, their separation and its verdict"
            );
        }
        Err(e) => tracing::warn!("gaze: not calibrated: {e}"),
    }
    for line in finished.lines() {
        tracing::info!("gaze: {line}");
    }
}

/// What a key or a click does while calibrating or its note is up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    /// Not calibration's: hints see it.
    NotOurs,
    /// Calibration's, and nothing comes of it: other keys go nowhere, and
    /// the mouse goes on to apps as ever.
    Swallowed,
    /// Ends the dots, for this reason.
    Cancel(&'static str),
    /// Closes the note.
    CloseNote,
}

/// Grabs the keyboard for the dots or a note, or ends that grab (D-xwap3).
/// Either way, a hotkey that still waits for the main thread keeps the grab
/// it made until it is handled: it may be for hints.
pub fn grab(keyboard: &impl KeyboardGrab, on: bool) {
    if on {
        keyboard.set_grabbed(true);
    } else {
        keyboard.end_grab(NO_HOTKEY);
    }
}

/// What the app does for `e`, an event of the hook's, while `calibrate` is
/// going, if it is. A hotkey that ends calibration shows no hints, so its
/// grab ends here. A later one's stays.
pub fn take_input<S>(
    calibrate: Option<&Calibrate<S>>,
    e: &HookEvent,
    keyboard: &impl KeyboardGrab,
) -> Input {
    let input = input(calibrate, e);
    if matches!(input, Input::Cancel(_) | Input::CloseNote)
        && let HookEvent::Hotkey { at } = e
    {
        keyboard.end_grab(*at);
    }
    input
}

/// What `e` does while `calibrate` is going, if it is.
fn input<S>(calibrate: Option<&Calibrate<S>>, e: &HookEvent) -> Input {
    match (calibrate, e) {
        (None, _) => Input::NotOurs,
        (Some(Calibrate::Dots(_)), HookEvent::Key(k)) if k.down && k.key == PhysicalKey::Escape => {
            Input::Cancel("Esc")
        }
        (Some(Calibrate::Dots(_)), HookEvent::Hotkey { .. }) => Input::Cancel("the hotkey"),
        (Some(Calibrate::Dots(_)), _) => Input::Swallowed,
        // The release of the key that ended the dots.
        (Some(Calibrate::Note), HookEvent::Key(k)) if !k.down => Input::Swallowed,
        (Some(Calibrate::Note), _) => Input::CloseNote,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;

    use hootkey_core::{GlobalPoint, Modifiers, Point};
    use hootkey_gaze::{Angles, FacePoints, FlowTiming, Pose};
    use hootkey_input::mock::MockKeyboard;
    use hootkey_input::{Hotkey, KeyEvent};
    use hootkey_overlay::mock::{MockOverlay, OverlayCall};

    use super::*;

    fn monitor(id: u32, x: f64) -> (Monitor, String) {
        let m = Monitor {
            id: MonitorId(id),
            name: format!(r"\\.\DISPLAY{id}"),
            size_px: (2560, 1440),
            scale: 1.0,
            origin: GlobalPoint::new(x, 0.0),
            px_per_global: 1.0,
            primary: x == 0.0,
        };
        (m, format!("dev-{id}"))
    }

    const MS: u64 = 1_000_000;

    fn opened() -> CalibrationEvent {
        CalibrationEvent::Opened {
            camera: "cam".into(),
            name: "C920".into(),
            face_points: FacePoints::Facemap,
        }
    }

    fn pose(yaw: f64) -> Pose {
        Pose::new(
            Angles {
                yaw,
                pitch: 0.0,
                roll: 0.0,
            },
            [0.0, 0.0, 650.0],
        )
    }

    /// A flow run through with the head at each monitor's yaw, or with no
    /// face at the second monitor if `blind`.
    fn finished(blind: bool) -> Finished {
        let mut f = Flow::new(
            &[monitor(6, 0.0), monitor(5, 2560.0)],
            Timestamp(0),
            FlowTiming::DEFAULT,
        )
        .unwrap();
        f.event(opened());
        for k in 0..90u64 {
            let at = Timestamp(k * 200 * MS);
            let second = k >= 45;
            let yaw = if second { -30.0 } else { 0.0 };
            let pose = (!(blind && second)).then(|| pose(yaw + (k % 3) as f64));
            f.event(CalibrationEvent::Frame { at, pose });
            f.tick(at);
            f.drawn(at);
        }
        f.finish(1).unwrap()
    }

    #[test]
    fn the_report_note_says_whether_it_was_saved() {
        let done = finished(false);
        let note = report_note(&done, &Ok(()));
        let lines: Vec<&str> = note.lines().collect();
        assert_eq!(lines[0], "Calibrated and saved.");
        assert!(lines[1].starts_with("Separation "), "{note}");
        assert_eq!(lines.last(), Some(&CLOSE));
        let note = report_note(&done, &Err("access denied".into()));
        assert!(note.starts_with("Calibrated, but not saved: access denied.\n"));
    }

    #[test]
    fn a_calibration_without_a_face_isnt_saved() {
        let done = finished(true);
        let note = report_note(&done, &Err("monitor 1 has no samples".into()));
        assert_eq!(
            note,
            format!(
                "Not calibrated: try again from the menu.\n\
                 No face was found at the right {MONITOR}'s dots.\n\
                 Any key closes this."
            )
        );
        let path = std::env::temp_dir().join(format!(
            "hootkey-calibration-{}-blind.json",
            std::process::id()
        ));
        assert!(save(&done, &path, |_| true).is_err());
        assert!(!path.exists());
    }

    #[test]
    fn a_calibration_is_saved_only_if_the_displays_stayed() {
        let done = finished(false);
        let dir = std::env::temp_dir().join(format!("hootkey-calibration-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("gaze.json");
        assert_eq!(
            save(&done, &path, |_| false),
            Err("the displays changed during it".to_owned())
        );
        assert!(!path.exists());
        assert_eq!(save(&done, &path, |_| true), Ok(()));
        assert!(path.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_stopped_note_says_why_and_how_to_close_it() {
        assert_eq!(
            stopped_note("the camera gave no frame in 10 s"),
            "Calibration stopped: the camera gave no frame in 10 s.\nAny key closes this."
        );
    }

    #[test]
    fn a_note_goes_on_the_primary_monitor_and_not_over_a_full_screen_app() {
        let monitors: Vec<Monitor> = [monitor(5, 2560.0), monitor(6, 0.0)]
            .into_iter()
            .map(|(m, _)| m)
            .collect();
        assert_eq!(note_monitor(&monitors), Some(MonitorId(6)));
        assert_eq!(note_monitor(&monitors[..1]), Some(MonitorId(5)));
        assert_eq!(note_monitor(&[]), None);

        let mut overlay = MockOverlay::new();
        overlay.prepare(&monitors).unwrap();
        let log = overlay.log();
        assert_eq!(
            show_note(&mut overlay, Some(MonitorId(6)), "Hi", false),
            Ok(())
        );
        assert!(overlay.note_drawn(MonitorId(6)).is_some());
        assert_eq!(
            show_note(&mut overlay, Some(MonitorId(6)), "Hi", true),
            Err("not shown, as a full-screen app is in front".to_owned())
        );
        assert_eq!(
            show_note(&mut overlay, None, "Hi", false),
            Err(format!("there is no {MONITOR}"))
        );
        // Each starts on empty overlays.
        let calls = log.calls();
        assert_eq!(calls.len(), 4);
        assert_eq!(calls[0], OverlayCall::HideAll);
        assert_eq!(calls[2], OverlayCall::HideAll);
        assert!(overlay.note_drawn(MonitorId(6)).is_none());
    }

    /// The mock overlay, drawing at the test's own clock.
    struct Clocked {
        mock: MockOverlay,
        now: Timestamp,
        /// The dot up, and when it was drawn.
        dot: Option<(MonitorId, Point, Timestamp)>,
    }

    impl OverlayRenderer for Clocked {
        fn prepare(&mut self, monitors: &[Monitor]) -> Result<(), hootkey_overlay::OverlayError> {
            self.mock.prepare(monitors)
        }
        fn show(
            &mut self,
            monitor: MonitorId,
            hints: &[hootkey_overlay::Hint],
        ) -> Result<(), hootkey_overlay::OverlayError> {
            self.dot = None;
            self.mock.show(monitor, hints)
        }
        fn filter(&mut self, typed: &[PhysicalKey]) -> Result<(), hootkey_overlay::OverlayError> {
            self.mock.filter(typed)
        }
        fn hide_all(&mut self) {
            self.dot = None;
            self.mock.hide_all();
        }
        fn show_target(
            &mut self,
            monitor: MonitorId,
            at: Point,
            caption: &str,
        ) -> Result<(), hootkey_overlay::OverlayError> {
            self.mock.show_target(monitor, at, caption)?;
            if self.dot.is_none_or(|(m, p, _)| (m, p) != (monitor, at)) {
                self.dot = Some((monitor, at, self.now));
            }
            Ok(())
        }
        fn target_drawn(&self, monitor: MonitorId, at: Point) -> Option<Timestamp> {
            self.dot
                .filter(|&(m, p, _)| (m, p) == (monitor, at))
                .map(|(_, _, t)| t)
        }
    }

    #[test]
    fn the_dots_go_left_to_right_with_their_sounds_to_the_end() {
        let monitors = [monitor(5, 2560.0), monitor(6, 0.0)];
        let start = Timestamp::now();
        let mut overlay = Clocked {
            mock: MockOverlay::new(),
            now: start,
            dot: None,
        };
        overlay
            .prepare(&monitors.iter().map(|(m, _)| m.clone()).collect::<Vec<_>>())
            .unwrap();
        let log = overlay.mock.log();
        let flow = Flow::new(&monitors, start, FlowTiming::DEFAULT).unwrap();
        let (tx, events) = channel();
        let mut dots = Dots::new(flow, events, ());
        assert_eq!(dots.monitor_ids(), vec![6, 5]);
        tx.send(opened()).unwrap();
        let mut sounds = Vec::new();
        let mut end = None;
        // A frame every 200 ms, ticks every 50, the head facing the dot's
        // monitor, as long as the dots take and a little more.
        for k in 0..800u64 {
            let now = Timestamp(start.0 + k * 50 * MS);
            if k % 4 == 0 {
                let on_right = log.calls().iter().rev().find_map(|c| match c {
                    OverlayCall::Target { monitor, .. } => Some(*monitor == MonitorId(5)),
                    _ => None,
                });
                let yaw = if on_right == Some(true) { -30.0 } else { 0.0 };
                let frame = CalibrationEvent::Frame {
                    at: now,
                    pose: Some(pose(yaw + (k % 3) as f64)),
                };
                tx.send(frame).unwrap();
            }
            overlay.now = now;
            let tick = dots.tick(&mut overlay, now);
            sounds.extend(tick.sound);
            if tick.end.is_some() {
                end = tick.end;
                break;
            }
        }
        assert_eq!(end, Some(End::Done));
        // Two sounds a dot, three dots a monitor.
        assert_eq!(sounds.len(), 12);
        assert_eq!(sounds[0], Sound::Start);
        assert_eq!(sounds[1], Sound::End);
        let calls = log.calls();
        let dots_shown: Vec<(MonitorId, Point)> = calls
            .iter()
            .filter_map(|c| match c {
                OverlayCall::Target { monitor, at, .. } => Some((*monitor, *at)),
                _ => None,
            })
            .collect();
        // The left monitor's first, and each dot sent once per caption:
        // never the same twice in a row.
        let sent: Vec<&OverlayCall> = calls
            .iter()
            .filter(|c| matches!(c, OverlayCall::Target { .. }))
            .collect();
        assert!(sent.windows(2).all(|w| w[0] != w[1]), "{sent:?}");
        assert_eq!(dots_shown[0].0, MonitorId(6));
        assert_eq!(dots_shown.last().map(|d| d.0), Some(MonitorId(5)));
        let moves = calls
            .windows(2)
            .filter(|w| {
                matches!(
                    (&w[0], &w[1]),
                    (OverlayCall::HideAll, OverlayCall::Target { monitor, .. })
                        if *monitor == MonitorId(5)
                )
            })
            .count();
        assert_eq!(moves, 1, "the overlays are emptied once, moving on");
        let finished = dots.finish(1).unwrap();
        assert!(finished.report.is_ok(), "{:?}", finished.lines());
    }

    /// An overlay that can't draw dots.
    struct NoDots;

    impl OverlayRenderer for NoDots {
        fn prepare(&mut self, _: &[Monitor]) -> Result<(), hootkey_overlay::OverlayError> {
            Ok(())
        }
        fn show(
            &mut self,
            _: MonitorId,
            _: &[hootkey_overlay::Hint],
        ) -> Result<(), hootkey_overlay::OverlayError> {
            Ok(())
        }
        fn filter(&mut self, _: &[PhysicalKey]) -> Result<(), hootkey_overlay::OverlayError> {
            Ok(())
        }
        fn hide_all(&mut self) {}
    }

    #[test]
    fn a_dot_that_cant_be_drawn_ends_the_dots() {
        let monitors = [monitor(5, 2560.0), monitor(6, 0.0)];
        let start = Timestamp::now();
        let flow = Flow::new(&monitors, start, FlowTiming::DEFAULT).unwrap();
        let (_tx, events) = channel();
        let mut dots = Dots::new(flow, events, ());
        let tick = dots.tick(&mut NoDots, start);
        let Some(End::Failed(why)) = tick.end else {
            panic!("{tick:?}");
        };
        assert!(why.starts_with("the dot couldn't be drawn: "), "{why}");
    }

    fn dots_up() -> Calibrate<()> {
        let flow = Flow::new(
            &[monitor(5, 2560.0), monitor(6, 0.0)],
            Timestamp(0),
            FlowTiming::DEFAULT,
        )
        .unwrap();
        Calibrate::Dots(Box::new(Dots::new(flow, channel().1, ())))
    }

    #[test]
    fn esc_or_the_hotkey_ends_the_dots_and_any_key_closes_the_note() {
        let key = |key, down| {
            HookEvent::Key(KeyEvent {
                key,
                down,
                modifiers: Default::default(),
                at: Timestamp(0),
            })
        };
        let esc = key(PhysicalKey::Escape, true);
        let hotkey = HookEvent::Hotkey { at: Timestamp(0) };
        let click = HookEvent::Mouse { at: Timestamp(0) };
        let a = key(PhysicalKey::KeyA, true);
        let a_up = key(PhysicalKey::KeyA, false);
        assert_eq!(input::<()>(None, &esc), Input::NotOurs);

        let dots = dots_up();
        assert_eq!(input(Some(&dots), &esc), Input::Cancel("Esc"));
        assert_eq!(input(Some(&dots), &hotkey), Input::Cancel("the hotkey"));
        for e in [a, a_up, click, key(PhysicalKey::Escape, false)] {
            assert_eq!(input(Some(&dots), &e), Input::Swallowed, "{e:?}");
        }

        let note = Calibrate::<()>::Note;
        assert_eq!(input(Some(&note), &a_up), Input::Swallowed);
        for e in [a, esc, hotkey, click] {
            assert_eq!(input(Some(&note), &e), Input::CloseNote, "{e:?}");
        }
    }

    /// Both apps' part: calibration going, with the keyboard grabbed for it,
    /// and the hook's events, which the main thread handles later.
    struct App {
        calibrate: Option<Calibrate<()>>,
        keyboard: MockKeyboard,
        events: Receiver<HookEvent>,
    }

    impl App {
        fn with(calibrate: Calibrate<()>) -> Self {
            let (tx, events) = channel();
            let mut keyboard = MockKeyboard::new();
            keyboard.start(Hotkey::CAPS_LOCK, tx).unwrap();
            grab(&keyboard, true);
            Self {
                calibrate: Some(calibrate),
                keyboard,
                events,
            }
        }

        fn press(&self, key: PhysicalKey) -> bool {
            self.keyboard.press(key, Modifiers::NONE)
        }

        /// The dots are over, and their note goes up and grabs again.
        fn note(&mut self) {
            self.calibrate = Some(Calibrate::Note);
            grab(&self.keyboard, true);
        }

        /// Calibration ends, by an event or not: cancelled, its note closed
        /// or timed out, or one that can't be shown.
        fn end(&mut self) {
            self.calibrate = None;
            grab(&self.keyboard, false);
        }

        /// The main thread gets to the oldest event.
        fn next(&mut self) -> Input {
            let e = self.events.try_recv().unwrap();
            let input = take_input(self.calibrate.as_ref(), &e, &self.keyboard);
            match input {
                Input::Cancel(_) | Input::CloseNote => self.end(),
                Input::Swallowed | Input::NotOurs => {}
            }
            input
        }

        /// The oldest event is the hotkey, for the hints: they come up with
        /// the keyboard grabbed, and their end lets it go.
        fn hints_of_their_own(&mut self, case: &str) {
            assert!(self.press(PhysicalKey::KeyA), "{case}: a label's key");
            let e = self.events.try_recv().unwrap();
            assert_eq!(
                take_input(self.calibrate.as_ref(), &e, &self.keyboard),
                Input::NotOurs,
                "{case}"
            );
            let HookEvent::Hotkey { at } = e else {
                panic!("{case}: {e:?}");
            };
            assert!(self.keyboard.is_grabbed(), "{case}: hints without a grab");
            self.keyboard.end_grab(at);
            assert!(!self.keyboard.is_grabbed(), "{case}: grabbed for good");
        }
    }

    #[test]
    fn a_hotkey_pressed_before_the_dots_are_cancelled_keeps_its_grab() {
        for by in [PhysicalKey::Escape, PhysicalKey::CapsLock] {
            let case = format!("{by:?}");
            let mut app = App::with(dots_up());
            assert!(app.press(by));
            assert!(app.press(PhysicalKey::CapsLock));
            assert!(matches!(app.next(), Input::Cancel(_)), "{case}");
            app.hints_of_their_own(&case);
        }
        // Ended by no key, as by a full-screen app in front.
        let mut app = App::with(dots_up());
        assert!(app.press(PhysicalKey::CapsLock));
        app.end();
        app.hints_of_their_own("no key");
    }

    #[test]
    fn a_hotkey_pressed_before_the_note_closes_keeps_its_grab() {
        for by in [PhysicalKey::KeyA, PhysicalKey::CapsLock] {
            let case = format!("{by:?}");
            let mut app = App::with(Calibrate::Note);
            assert!(app.press(by));
            assert!(app.press(PhysicalKey::CapsLock));
            assert_eq!(app.next(), Input::CloseNote, "{case}");
            app.hints_of_their_own(&case);
        }
        let mut app = App::with(Calibrate::Note);
        assert!(app.keyboard.mouse());
        assert!(app.press(PhysicalKey::CapsLock));
        assert_eq!(app.next(), Input::CloseNote);
        app.hints_of_their_own("a click");
        // Its time was up, or it wasn't drawn.
        let mut app = App::with(Calibrate::Note);
        assert!(app.press(PhysicalKey::CapsLock));
        app.end();
        app.hints_of_their_own("no key");
    }

    #[test]
    fn a_note_that_goes_up_leaves_a_waiting_hotkey_its_grab() {
        // Both pressed with the dots up, and handled only once the note is:
        // the first closes it, and the second is for hints.
        let mut app = App::with(dots_up());
        assert!(app.press(PhysicalKey::CapsLock));
        assert!(app.press(PhysicalKey::CapsLock));
        app.note();
        assert_eq!(app.next(), Input::CloseNote);
        app.hints_of_their_own("two hotkeys");
    }

    #[test]
    fn calibration_always_lets_go_of_its_own_grab() {
        for by in [
            None,
            Some(PhysicalKey::Escape),
            // The hotkey is calibration's here, so its grab ends too.
            Some(PhysicalKey::CapsLock),
        ] {
            let end = |app: &mut App| match by {
                Some(key) => {
                    assert!(app.press(key));
                    app.next();
                }
                None => app.end(),
            };
            let mut dots = App::with(dots_up());
            end(&mut dots);
            assert!(!dots.keyboard.is_grabbed(), "the dots, {by:?}");

            let mut note = App::with(dots_up());
            note.note();
            assert!(note.keyboard.is_grabbed());
            end(&mut note);
            assert!(!note.keyboard.is_grabbed(), "the note, {by:?}");

            // The key waited as the note grabbed again.
            let Some(key) = by else { continue };
            let mut waited = App::with(dots_up());
            assert!(waited.press(key));
            waited.note();
            assert_eq!(waited.next(), Input::CloseNote);
            assert!(!waited.keyboard.is_grabbed(), "it waited, {by:?}");
        }
    }
}

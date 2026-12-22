// SPDX-License-Identifier: GPL-3.0-or-later
//! A stream that keeps the system's newest frame, for capture that hands
//! over whole images on a thread of its own, as ScreenCaptureKit does
//! (D-050). Platform-free: the system's part is a [`Source`], so the rules
//! here are tested on every OS.
//!
//! - **The inbox** ([`Inbox`]) is where the system's thread puts each frame,
//!   with what changed added up until the capture thread takes it.
//! - **The capture thread waits until the image is drawn.** The system can
//!   hand it over before the GPU is done with it, and locking it then waits,
//!   often 10–30 ms on the Mac. Only then do readers get it, and is the frame
//!   reported.
//! - **Readers** copy from the newest image that is drawn, so they don't
//!   wait for the GPU. It's held until the next one takes its place, and one
//!   being read lives until the read is done.
//! - **Closed and parked** are the same here: the source stops and keeps its
//!   stream, and the image goes, so there is nothing to read until the first
//!   one after it opens, which is reported all dirty.
//! - **A stream that ends by itself,** or never sends an image, is let go,
//!   and a new one is made as [`Retry`] says. One the user refuses, with the
//!   system's permission or its own way to stop it, stays off until the
//!   switch next opens. Either way the switch is told
//!   ([`Switch::report_lost`]), as it still says open, and for a refusal
//!   which of the two it was ([`Switch::report_refused`]).

#![forbid(unsafe_code)]

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use hootkey_core::{MonitorId, Rect, Timestamp, space};

use crate::rects::{around, clip};
use crate::{
    Capture, CaptureError, Frame, MonitorStream, Openings, PixelBuffer, PixelReader, Refusal,
    Retry, Switch, WAIT,
};

/// A started stream that sends no image for this long is let go. Spike L's
/// first images came within 105 ms, but macOS's answers can take seconds.
const FIRST_IMAGE: Duration = Duration::from_secs(5);
/// Changes waiting for the capture thread that add up to more rects than
/// this count as the whole screen, so that a capture thread kept waiting
/// doesn't pile them up.
const MAX_RECTS: usize = 256;

/// The rows of a locked image, BGRA.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Rows<'a> {
    pub bytes: &'a [u8],
    /// Bytes from one row to the next, padding included.
    pub stride: usize,
}

impl Rows<'_> {
    /// Copies `areas` into `out`, which has them already, in that order.
    /// False if the image doesn't hold all of them.
    ///
    /// It goes down the image once, copying from each row what every area
    /// wants of it. A row is in a memory page of its own, so reading the
    /// areas one by one touches each page again for every area across it:
    /// in Spike L that took twice as long as copying the box around them.
    fn copy(&self, areas: &[Rect<space::Image>], out: &mut PixelBuffer) -> bool {
        let Some(all) = around(areas) else {
            return true;
        };
        let bottom = i64::from(all.y) + i64::from(all.h);
        (i64::from(all.y)..bottom).all(|y| {
            areas.iter().enumerate().all(|(i, a)| {
                let row = y - i64::from(a.y);
                if row < 0 || row >= i64::from(a.h) {
                    return true;
                }
                let to = out.row_mut(i, row as usize);
                match (self.part(a.x, y, a.w), to) {
                    (Some(from), Some(to)) => {
                        to.copy_from_slice(from);
                        true
                    }
                    _ => false,
                }
            })
        })
    }

    /// `w` pixels from `x` on in row `y`.
    fn part(&self, x: i32, y: i64, w: u32) -> Option<&[u8]> {
        let (x, y) = (usize::try_from(x).ok()? * 4, usize::try_from(y).ok()?);
        let end = x + w as usize * 4;
        let from = y * self.stride;
        (end <= self.stride)
            .then(|| self.bytes.get(from + x..from + end))
            .flatten()
    }
}

/// An image as the system delivered it.
pub(crate) trait Image: Send + Sync + 'static {
    /// In the image's own pixels.
    fn size(&self) -> (u32, u32);
    /// Locks the image for reading, once it is drawn, and hands its rows to
    /// `read`. False, with `read` not called, if it can't be locked.
    fn rows(&self, read: &mut dyn FnMut(Rows<'_>)) -> bool;
}

/// One start of a source's stream. Frames and ends come with the run they
/// are of, so those of an earlier one don't count.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Run(pub u64);

/// Why a stream didn't start, or stopped without being told to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum End {
    /// The user doesn't allow it, or stopped it with the system's own control.
    Refused(Refusal, String),
    Failed(String),
}

/// The system's side of a [`HeldStream`], used by its capture thread alone.
pub(crate) trait Source: Send {
    type Image: Image;
    /// Has the system send frames, from the stream it kept or a new one,
    /// into the inbox as `run`. It returns once asked, and what goes wrong
    /// later is put in the inbox too.
    fn start(&mut self, run: Run) -> Result<(), End>;
    /// Stops the stream and keeps it if it can. When this returns, nothing
    /// more comes from it.
    fn stop(&mut self);
    /// Lets the stream go, stopped or not: the next start makes a new one.
    fn forget(&mut self);
}

/// What changed since the capture thread last asked.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Change {
    #[default]
    Nothing,
    Rects(Vec<Rect<space::Image>>),
    Whole,
}

impl Change {
    fn add(&mut self, dirty: Option<Vec<Rect<space::Image>>>) {
        let Some(mut dirty) = dirty else {
            *self = Self::Whole;
            return;
        };
        match self {
            Self::Nothing if dirty.is_empty() => {}
            Self::Nothing => *self = Self::Rects(dirty),
            Self::Rects(rects) if rects.len() + dirty.len() > MAX_RECTS => *self = Self::Whole,
            Self::Rects(rects) => rects.append(&mut dirty),
            Self::Whole => {}
        }
    }
}

/// An image, and when it was put on screen.
struct Shown<I> {
    image: Arc<I>,
    at: Timestamp,
}

impl<I> Clone for Shown<I> {
    fn clone(&self) -> Self {
        Self {
            image: self.image.clone(),
            at: self.at,
        }
    }
}

struct Mail<I> {
    /// The run whose frames count; `None` while closed.
    run: Option<Run>,
    /// The last frame's size, in this run.
    size: Option<(u32, u32)>,
    /// What changed since the capture thread last took a frame, and the
    /// newest image with it.
    change: Change,
    came: Option<Shown<I>>,
    /// The newest image that is drawn, for readers.
    drawn: Option<Shown<I>>,
    ended: Option<End>,
}

impl<I> Default for Mail<I> {
    fn default() -> Self {
        Self {
            run: None,
            size: None,
            change: Change::Nothing,
            came: None,
            drawn: None,
            ended: None,
        }
    }
}

/// What [`Inbox::wait`] found.
enum News<I> {
    Frame(Shown<I>, Change),
    Ended(End),
    Nothing,
}

/// Where the system's thread puts frames, for the capture thread and
/// readers. Each holds its lock only to swap images and rects.
pub(crate) struct Inbox<I> {
    mail: Mutex<Mail<I>>,
    news: Condvar,
}

impl<I> Default for Inbox<I> {
    fn default() -> Self {
        Self {
            mail: Mutex::default(),
            news: Condvar::new(),
        }
    }
}

impl<I: Image> Inbox<I> {
    fn mail(&self) -> MutexGuard<'_, Mail<I>> {
        self.mail.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A frame of `run`, put on screen at `at`, that changed `dirty`; `None`
    /// if the system didn't say what changed.
    pub fn frame(&self, run: Run, image: I, at: Timestamp, dirty: Option<Vec<Rect<space::Image>>>) {
        let mut mail = self.mail();
        if mail.run != Some(run) {
            return;
        }
        let size = Some(image.size());
        let first = mail.size != size;
        mail.size = size;
        mail.change.add(dirty.filter(|_| !first));
        if mail.change == Change::Nothing {
            // The image readers have is the same.
            return;
        }
        let before = mail.came.replace(Shown {
            image: Arc::new(image),
            at,
        });
        drop(mail);
        self.news.notify_one();
        // Let go outside the lock.
        drop(before);
    }

    /// `run`'s stream stopped by itself.
    pub fn end(&self, run: Run, end: End) {
        let mut mail = self.mail();
        if mail.run != Some(run) {
            return;
        }
        *mail = Mail {
            ended: Some(end),
            ..Mail::default()
        };
        drop(mail);
        self.news.notify_one();
    }

    /// Frames of `run` count from now on, and nothing from before.
    fn open(&self, run: Run) {
        *self.mail() = Mail {
            run: Some(run),
            ..Mail::default()
        };
    }

    /// Nothing counts until it opens again, and there is nothing to read.
    fn close(&self) {
        *self.mail() = Mail::default();
    }

    /// Readers get `shown`, which is drawn, from now on, if `run` still
    /// counts.
    fn publish(&self, run: Run, shown: Shown<I>) {
        let mut mail = self.mail();
        if mail.run == Some(run) {
            let before = mail.drawn.replace(shown);
            drop(mail);
            drop(before);
        }
    }

    fn drawn(&self) -> Option<Shown<I>> {
        self.mail().drawn.clone()
    }

    /// Waits up to `timeout` for a change or an end, and takes it.
    fn wait(&self, timeout: Duration) -> News<I> {
        let quiet = |m: &mut Mail<I>| m.change == Change::Nothing && m.ended.is_none();
        let (mut mail, _) = self
            .news
            .wait_timeout_while(self.mail(), timeout, quiet)
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(end) = mail.ended.take() {
            return News::Ended(end);
        }
        let change = std::mem::take(&mut mail.change);
        match mail.came.take() {
            Some(shown) => News::Frame(shown, change),
            None => News::Nothing,
        }
    }
}

/// Where a stream is between closed and capturing.
#[derive(Clone, Copy, Debug)]
enum Stage {
    /// Not started. After a failure, the retry says when to try next.
    Off(Option<Retry>),
    /// Started at `since`, with no image yet.
    Opening {
        retry: Retry,
        since: Instant,
    },
    Running,
    /// The user refused it: off until the switch opens after that was told.
    Refused(Openings),
}

/// One monitor's stream from a [`Source`], with the newest image held.
pub(crate) struct HeldStream<S: Source> {
    monitor: MonitorId,
    source: S,
    inbox: Arc<Inbox<S::Image>>,
    switch: Switch,
    /// The switch's, when this last looked.
    openings: Openings,
    stage: Stage,
    run: Run,
    /// Whether the stream ended by itself, for the log line when it's back.
    lost: bool,
    /// When the last image was put on screen.
    shown_at: Timestamp,
    first_image: Duration,
    dirty: Vec<Rect<space::Image>>,
}

impl<S: Source> HeldStream<S> {
    /// `source` puts its frames in `inbox`. `switch` is the stream's, given
    /// so that a source can look at it while it waits.
    pub fn new(monitor: MonitorId, source: S, inbox: Arc<Inbox<S::Image>>, switch: Switch) -> Self {
        Self {
            monitor,
            source,
            inbox,
            switch,
            openings: Openings::default(),
            stage: Stage::Off(None),
            run: Run::default(),
            lost: false,
            shown_at: Timestamp::default(),
            first_image: FIRST_IMAGE,
            dirty: Vec::new(),
        }
    }

    /// Stops and keeps the stream, if it runs, and forgets past failures.
    fn close(&mut self) {
        if matches!(self.stage, Stage::Opening { .. } | Stage::Running) {
            self.inbox.close();
            self.source.stop();
            tracing::debug!(monitor = self.monitor.0, "capture closed");
        }
        self.stage = Stage::Off(None);
        self.lost = false;
    }

    /// Nothing is there to read, and nothing more comes, though the switch
    /// is open.
    fn lose(&self) {
        self.inbox.close();
        // The last image may be dated a few ms ahead, when it was still to
        // be put on screen. It's from before the end all the same.
        self.switch.report_lost(Timestamp::now().max(self.shown_at));
    }

    fn start(&mut self, retry: Retry) {
        self.run = Run(self.run.0 + 1);
        self.inbox.open(self.run);
        self.stage = match self.source.start(self.run) {
            Ok(()) => Stage::Opening {
                retry,
                since: Instant::now(),
            },
            Err(end) => {
                self.lose();
                self.not_opened(retry, end)
            }
        };
    }

    /// A try to open failed: the stage until the next.
    fn not_opened(&self, mut retry: Retry, end: End) -> Stage {
        let why = match end {
            End::Refused(refusal, why) => return self.refused(refusal, &why),
            End::Failed(why) => why,
        };
        if retry.tries() == 0 {
            tracing::info!(
                monitor = self.monitor.0,
                "capture can't open yet, trying again: {why}"
            );
        }
        retry.failed(Instant::now());
        Stage::Off(Some(retry))
    }

    fn refused(&self, refusal: Refusal, why: &str) -> Stage {
        tracing::info!(
            monitor = self.monitor.0,
            ?refusal,
            "capture was refused, and stays off until it's next opened: {why}"
        );
        Stage::Refused(self.switch.report_refused(refusal))
    }

    /// The stream stopped by itself, or never sent an image.
    fn ended(&mut self, end: End) {
        self.lose();
        self.source.forget();
        self.stage = match (end, self.stage) {
            (end, Stage::Opening { retry, .. }) => self.not_opened(retry, end),
            (End::Refused(refusal, why), _) => self.refused(refusal, &why),
            (End::Failed(why), _) => {
                tracing::info!(
                    monitor = self.monitor.0,
                    "capture ended, opening again: {why}"
                );
                self.lost = true;
                Stage::Off(Some(Retry::new(Instant::now())))
            }
        };
    }

    /// An image came: if it's the first since opening, the stream is back.
    fn opened(&mut self) {
        if let Stage::Opening { retry, .. } = self.stage
            && (self.lost || retry.tries() > 0)
        {
            tracing::info!(
                monitor = self.monitor.0,
                after_ms = retry.lost_for(Instant::now()).as_millis() as u64,
                tries = retry.tries() + 1,
                "capture has images again"
            );
        }
        self.lost = false;
        self.stage = Stage::Running;
    }
}

impl<S: Source> Drop for HeldStream<S> {
    fn drop(&mut self) {
        self.close();
    }
}

impl<S: Source> MonitorStream for HeldStream<S> {
    fn monitor(&self) -> MonitorId {
        self.monitor
    }

    fn next_frame(&mut self, timeout: Duration) -> Result<Option<Frame<'_>>, CaptureError> {
        let deadline = Instant::now() + timeout;
        loop {
            let now = Instant::now();
            let left = deadline.saturating_duration_since(now);
            if self.switch.is_stopped() {
                return Ok(None);
            }
            let (capture, let_go) = self.switch.look(&mut self.openings);
            if capture != Capture::Open {
                self.close();
                if !self.switch.wait_change(capture, left) {
                    return Ok(None);
                }
                continue;
            }
            match self.stage {
                Stage::Refused(told) => {
                    if !self.switch.wait_reopened(told, left) {
                        return Ok(None);
                    }
                    self.close();
                    continue;
                }
                Stage::Off(Some(_)) if let_go => {
                    self.close();
                    continue;
                }
                Stage::Off(retry) => {
                    let retry = retry.unwrap_or_else(|| Retry::new(now));
                    if retry.due(now) {
                        self.start(retry);
                    } else if left.is_zero() {
                        return Ok(None);
                    } else {
                        self.switch.pause(retry.wait(now).min(left));
                    }
                    continue;
                }
                Stage::Opening { .. } | Stage::Running => {}
            }
            // The switch doesn't end this wait, so it is never longer than
            // `WAIT`, though the thread may have asked for longer while
            // capture was closed.
            let news = if let_go {
                self.inbox.wait(Duration::ZERO)
            } else {
                self.inbox.wait(left.min(WAIT))
            };
            match news {
                // Closed and opened again before this looked. An end counts
                // all the same: the user may have stopped it since.
                News::Frame(..) | News::Nothing if let_go => {
                    self.close();
                    continue;
                }
                News::Frame(shown, change) => {
                    self.opened();
                    let (size, at) = (shown.image.size(), shown.at);
                    self.shown_at = at;
                    // Waits until it is drawn. If it can't be locked, the
                    // reader says so.
                    shown.image.rows(&mut |_| {});
                    self.inbox.publish(self.run, shown);
                    self.dirty = match change {
                        Change::Rects(rects) => rects,
                        Change::Whole | Change::Nothing => {
                            vec![Rect::at(0, 0, size.0, size.1)]
                        }
                    };
                    return Ok(Some(Frame {
                        monitor: self.monitor,
                        presented_at: at,
                        size_px: size,
                        dirty: &self.dirty,
                    }));
                }
                News::Ended(end) => self.ended(end),
                News::Nothing => {
                    if let Stage::Opening { since, .. } = self.stage
                        && since.elapsed() >= self.first_image
                    {
                        self.ended(End::Failed("no image came".into()));
                    }
                    return Ok(None);
                }
            }
        }
    }

    fn reader(&self) -> Result<Box<dyn PixelReader>, CaptureError> {
        Ok(Box::new(HeldReader {
            inbox: self.inbox.clone(),
            wanted: Vec::new(),
        }))
    }

    fn switch(&self) -> Switch {
        self.switch.clone()
    }
}

/// Reads the image a [`HeldStream`] holds.
struct HeldReader<I> {
    inbox: Arc<Inbox<I>>,
    /// The areas of a read, clipped to the image.
    wanted: Vec<Rect<space::Image>>,
}

impl<I: Image> PixelReader for HeldReader<I> {
    fn read(
        &mut self,
        areas: &[Rect<space::Image>],
        out: &mut PixelBuffer,
    ) -> Result<Timestamp, CaptureError> {
        out.clear();
        let Shown { image, at } = self.inbox.drawn().ok_or(CaptureError::NoImage)?;
        let size = image.size();
        self.wanted.clear();
        self.wanted
            .extend(areas.iter().filter_map(|a| clip(a, size)));
        for area in &self.wanted {
            out.push(*area);
        }
        let mut copied = false;
        if !image.rows(&mut |rows| copied = rows.copy(&self.wanted, out)) {
            out.clear();
            return Err(CaptureError::Os(
                "the frame couldn't be locked for reading".into(),
            ));
        }
        if !copied {
            out.clear();
            return Err(CaptureError::Os("the frame is smaller than it says".into()));
        }
        Ok(at)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::thread;

    use super::*;
    use crate::CaptureThread;

    const ID: MonitorId = MonitorId(7);
    const SIZE: (u32, u32) = (40, 30);
    const SOON: Duration = Duration::from_secs(10);
    const NOW: Duration = Duration::ZERO;

    /// An image whose pixel at x, y is `[x, y, tint, 255]`, with padded
    /// rows, as the system's are.
    struct Picture {
        size: (u32, u32),
        stride: usize,
        bytes: Vec<u8>,
        locks: bool,
    }

    impl Picture {
        fn new(size: (u32, u32), tint: u8) -> Self {
            let stride = size.0 as usize * 4 + 12;
            let mut bytes = vec![0xAA; stride * size.1 as usize];
            for (y, row) in bytes.chunks_exact_mut(stride).enumerate() {
                for (x, p) in row
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .take(size.0 as usize)
                    .enumerate()
                {
                    *p = [x as u8, y as u8, tint, 255];
                }
            }
            Self {
                size,
                stride,
                bytes,
                locks: true,
            }
        }
    }

    impl Image for Picture {
        fn size(&self) -> (u32, u32) {
            self.size
        }

        fn rows(&self, read: &mut dyn FnMut(Rows<'_>)) -> bool {
            if self.locks {
                read(Rows {
                    bytes: &self.bytes,
                    stride: self.stride,
                });
            }
            self.locks
        }
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Call {
        Start(u64),
        Stop,
        Forget,
    }

    #[derive(Default)]
    struct Script {
        calls: Vec<Call>,
        /// What the next starts answer; they succeed once it's empty.
        fail: VecDeque<End>,
    }

    #[derive(Clone, Default)]
    struct FakeSource(Arc<Mutex<Script>>);

    impl FakeSource {
        fn calls(&self) -> Vec<Call> {
            self.0.lock().unwrap().calls.clone()
        }

        fn starts(&self) -> usize {
            let starts = |c: &&Call| matches!(c, Call::Start(_));
            self.calls().iter().filter(starts).count()
        }

        fn fail(&self, with: impl IntoIterator<Item = End>) {
            self.0.lock().unwrap().fail.extend(with);
        }
    }

    impl Source for FakeSource {
        type Image = Picture;

        fn start(&mut self, run: Run) -> Result<(), End> {
            let mut s = self.0.lock().unwrap();
            s.calls.push(Call::Start(run.0));
            s.fail.pop_front().map_or(Ok(()), Err)
        }

        fn stop(&mut self) {
            self.0.lock().unwrap().calls.push(Call::Stop);
        }

        fn forget(&mut self) {
            self.0.lock().unwrap().calls.push(Call::Forget);
        }
    }

    struct Setup {
        stream: HeldStream<FakeSource>,
        source: FakeSource,
        inbox: Arc<Inbox<Picture>>,
    }

    impl Setup {
        fn new() -> Self {
            let (source, inbox) = (FakeSource::default(), Arc::new(Inbox::default()));
            let stream = HeldStream::new(ID, source.clone(), inbox.clone(), Switch::new());
            Self {
                stream,
                source,
                inbox,
            }
        }

        /// Started, with its first image taken.
        fn running() -> Self {
            let mut s = Self::new();
            assert_eq!(s.next(NOW), None);
            s.send(0, 1, None);
            assert!(s.next(SOON).is_some());
            s
        }

        /// A frame of the newest run, at `at`.
        fn send(&self, tint: u8, at: u64, dirty: Option<Vec<Rect<space::Image>>>) {
            let image = Picture::new(SIZE, tint);
            self.inbox
                .frame(self.stream.run, image, Timestamp(at), dirty);
        }

        /// The next frame's time and dirty rects.
        fn next(&mut self, timeout: Duration) -> Option<(u64, Vec<Rect<space::Image>>)> {
            let f = self.stream.next_frame(timeout).unwrap();
            f.map(|f| (f.presented_at.0, f.dirty.to_vec()))
        }

        fn read(&self, areas: &[Rect<space::Image>]) -> Result<(u64, PixelBuffer), CaptureError> {
            let mut out = PixelBuffer::default();
            let at = self.stream.reader()?.read(areas, &mut out)?;
            Ok((at.0, out))
        }
    }

    fn whole() -> Vec<Rect<space::Image>> {
        vec![Rect::at(0, 0, SIZE.0, SIZE.1)]
    }

    #[test]
    fn the_first_image_is_all_dirty_and_later_ones_say_what_changed() {
        let mut s = Setup::new();
        assert_eq!(s.next(NOW), None);
        let spot = Rect::at(1, 2, 3, 4);
        s.send(0, 5, Some(vec![spot]));
        assert_eq!(s.next(SOON), Some((5, whole())));
        s.send(0, 6, Some(vec![spot]));
        assert_eq!(s.next(SOON), Some((6, vec![spot])));
        assert_eq!(s.source.calls(), vec![Call::Start(1)]);
    }

    #[test]
    fn frames_that_come_between_two_calls_are_added_up() {
        let mut s = Setup::running();
        let (a, b) = (Rect::at(0, 0, 5, 5), Rect::at(9, 9, 5, 5));
        s.send(0, 2, Some(vec![a]));
        s.send(0, 3, Some(vec![b]));
        assert_eq!(s.next(SOON), Some((3, vec![a, b])));
        assert_eq!(s.next(NOW), None);
    }

    /// The tint of the image readers get, and when it was shown.
    fn seen(s: &Setup) -> (u8, u64) {
        let (at, out) = s.read(&[Rect::at(0, 0, 1, 1)]).unwrap();
        (out.get(0).unwrap().bgra[2], at)
    }

    #[test]
    fn a_frame_that_changed_nothing_is_let_go() {
        let mut s = Setup::running();
        s.send(9, 2, Some(Vec::new()));
        assert_eq!(s.next(NOW), None);
        assert_eq!(seen(&s), (0, 1));
    }

    #[test]
    fn readers_keep_the_last_image_until_the_next_is_taken() {
        let mut s = Setup::running();
        s.send(9, 2, None);
        assert_eq!(seen(&s), (0, 1), "it may not be drawn yet");
        assert!(s.next(SOON).is_some());
        assert_eq!(seen(&s), (9, 2));
    }

    #[test]
    fn a_frame_that_says_nothing_of_its_changes_is_all_dirty() {
        let mut s = Setup::running();
        s.send(0, 2, None);
        assert_eq!(s.next(SOON), Some((2, whole())));
    }

    #[test]
    fn too_many_rects_count_as_the_whole_screen() {
        let mut s = Setup::running();
        for i in 0..=MAX_RECTS {
            s.send(0, i as u64, Some(vec![Rect::at(0, 0, 1, 1)]));
        }
        assert_eq!(s.next(SOON), Some((MAX_RECTS as u64, whole())));
    }

    #[test]
    fn an_image_of_another_size_is_all_dirty() {
        let mut s = Setup::running();
        let image = Picture::new((8, 6), 0);
        let spot = Some(vec![Rect::at(1, 1, 1, 1)]);
        s.inbox.frame(s.stream.run, image, Timestamp(2), spot);
        assert_eq!(s.next(SOON), Some((2, vec![Rect::at(0, 0, 8, 6)])));
    }

    #[test]
    fn closing_stops_the_stream_and_lets_the_image_go() {
        let mut s = Setup::running();
        for closed in [Capture::Closed, Capture::Parked] {
            s.stream.switch().set(closed);
            assert_eq!(s.next(NOW), None);
            assert_eq!(s.source.calls().last(), Some(&Call::Stop));
            assert!(matches!(s.read(&whole()), Err(CaptureError::NoImage)));
            s.stream.switch().set_open(true);
            assert_eq!(s.next(NOW), None);
            s.send(0, 9, Some(vec![Rect::at(1, 1, 1, 1)]));
            assert_eq!(s.next(SOON), Some((9, whole())), "all dirty once back");
        }
        assert!(
            !s.source.calls().contains(&Call::Forget),
            "the stream is kept"
        );
    }

    #[test]
    fn a_late_frame_of_an_earlier_run_does_not_count() {
        let mut s = Setup::running();
        let before = s.stream.run;
        s.stream.switch().set_open(false);
        assert_eq!(s.next(NOW), None);
        let late = || Picture::new(SIZE, 0);
        s.inbox.frame(before, late(), Timestamp(2), None);
        s.stream.switch().set_open(true);
        assert_eq!(s.next(NOW), None);
        s.inbox.frame(before, late(), Timestamp(3), None);
        s.inbox.end(before, End::Failed("late".into()));
        assert_eq!(s.next(NOW), None);
        assert!(matches!(s.read(&whole()), Err(CaptureError::NoImage)));
        assert!(!s.source.calls().contains(&Call::Forget));
    }

    #[test]
    fn a_stream_that_ends_is_let_go_and_a_new_one_opens_at_once() {
        let mut s = Setup::running();
        s.inbox
            .end(s.stream.run, End::Failed("display asleep".into()));
        assert_eq!(s.next(NOW), None);
        assert_eq!(
            s.source.calls(),
            vec![Call::Start(1), Call::Forget, Call::Start(2)]
        );
        assert!(matches!(s.read(&whole()), Err(CaptureError::NoImage)));
        s.send(0, 8, Some(vec![Rect::at(1, 1, 1, 1)]));
        assert_eq!(s.next(SOON), Some((8, whole())));
    }

    #[test]
    fn a_failed_start_is_tried_again() {
        let mut s = Setup::new();
        s.source
            .fail(["no", "not yet"].map(|e| End::Failed(e.into())));
        while s.source.starts() < 3 {
            assert_eq!(s.next(Duration::from_millis(5)), None);
        }
        s.send(0, 3, None);
        assert_eq!(s.next(SOON), Some((3, whole())));
        assert_eq!(s.source.starts(), 3);
    }

    #[test]
    fn a_refused_stream_stays_off_until_the_switch_opens_again() {
        let stopped = Setup::running();
        stopped
            .inbox
            .end(stopped.stream.run, refused(Refusal::Stopped));
        let not_allowed = Setup::new();
        not_allowed.source.fail([refused(Refusal::NotAllowed)]);
        for (mut s, why) in [
            (stopped, Refusal::Stopped),
            (not_allowed, Refusal::NotAllowed),
        ] {
            assert_eq!(s.next(Duration::from_millis(50)), None);
            assert_eq!(s.source.starts(), 1);
            let switch = s.stream.switch();
            assert_eq!(switch.take_refused(), Some(why));
            assert_eq!(switch.take_refused(), None);
            s.stream.switch().set(Capture::Parked);
            assert_eq!(s.next(NOW), None);
            s.stream.switch().set_open(true);
            assert_eq!(s.next(NOW), None);
            assert_eq!(s.source.starts(), 2);
        }
    }

    /// The app may close it and open it again while the stream's thread waits
    /// for a frame.
    #[test]
    fn a_stream_starts_again_though_it_never_saw_its_switch_closed() {
        let mut s = Setup::running();
        let spot = Some(vec![Rect::at(1, 1, 1, 1)]);
        for (closed, waiting) in [(Capture::Closed, false), (Capture::Parked, true)] {
            if waiting {
                s.send(0, 2, spot.clone());
            }
            let starts = s.source.starts();
            s.stream.switch().set(closed);
            s.stream.switch().set_open(true);
            assert_eq!(s.next(NOW), None);
            assert_eq!(s.source.calls()[2 * starts - 1..], {
                let next = starts as u64 + 1;
                [Call::Stop, Call::Start(next)]
            });
            s.send(0, 9, spot.clone());
            assert_eq!(s.next(SOON), Some((9, whole())));
            assert_eq!(s.next(NOW), None);
            assert_eq!(s.source.starts(), starts + 1, "once");
        }
        assert_eq!(s.stream.switch().take_lost(), None);
    }

    #[test]
    fn opening_again_forgets_the_wait_after_a_failure() {
        let mut s = Setup::new();
        s.source.fail([End::Failed("no".into())]);
        assert_eq!(s.next(NOW), None);
        s.stream.switch().set_open(false);
        s.stream.switch().set_open(true);
        assert_eq!(s.next(NOW), None);
        assert_eq!(s.source.starts(), 2);
    }

    /// The app may pause vision and switch it on again before the stream's
    /// thread looks.
    #[test]
    fn a_refused_stream_starts_though_it_never_saw_its_switch_closed() {
        let mut s = Setup::running();
        let switch = s.stream.switch();
        let reopen = || {
            switch.set(Capture::Parked);
            switch.set_open(true);
        };
        // Before the refusal was told, this isn't an answer to it.
        reopen();
        s.inbox.end(s.stream.run, refused(Refusal::Stopped));
        assert_eq!(s.next(Duration::from_millis(50)), None);
        assert_eq!(s.source.starts(), 1);
        assert_eq!(switch.take_refused(), Some(Refusal::Stopped));
        reopen();
        assert_eq!(s.next(NOW), None);
        assert_eq!(s.source.starts(), 2);
        s.send(0, 9, None);
        assert_eq!(s.next(SOON), Some((9, whole())));
        // Refused again, the same opening doesn't count twice.
        s.inbox.end(s.stream.run, refused(Refusal::Stopped));
        assert_eq!(s.next(Duration::from_millis(50)), None);
        assert_eq!(s.source.starts(), 2);
    }

    #[test]
    fn a_stream_that_sends_no_image_is_let_go() {
        let mut s = Setup::new();
        s.stream.first_image = Duration::ZERO;
        assert_eq!(s.next(NOW), None);
        assert_eq!(s.source.calls(), vec![Call::Start(1), Call::Forget]);
        assert!(s.stream.switch().take_lost().is_some());
    }

    fn refused(refusal: Refusal) -> End {
        End::Refused(refusal, "no".into())
    }

    /// One of each kind.
    fn ends() -> [End; 2] {
        [refused(Refusal::Stopped), End::Failed("gone".into())]
    }

    #[test]
    fn a_failure_is_no_refusal() {
        let mut s = Setup::running();
        s.inbox.end(s.stream.run, End::Failed("gone".into()));
        assert_eq!(s.next(NOW), None);
        assert_eq!(s.stream.switch().take_refused(), None);
    }

    #[test]
    fn a_stream_that_ends_by_itself_tells_its_switch() {
        for end in ends() {
            let mut s = Setup::running();
            let switch = s.stream.switch();
            assert_eq!(switch.take_lost(), None);
            let before = Timestamp::now();
            s.inbox.end(s.stream.run, end);
            assert_eq!(s.next(NOW), None);
            let lost = switch.take_lost().unwrap();
            assert!((before..=Timestamp::now()).contains(&lost));
            // Once, however long it stays off.
            assert_eq!(s.next(Duration::from_millis(50)), None);
            assert_eq!(switch.take_lost(), None);
            assert!(switch.is_open());
        }
    }

    #[test]
    fn an_end_is_never_before_the_last_image() {
        for end in ends() {
            let mut s = Setup::running();
            // The Mac says when a frame will be on screen, so its time may
            // still be to come.
            let shown = Timestamp::now().saturating_add(Duration::from_secs(60));
            s.send(0, shown.0, None);
            assert!(s.next(SOON).is_some());
            s.inbox.end(s.stream.run, end);
            assert_eq!(s.next(NOW), None);
            assert_eq!(s.stream.switch().take_lost(), Some(shown));
        }
    }

    #[test]
    fn a_stream_that_cannot_start_tells_its_switch() {
        for end in ends() {
            let mut s = Setup::new();
            s.source.fail([end]);
            assert_eq!(s.next(NOW), None);
            assert!(s.stream.switch().take_lost().is_some());
        }
    }

    #[test]
    fn closing_a_stream_is_no_news() {
        let mut s = Setup::running();
        for closed in [Capture::Closed, Capture::Parked] {
            s.stream.switch().set(closed);
            assert_eq!(s.next(NOW), None);
            s.stream.switch().set_open(true);
            assert_eq!(s.next(NOW), None);
            s.send(0, 9, None);
            assert!(s.next(SOON).is_some());
        }
        assert_eq!(s.stream.switch().take_lost(), None);
    }

    #[test]
    fn dropping_a_running_stream_stops_it() {
        let s = Setup::running();
        let source = s.source.clone();
        drop(s);
        assert_eq!(source.calls(), vec![Call::Start(1), Call::Stop]);
    }

    #[test]
    fn a_parked_stream_opens_from_another_thread() {
        let s = Setup::new();
        let (source, inbox) = (s.source.clone(), s.inbox.clone());
        s.stream.switch().set(Capture::Parked);
        let (tx, rx) = std::sync::mpsc::channel();
        let t = CaptureThread::spawn(Box::new(s.stream), WAIT, move |f| {
            let _ = tx.send(f.dirty.to_vec());
        })
        .unwrap();
        t.switch().set_open(true);
        while source.starts() == 0 {
            thread::yield_now();
        }
        inbox.frame(Run(1), Picture::new(SIZE, 0), Timestamp(1), None);
        assert_eq!(rx.recv_timeout(SOON), Ok(whole()));
    }

    /// What `area` of a picture holds.
    fn pixels(area: Rect<space::Image>, tint: u8) -> Vec<u8> {
        (area.y..area.y + area.h as i32)
            .flat_map(|y| (area.x..area.x + area.w as i32).map(move |x| (x, y)))
            .flat_map(|(x, y)| [x as u8, y as u8, tint, 255])
            .collect()
    }

    #[test]
    fn areas_come_back_with_their_own_pixels() {
        let s = Setup::running();
        // Two that overlap, one far from them, and the last row's end.
        let areas = [
            Rect::at(3, 2, 8, 6),
            Rect::at(9, 4, 8, 6),
            Rect::at(0, 20, 4, 4),
            Rect::at(36, 26, 4, 4),
        ];
        let (_, out) = s.read(&areas).unwrap();
        let got: Vec<_> = out.iter().map(|p| (p.area, p.bgra.to_vec())).collect();
        assert_eq!(got, areas.map(|a| (a, pixels(a, 0))));
    }

    #[test]
    fn areas_are_clipped_and_those_outside_left_out() {
        let s = Setup::running();
        let (at, out) = s
            .read(&[
                Rect::at(-4, -4, 8, 8),
                Rect::at(100, 0, 5, 5),
                Rect::at(38, 28, 9, 9),
            ])
            .unwrap();
        let inside: Vec<Rect<space::Image>> = out.iter().map(|p| p.area).collect();
        assert_eq!(at, 1);
        assert_eq!(inside, [Rect::at(0, 0, 4, 4), Rect::at(38, 28, 2, 2)]);
        assert!(s.read(&[]).unwrap().1.is_empty());
    }

    #[test]
    fn a_read_before_the_first_image_has_nothing() {
        let s = Setup::new();
        assert!(matches!(s.read(&whole()), Err(CaptureError::NoImage)));
    }

    #[test]
    fn an_image_that_cannot_be_locked_or_is_too_short_is_an_error() {
        let mut s = Setup::running();
        let locked = Picture {
            locks: false,
            ..Picture::new(SIZE, 0)
        };
        let mut short = Picture::new(SIZE, 0);
        short.bytes.truncate(100);
        for broken in [locked, short] {
            s.inbox.frame(s.stream.run, broken, Timestamp(2), None);
            assert!(s.next(SOON).is_some());
            assert!(matches!(s.read(&whole()), Err(CaptureError::Os(_))));
        }
    }

    #[test]
    fn an_image_being_read_outlives_the_next_frame() {
        let mut s = Setup::running();
        let held = s.inbox.drawn().unwrap();
        s.send(9, 2, None);
        assert!(s.next(SOON).is_some());
        assert_eq!(held.at, Timestamp(1));
        assert!(
            held.image
                .rows(&mut |r| assert_eq!(r.bytes[..4], [0, 0, 0, 255]))
        );
        assert_eq!(Arc::strong_count(&held.image), 1, "the inbox let it go");
    }
}

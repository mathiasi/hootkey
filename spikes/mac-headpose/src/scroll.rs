// SPDX-License-Identifier: GPL-3.0-or-later
//! `scroll`: does scrolling by tilting the head feel good? While right Command
//! is held, the tilt since it went down sets the speed. With J or K pressed
//! as well, those scroll at a steady speed instead, to compare with. Both
//! scroll what is under the mouse, through the same events.
//!
//! With `--unseen yes` it tries itself instead: drawn heads, pretended keys,
//! and a page of its own that is never shown. That takes no keyboard, posts
//! nothing and needs no permission.

use std::cell::RefCell;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use objc2::MainThreadOnly;
use objc2::rc::{Retained, autoreleasepool};
use objc2_app_kit::{
    NSBackingStoreType, NSEvent, NSPanel, NSScrollView, NSView, NSWindowStyleMask,
};
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::{CGEvent, CGEventFlags, CGEventTapLocation, CGScrollEventUnit};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use serde_json::{Value, json};

use crate::cost::{Qos, busy_hz, set_qos};
use crate::keys::{COMMAND, COMMAND_BIT, ESC, Held, J, K, RIGHT_COMMAND, SHIFT, What};
use crate::live::{Source, beep, median};
use crate::log::{now_ns, r2};
use crate::probe::Opts;
use crate::stage::on_main;
use crate::tap::{self, Shared};
use crate::tilt::{Mover, Tilt};
use crate::vision::{Reader, Way};

/// As often as both displays draw.
const TICK: Duration = Duration::from_nanos(16_666_667);
/// J's and K's speed, points a second, and how many times that with Shift.
const STEADY: f64 = 800.0;
const FAST: f64 = 3.0;
/// No frame for this long means that the camera has stopped.
const SILENCE: Duration = Duration::from_secs(3);
/// How long the Accessibility switch is waited for.
const PATIENCE: Duration = Duration::from_secs(600);
/// A hold that lasts longer, seconds, is taken for a key-up that was missed.
/// macOS can't be asked: in the first real trial it answered that the key was
/// up about half a second after the page began to move, and so cut every
/// hold off. Most likely because the scrolls posted here carry no modifiers.
const LONGEST: f64 = 120.0;

fn secs() -> f64 {
    now_ns() as f64 / 1e9
}

fn lock(t: &Mutex<Tilt>) -> MutexGuard<'_, Tilt> {
    t.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One time that something was held.
#[derive(Clone, Debug)]
struct Hold {
    tilt: bool,
    began: f64,
    /// From the tick that first saw it held to the first pixel, seconds: not
    /// from the key itself.
    first: Option<f64>,
    /// Points moved either way, and where that led.
    way: u64,
    net: i64,
    /// How often it turned round: overshooting shows here.
    turns: u32,
    most: f64,
    last: i32,
}

impl Hold {
    fn new(tilt: bool, began: f64) -> Self {
        Self {
            tilt,
            began,
            first: None,
            way: 0,
            net: 0,
            turns: 0,
            most: 0.0,
            last: 0,
        }
    }

    fn add(&mut self, now: f64, px: i32, want: f64) {
        self.first.get_or_insert(now - self.began);
        self.way += u64::from(px.unsigned_abs());
        self.net += i64::from(px);
        self.turns += u32::from(self.last.signum() * px.signum() < 0);
        self.last = px;
        self.most = self.most.max(want.abs());
    }

    fn line(&self, ended: f64) -> Value {
        json!({
            "way": if self.tilt { "tilt" } else { "keys" },
            "secs": r2(ended - self.began), "first_ms": self.first.map(|s| r2(s * 1000.0)),
            "points": self.way, "net": self.net, "turns": self.turns, "most": r2(self.most),
        })
    }
}

/// `px` points down the page, with no modifiers: the keys held for it would
/// make another gesture of it in some apps.
fn wheel(px: i32) -> Option<CFRetained<CGEvent>> {
    // The wheel's numbers are positive up the page, whatever "natural
    // scrolling" is set to.
    let e = CGEvent::new_scroll_wheel_event2(None, CGScrollEventUnit::Pixel, 1, -px, 0, 0)?;
    CGEvent::set_flags(Some(&e), CGEventFlags(0));
    Some(e)
}

/// A long page for the check, in a window that is never shown: outside one, a
/// scroll view doesn't move.
mod page {
    use super::*;

    const HIGH: f64 = 200_000.0;

    thread_local! {
        static PAGE: RefCell<Option<(Retained<NSPanel>, Retained<NSScrollView>)>> =
            const { RefCell::new(None) };
    }

    pub fn build() -> Result<(), String> {
        on_main(|mtm| {
            let rect = |h| NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(400.0, h));
            let view = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), rect(400.0));
            let text = NSView::initWithFrame(NSView::alloc(mtm), rect(HIGH));
            view.setHasVerticalScroller(true);
            view.setDocumentView(Some(&text));
            let window = NSPanel::initWithContentRect_styleMask_backing_defer(
                NSPanel::alloc(mtm),
                rect(400.0),
                NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
                NSBackingStoreType::Buffered,
                false,
            );
            // SAFETY: kept in a Retained, so closing must not free it.
            unsafe { window.setReleasedWhenClosed(false) };
            window.setContentView(Some(&view));
            text.scrollPoint(NSPoint::new(0.0, HIGH / 2.0));
            PAGE.set(Some((window, view)));
        })
    }

    pub fn scroll(px: i32) -> Result<(), String> {
        on_main(move |_| {
            PAGE.with_borrow(|p| {
                let event = wheel(px).and_then(|e| NSEvent::eventWithCGEvent(&e));
                if let (Some((_, p)), Some(e)) = (p, event) {
                    p.scrollWheel(&e);
                }
            });
        })
    }

    /// How far down the page it is. AppKit counts from the page's foot.
    pub fn at() -> Result<f64, String> {
        on_main(|_| {
            PAGE.with_borrow(|p| {
                p.as_ref()
                    .map_or(f64::NAN, |(_, p)| HIGH - p.contentView().bounds().origin.y)
            })
        })
    }
}

/// Scrolls while something is held, until `done`.
fn scroller(shared: &Shared, tilt: &Mutex<Tilt>, unseen: bool, holds: &mpsc::Sender<Value>) {
    set_qos(Qos::Interactive);
    let mut mover = Mover::default();
    let mut hold: Option<Hold> = None;
    let (mut next, mut last) = (Instant::now(), secs());
    while !shared.done.load(Ordering::Relaxed) {
        next += TICK;
        let wait = next.saturating_duration_since(Instant::now());
        if wait.is_zero() {
            // Late: go on from here, with no burst to catch up.
            next = Instant::now();
        }
        thread::sleep(wait);
        let now = secs();
        let dt = (now - last).clamp(0.0, 0.1);
        last = now;
        let held = shared.keys().held();

        let on = match held {
            Held::Nothing => None,
            Held::Tilt => Some(true),
            Held::Keys { .. } => Some(false),
        };
        if hold.as_ref().map(|h| h.tilt) != on {
            if let Some(h) = hold.take() {
                let _ = holds.send(h.line(now));
            }
            mover.stop();
            lock(tilt).release();
            if on == Some(true) {
                lock(tilt).press(now);
            }
            hold = on.map(|t| Hold::new(t, now));
        }
        let want = match held {
            Held::Nothing => continue,
            Held::Tilt => lock(tilt).want(now),
            Held::Keys { down, fast } => {
                let speed = if fast { STEADY * FAST } else { STEADY };
                if down { speed } else { -speed }
            }
        };
        let px = mover.step(want, dt);
        if px != 0 {
            if unseen {
                let _ = page::scroll(px);
            } else if let Some(e) = wheel(px) {
                CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&e));
            }
            if let Some(h) = &mut hold {
                h.add(now, px, want);
            }
        }
        // With a password field in front, the tap gets no key-up either.
        let long = hold.as_ref().is_some_and(|h| now - h.began > LONGEST);
        if long || (!unseen && tap::secure_input()) {
            shared.keys().forget();
        }
    }
    if let Some(h) = hold {
        let _ = holds.send(h.line(secs()));
    }
}

/// A stretch of the check: keys, where the head then looks, and how far the
/// page should move meanwhile, down being positive.
struct Part {
    name: &'static str,
    secs: f64,
    keys: &'static [(What, u16, u64)],
    pitch: f64,
    from: f64,
    to: f64,
}

const R_COMMAND: u64 = COMMAND_BIT | COMMAND;

const fn part(
    name: &'static str,
    secs: f64,
    keys: &'static [(What, u16, u64)],
    pitch: f64,
    [from, to]: [f64; 2],
) -> Part {
    Part {
        name,
        secs,
        keys,
        pitch,
        from,
        to,
    }
}

const FAR: f64 = 50_000.0;
const PARTS: [Part; 15] = {
    use What::{Down, Modifiers, Up};
    [
        part("nothing held", 1.5, &[], 0.0, [0.0, 0.0]),
        part("nothing held, head down", 1.5, &[], -12.0, [0.0, 0.0]),
        part("head back", 1.5, &[], 0.0, [0.0, 0.0]),
        part(
            "Command, head still",
            1.5,
            &[(Modifiers, RIGHT_COMMAND, R_COMMAND)],
            0.0,
            [-10.0, 10.0],
        ),
        part("head down", 2.0, &[], -12.0, [100.0, FAR]),
        part("head coming back", 1.0, &[], 0.0, [-100.0, FAR]),
        part("head back", 1.0, &[], 0.0, [-10.0, 10.0]),
        part(
            "Command up, head down again",
            1.5,
            &[(Modifiers, RIGHT_COMMAND, 0)],
            -12.0,
            [-10.0, 10.0],
        ),
        // From there, since the drawing reads only half of a tilt above level.
        part(
            "Command, head down and still",
            1.0,
            &[(Modifiers, RIGHT_COMMAND, R_COMMAND)],
            -12.0,
            [-10.0, 10.0],
        ),
        part("head up", 2.0, &[], 0.0, [-FAR, -100.0]),
        part(
            "Command up, head still up",
            1.0,
            &[(Modifiers, RIGHT_COMMAND, 0)],
            0.0,
            [-60.0, 0.0],
        ),
        part(
            "Command and J",
            1.0,
            &[(Modifiers, RIGHT_COMMAND, R_COMMAND), (Down, J, R_COMMAND)],
            0.0,
            [600.0, 1000.0],
        ),
        part(
            "J up, Command held, head down",
            1.5,
            &[(Up, J, R_COMMAND)],
            -12.0,
            [-10.0, 60.0],
        ),
        part(
            "Command, Shift and K",
            1.0,
            &[
                (Modifiers, 56, R_COMMAND | SHIFT),
                (Down, K, R_COMMAND | SHIFT),
            ],
            0.0,
            [-3000.0, -1800.0],
        ),
        part(
            "all up, then Command and Esc",
            1.0,
            &[
                (Up, K, R_COMMAND | SHIFT),
                (Modifiers, RIGHT_COMMAND, 0),
                (Modifiers, RIGHT_COMMAND, R_COMMAND),
                (Down, ESC, R_COMMAND),
            ],
            0.0,
            [-60.0, 60.0],
        ),
    ]
};

/// Where the check is in [`PARTS`].
struct Check {
    now: usize,
    until: Instant,
    from: f64,
    wrong: usize,
}

impl Check {
    fn begin(now: usize, shared: &Shared, src: &mut Source) -> Result<(Instant, f64), String> {
        let p = &PARTS[now];
        // The drawing takes a moment, in which nothing should change.
        src.turn(0.0, p.pitch)?;
        let from = page::at()?;
        for (what, code, flags) in p.keys {
            shared.keys().on(*what, *code, *flags);
        }
        Ok((Instant::now() + Duration::from_secs_f64(p.secs), from))
    }

    fn new(shared: &Shared, src: &mut Source) -> Result<Self, String> {
        let (until, from) = Self::begin(0, shared, src)?;
        Ok(Self {
            now: 0,
            until,
            from,
            wrong: 0,
        })
    }

    /// Goes on to the next part when it's time. False after the last.
    fn step(&mut self, shared: &Shared, src: &mut Source) -> Result<bool, String> {
        if Instant::now() < self.until {
            return Ok(true);
        }
        let p = &PARTS[self.now];
        let went = page::at()? - self.from;
        let fine = (p.from..=p.to).contains(&went);
        self.wrong += usize::from(!fine);
        println!(
            "{} {}: {went:.0} points, wanted {:.0} to {:.0}",
            if fine { "ok   " } else { "WRONG" },
            p.name,
            p.from,
            p.to
        );
        self.now += 1;
        if self.now == PARTS.len() {
            return Ok(false);
        }
        (self.until, self.from) = Self::begin(self.now, shared, src)?;
        Ok(true)
    }
}

/// What the holds of one way came to, for someone to read.
fn sum(holds: &[Value], way: &str, name: &str) {
    let mine: Vec<_> = holds.iter().filter(|h| h["way"] == way).collect();
    let all = |k: &str| mine.iter().filter_map(|h| h[k].as_f64()).sum::<f64>();
    let most = mine.iter().filter_map(|h| h["most"].as_f64());
    println!(
        "{name}: {} holds, {:.0} s, {:.0} points, turned round {} times, at most {:.0} points a second",
        mine.len(),
        all("secs"),
        all("points"),
        all("turns"),
        most.fold(0.0, f64::max)
    );
}

pub fn scroll(o: &Opts) -> Result<(), String> {
    if o.unseen && o.camera != "drawn" {
        return Err("--unseen yes goes with --camera drawn".into());
    }
    if !o.unseen && !tap::ask(PATIENCE)? {
        println!("switched on");
        return Ok(());
    }
    let mut log = o.log()?;
    let hz = busy_hz();
    let mut reader = Reader::new(hz, Way::FOUND)?;
    let mut src = Source::start(o, &mut log)?;
    log.put(
        "scroll",
        json!({
            "fps": o.want.fps, "dead": o.curve.dead, "full": o.curve.full, "most": o.curve.most,
            "steady": STEADY, "drawn": o.camera == "drawn",
        }),
    )?;

    let shared = Arc::new(Shared::default());
    let tilt = Arc::new(Mutex::new(Tilt::new(o.curve)));
    let (sender, done) = mpsc::channel();
    let mut check = None;
    let mut threads = Vec::new();
    tap::end_on_sigterm();
    if o.unseen {
        page::build()?;
        check = Some(Check::new(&shared, &mut src)?);
    } else {
        threads.push(tap::start(shared.clone())?);
    }
    threads.push({
        let (shared, tilt, unseen) = (shared.clone(), tilt.clone(), o.unseen);
        thread::spawn(move || scroller(&shared, &tilt, unseen, &sender))
    });

    let began = Instant::now();
    let (mut last, mut ready, mut heard) = (Instant::now(), false, false);
    let (mut ages, mut with_pose) = (Vec::new(), 0u32);
    let mut holds = Vec::new();
    let mut read = || -> Result<&'static str, String> {
        loop {
            while let Ok(h) = done.try_recv() {
                log.put("hold", h.clone())?;
                holds.push(h);
            }
            if tap::told_to_end() {
                return Ok("it was told to");
            } else if let Some(c) = &mut check {
                if !c.step(&shared, &mut src)? {
                    return Ok("the check is through");
                }
            } else if shared.keys().quit() {
                return Ok("right Command and Esc");
            } else if began.elapsed() >= Duration::from_secs(o.secs) {
                return Ok("the time is up");
            }
            if !heard && shared.heard.load(Ordering::Relaxed) {
                heard = true;
                log.say("heard", "the first key came through", json!({}))?;
            }
            // Short waits, so that Esc is seen.
            let shot = autoreleasepool(|_| src.next(Duration::from_millis(30)))?;
            let Some(shot) = shot else {
                if last.elapsed() > SILENCE {
                    return Err("the camera sends no more frames".into());
                }
                continue;
            };
            last = Instant::now();
            let pose = reader.read(&shot.buf)?.points.and_then(|p| p.pose);
            let pitch = pose.map(|p| p.angles().pitch);
            let (now, taken) = (secs(), shot.taken as f64 / 1e9);
            ages.push((now - taken) * 1000.0);
            with_pose += u32::from(pitch.is_some());
            let (down, want) = {
                let mut t = lock(&tilt);
                t.frame(taken, pitch);
                (t.down(now), t.want(now))
            };
            log.put(
                "f",
                json!({
                    "age_ms": r2((now - taken) * 1000.0), "pitch": pitch.map(r2),
                    "down": down.map(r2), "want": r2(want),
                }),
            )?;
            if !ready && pitch.is_some() {
                ready = true;
                log.say("ready", "a face is found", json!({}))?;
                if !o.unseen {
                    beep("Tink");
                }
            }
        }
    };
    let ended = read();
    shared.done.store(true, Ordering::Relaxed);
    for t in threads {
        let _ = t.join();
    }
    for h in done.try_iter() {
        log.put("hold", h.clone())?;
        holds.push(h);
    }
    let camera = src.close(&mut log)?;
    let why = ended?;

    println!(
        "ended: {why}. {} frames, {with_pose} with a face, {:.0} ms old when read; camera {camera}",
        ages.len(),
        median(ages.clone())
    );
    sum(&holds, "tilt", "Head tilt");
    sum(&holds, "keys", "J and K");
    if let Some(c) = check {
        if tap::told_to_end() {
            return Err("the check was stopped before its end".into());
        }
        let (quit, wrong) = (shared.keys().quit(), c.wrong);
        println!(
            "{} Command and Esc ends it",
            if quit { "ok   " } else { "WRONG" }
        );
        if wrong > 0 || !quit {
            return Err(format!("{} of the check's parts went wrong", wrong.max(1)));
        }
    }
    Ok(())
}

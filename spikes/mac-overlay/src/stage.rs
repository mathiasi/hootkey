// SPDX-License-Identifier: GPL-3.0-or-later
//! The panels, one per display, on the main thread, and how other threads
//! reach them.

use std::cell::RefCell;
use std::sync::mpsc::{self, Receiver, Sender};

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSPanel, NSScreen, NSScreenSaverWindowLevel, NSView, NSWindow,
    NSWindowAnimationBehavior, NSWindowCollectionBehavior, NSWindowStyleMask, NSWorkspace,
};
use objc2_foundation::{NSNumber, NSPoint, NSString};
use objc2_quartz_core::{CALayer, CATransaction};

use crate::clock;
use crate::hints::{self, Hint};
use crate::layers::Layers;
use crate::metal::Metal;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Layers,
    Metal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// On screen all the time, empty between shows.
    Always,
    /// Ordered in to show, and out to hide.
    Order,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Layers => "layers",
            Self::Metal => "metal",
        }
    }
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::Order => "order",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Display {
    pub id: u32,
    pub name: String,
    /// In points.
    pub w: f64,
    pub h: f64,
    /// The part that the menu bar and the Dock leave, from the bottom left.
    pub dock_h: f64,
    pub scale: f64,
    pub hz: isize,
}

enum Renderer {
    Layers(Layers),
    Metal(Metal),
}

struct Panel {
    display: Display,
    window: Retained<NSPanel>,
    renderer: Renderer,
}

pub struct Stage {
    mode: Mode,
    panels: Vec<Panel>,
    presented: Receiver<(usize, u64, u64)>,
}

thread_local! {
    static STAGE: RefCell<Option<Stage>> = const { RefCell::new(None) };
}

/// Runs `f` on the main thread and waits for it.
pub fn on_main<R: Send + 'static>(
    f: impl FnOnce(MainThreadMarker) -> R + Send + 'static,
) -> Result<R, String> {
    let (sender, receiver) = mpsc::channel();
    DispatchQueue::main().exec_async(move || {
        if let Some(mtm) = MainThreadMarker::new() {
            let _ = sender.send(f(mtm));
        }
    });
    receiver
        .recv()
        .map_err(|_| "the main thread is gone".into())
}

/// Runs `f` on the stage, on the main thread.
pub fn with<R: Send + 'static>(
    f: impl FnOnce(&mut Stage, MainThreadMarker) -> R + Send + 'static,
) -> Result<R, String> {
    on_main(move |mtm| STAGE.with_borrow_mut(|s| s.as_mut().map(|s| f(s, mtm))))?
        .ok_or("no stage".into())
}

/// Builds the panels for what is connected now, instead of any before.
pub fn build(kind: Kind, mode: Mode, most: usize) -> Result<Vec<Display>, String> {
    build_with(kind, mode, most, Extra::default())
}

/// Things to try that might shorten the way to the screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Extra {
    /// Something always animates, so that the display never goes idle.
    pub hot: bool,
    /// Metal presents without waiting for the display.
    pub unsynced: bool,
}

/// What a panel is made as.
#[derive(Clone, Copy, Debug)]
struct Make {
    kind: Kind,
    mode: Mode,
    most: usize,
    extra: Extra,
}

pub fn build_with(
    kind: Kind,
    mode: Mode,
    most: usize,
    extra: Extra,
) -> Result<Vec<Display>, String> {
    let make = Make {
        kind,
        mode,
        most,
        extra,
    };
    on_main(move |mtm| {
        STAGE.with_borrow_mut(|stage| {
            if let Some(old) = stage.take() {
                for p in &old.panels {
                    p.window.orderOut(None);
                }
            }
            let (sender, presented) = mpsc::channel();
            let mut panels = Vec::new();
            for (i, screen) in NSScreen::screens(mtm).iter().enumerate() {
                panels.push(panel(i, &screen, make, sender.clone(), mtm)?);
            }
            let displays = panels.iter().map(|p| p.display.clone()).collect();
            *stage = Some(Stage {
                mode,
                panels,
                presented,
            });
            Ok(displays)
        })
    })?
}

fn display(screen: &NSScreen) -> Display {
    let key = NSString::from_str("NSScreenNumber");
    let id = screen
        .deviceDescription()
        .objectForKey(&key)
        .and_then(|n| n.downcast::<NSNumber>().ok())
        .map_or(0, |n| n.as_u32());
    let (frame, visible) = (screen.frame(), screen.visibleFrame());
    Display {
        id,
        name: screen.localizedName().to_string(),
        w: frame.size.width,
        h: frame.size.height,
        dock_h: visible.origin.y - frame.origin.y,
        scale: screen.backingScaleFactor(),
        hz: screen.maximumFramesPerSecond(),
    }
}

fn panel(
    index: usize,
    screen: &NSScreen,
    make: Make,
    presented: Sender<(usize, u64, u64)>,
    mtm: MainThreadMarker,
) -> Result<Panel, String> {
    let Make {
        kind,
        mode,
        most,
        extra,
    } = make;
    let display = display(screen);
    let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
    let window = NSPanel::initWithContentRect_styleMask_backing_defer(
        NSPanel::alloc(mtm),
        screen.frame(),
        style,
        NSBackingStoreType::Buffered,
        false,
    );
    // SAFETY: the panel is kept in a Retained, so closing must not free it.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setLevel(NSScreenSaverWindowLevel);
    window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::IgnoresCycle,
    );
    window.setAnimationBehavior(NSWindowAnimationBehavior::None);
    window.setIgnoresMouseEvents(true);
    window.setOpaque(false);
    window.setBackgroundColor(Some(&NSColor::clearColor()));
    window.setHasShadow(false);
    window.setHidesOnDeactivate(false);

    let glyphs = hints::glyphs(display.scale);
    let size = (display.w, display.h);
    let renderer = match kind {
        Kind::Layers => Renderer::Layers(Layers::new(
            display.w,
            display.h,
            display.scale,
            most,
            &glyphs,
        )),
        Kind::Metal => Renderer::Metal(Metal::new(
            index,
            size,
            display.scale,
            most,
            &glyphs,
            presented,
            extra.unsynced,
        )?),
    };
    let layer: &CALayer = match &renderer {
        Renderer::Layers(l) => l.root(),
        Renderer::Metal(m) => m.layer(),
    };
    if extra.hot {
        layer.addSublayer(&crate::layers::busy(display.w));
    }
    let view = NSView::initWithFrame(NSView::alloc(mtm), screen.frame());
    // The layer first, so that the view hosts it and never draws.
    view.setLayer(Some(layer));
    view.setWantsLayer(true);
    window.setContentView(Some(&view));
    window.setFrame_display(screen.frame(), true);
    if mode == Mode::Always {
        window.orderFrontRegardless();
    }
    Ok(Panel {
        display,
        window,
        renderer,
    })
}

#[derive(Clone, Debug)]
pub struct Shown {
    /// When the main thread got to it.
    pub started: u64,
    /// Per display, when its frame had been handed over.
    pub t1: Vec<u64>,
    /// The app in front, which must not change.
    pub front: i32,
}

pub fn front() -> i32 {
    NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .map_or(0, |a| a.processIdentifier())
}

impl Stage {
    /// Shows `hints[i]` on display `i`, with the marker at `markers[i]`.
    pub fn show(
        &mut self,
        hints: &[Vec<Hint>],
        markers: &[(f64, f64)],
        color: usize,
        trigger: u64,
    ) -> Shown {
        let started = clock::now();
        let mut t1 = Vec::new();
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        for ((p, h), m) in self.panels.iter_mut().zip(hints).zip(markers) {
            match &mut p.renderer {
                Renderer::Layers(l) => l.show(h, *m, color),
                Renderer::Metal(r) => r.show(h, *m, color, trigger),
            }
            if self.mode == Mode::Order {
                p.window.orderFrontRegardless();
            }
            t1.push(clock::now());
        }
        CATransaction::commit();
        // Now, not when the run loop next turns.
        CATransaction::flush();
        let flushed = clock::now();
        for (p, t) in self.panels.iter().zip(&mut t1) {
            // Metal hands its frame over itself, unless the panel was only
            // ordered in by the transaction.
            if matches!(p.renderer, Renderer::Layers(_)) || self.mode == Mode::Order {
                *t = flushed;
            }
        }
        Shown {
            started,
            t1,
            front: front(),
        }
    }

    pub fn hide(&mut self) -> i32 {
        let front = front();
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        for p in &mut self.panels {
            match &mut p.renderer {
                Renderer::Layers(l) => l.hide(),
                Renderer::Metal(m) => m.hide(),
            }
            if self.mode == Mode::Order {
                p.window.orderOut(None);
            }
        }
        CATransaction::commit();
        CATransaction::flush();
        front
    }

    /// Display, trigger and time of each Metal frame that was presented.
    pub fn presented(&self) -> Vec<(usize, u64, u64)> {
        self.presented.try_iter().collect()
    }

    /// Whether a mouse click on the hint at the middle of each display would
    /// go to our panel.
    pub fn hits(&self, mtm: MainThreadMarker) -> Vec<bool> {
        self.panels
            .iter()
            .map(|p| {
                let f = p.window.frame();
                let at = NSPoint {
                    x: f.origin.x + f.size.width / 2.0,
                    y: f.origin.y + f.size.height / 2.0,
                };
                NSWindow::windowNumberAtPoint_belowWindowWithWindowNumber(at, 0, mtm)
                    == p.window.windowNumber()
            })
            .collect()
    }

    pub fn take_mouse(&self, take: bool) {
        for p in &self.panels {
            p.window.setIgnoresMouseEvents(!take);
        }
    }
}

/// What is connected now.
pub fn displays() -> Result<Vec<Display>, String> {
    on_main(|mtm| NSScreen::screens(mtm).iter().map(|s| display(&s)).collect())
}

// SPDX-License-Identifier: GPL-3.0-or-later
//! Windows of our own: a text field that counts what reaches it, and faint
//! panels that note where clicks land. Everything here runs on the main
//! thread; other threads reach it through `on_main`.

use std::cell::RefCell;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSColor, NSEvent, NSPanel, NSResponder, NSScreen,
    NSScreenSaverWindowLevel, NSTextView, NSView, NSWindow, NSWindowStyleMask, NSWorkspace,
};
use objc2_foundation::{NSObjectProtocol, NSPoint, NSRect, NSSize};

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

pub fn front_pid() -> i32 {
    NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .map_or(0, |a| a.processIdentifier())
}

thread_local! {
    static TEXT: RefCell<Option<(Retained<NSWindow>, Retained<NSTextView>)>> =
        const { RefCell::new(None) };
    static TARGETS: RefCell<Vec<Retained<NSPanel>>> = const { RefCell::new(Vec::new()) };
}

/// Opens a window with an empty text view, in front and with the keyboard.
pub fn open_text(mtm: MainThreadMarker) {
    let frame = NSRect::new(NSPoint::new(200.0, 200.0), NSSize::new(480.0, 160.0));
    let style = NSWindowStyleMask::Titled;
    // SAFETY: a plain window; it is kept in TEXT, so closing must not free it.
    let window = unsafe {
        let w = NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            frame,
            style,
            NSBackingStoreType::Buffered,
            false,
        );
        w.setReleasedWhenClosed(false);
        w
    };
    let text = NSTextView::initWithFrame(NSTextView::alloc(mtm), frame);
    window.setContentView(Some(&text));
    let app = NSApplication::sharedApplication(mtm);
    #[allow(deprecated, reason = "the cooperative replacement may refuse")]
    app.activateIgnoringOtherApps(true);
    window.makeKeyAndOrderFront(None);
    window.makeFirstResponder(Some(&text));
    TEXT.with_borrow_mut(|t| *t = Some((window, text)));
}

/// Whether our text view has the keyboard: this app in front, its window
/// key, and the view the first responder.
pub fn text_has_keyboard(_mtm: MainThreadMarker) -> bool {
    let ours = front_pid() == std::process::id() as i32;
    TEXT.with_borrow(|t| {
        t.as_ref().is_some_and(|(w, v)| {
            let responder: Option<Retained<NSResponder>> = w.firstResponder();
            let view: &NSResponder = v;
            ours && w.isKeyWindow() && responder.is_some_and(|r| &*r == view)
        })
    })
}

/// How many characters reached the text view.
pub fn text_length(_mtm: MainThreadMarker) -> usize {
    TEXT.with_borrow(|t| t.as_ref().map_or(0, |(_, v)| v.string().length()))
}

pub fn close_text(_mtm: MainThreadMarker) {
    TEXT.with_borrow_mut(|t| {
        if let Some((w, _)) = t.take() {
            w.orderOut(None);
        }
    });
}

/// One mouse-down on a target.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Click {
    /// Where it landed, in the window server's points (top left at 0, 0).
    pub x: f64,
    pub y: f64,
    pub right: bool,
    /// The click count macOS gave it: 2 for a double click's second.
    pub count: isize,
    /// Its modifier flags (`NSEventModifierFlags`), device bits left out.
    pub flags: usize,
}

/// The mouse-downs the targets saw.
pub type Clicks = Arc<Mutex<Vec<Click>>>;

fn note(clicks: &Clicks, main_height: f64, event: &NSEvent, right: bool) {
    let at = NSEvent::mouseLocation();
    if let Ok(mut c) = clicks.lock() {
        c.push(Click {
            x: at.x,
            y: main_height - at.y,
            right,
            count: event.clickCount(),
            flags: event.modifierFlags().0 & 0xFFFF_0000,
        });
    }
}

struct TargetIvars {
    clicks: Clicks,
    /// The main display's height, to turn AppKit's y around.
    main_height: f64,
}

define_class!(
    // SAFETY: NSView has no subclassing requirements here, and Target
    // doesn't implement Drop.
    #[unsafe(super(NSView, NSResponder))]
    #[thread_kind = MainThreadOnly]
    #[ivars = TargetIvars]
    struct Target;

    // SAFETY: the protocol has no requirements.
    unsafe impl NSObjectProtocol for Target {}

    impl Target {
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let ivars = self.ivars();
            note(&ivars.clicks, ivars.main_height, event, false);
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            let ivars = self.ivars();
            note(&ivars.clicks, ivars.main_height, event, true);
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }
    }
);

/// A faint panel over every display, which notes where clicks land and
/// never activates.
pub fn open_targets(mtm: MainThreadMarker, clicks: Clicks) {
    let screens = NSScreen::screens(mtm);
    let main_height = screens.iter().next().map_or(0.0, |s| s.frame().size.height);
    let panels = screens
        .iter()
        .map(|screen| {
            let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
            let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
                NSPanel::alloc(mtm),
                screen.frame(),
                style,
                NSBackingStoreType::Buffered,
                false,
            );
            // SAFETY: kept in TARGETS, so closing must not free it.
            unsafe { panel.setReleasedWhenClosed(false) };
            panel.setLevel(NSScreenSaverWindowLevel);
            panel.setOpaque(false);
            panel.setBackgroundColor(Some(&NSColor::colorWithWhite_alpha(0.5, 0.06)));
            panel.setHasShadow(false);
            let view = Target::alloc(mtm).set_ivars(TargetIvars {
                clicks: clicks.clone(),
                main_height,
            });
            // SAFETY: NSView's initWithFrame: takes a plain rectangle.
            let view: Retained<Target> =
                unsafe { msg_send![super(view), initWithFrame: screen.frame()] };
            panel.setContentView(Some(&view));
            panel.setFrame_display(screen.frame(), true);
            panel.orderFrontRegardless();
            panel
        })
        .collect();
    TARGETS.with_borrow_mut(|t| *t = panels);
}

pub fn close_targets(_mtm: MainThreadMarker) {
    TARGETS.with_borrow_mut(|t| {
        for p in t.drain(..) {
            p.orderOut(None);
        }
    });
}

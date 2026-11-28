// SPDX-License-Identifier: GPL-3.0-or-later
//! The window that asks for Accessibility, from M3.md's first start: why
//! Hootkey needs it, and a button that has macOS list Hootkey under
//! Accessibility and opens that pane of System Settings. The app closes it
//! once Accessibility is on.

#![allow(
    unsafe_code,
    reason = "a class for the buttons' actions, and AppKit's window calls"
)]

use objc2::rc::Retained;
use objc2::runtime::NSObject;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSButton, NSFont, NSTextField, NSView, NSWindow,
    NSWindowStyleMask, NSWorkspace,
};
use objc2_foundation::{NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, NSURL};

/// Privacy & Security, Accessibility, in System Settings.
const PANE: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";

pub const TITLE: &str = "Hootkey needs Accessibility";
pub const WHY: &str = "Hootkey uses it to see the hotkey and the label keys you type after \
    it, to find where buttons and links are, and to click them. It never reads their text, \
    or anything else you type.";
pub const HOW: &str = "Switch Hootkey on under Privacy & Security, Accessibility. Hints start \
    as soon as you do, without a restart.";

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and Target doesn't
    // implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    struct Target;

    // SAFETY: the protocol has no requirements.
    unsafe impl NSObjectProtocol for Target {}

    impl Target {
        #[unsafe(method(openSettings:))]
        fn open_settings(&self, _sender: Option<&NSView>) {
            open_settings();
        }

        #[unsafe(method(later:))]
        fn later(&self, sender: Option<&NSView>) {
            if let Some(window) = sender.and_then(NSView::window) {
                window.orderOut(None);
            }
        }
    }
);

impl Target {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: NSObject's init, on an object just allocated.
        unsafe { msg_send![super(this), init] }
    }
}

/// Has macOS list Hootkey under Accessibility, then opens that pane.
fn open_settings() {
    let trusted = hootkey_input::mac::ask_for_accessibility();
    tracing::info!(trusted, "asked macOS to list Hootkey under Accessibility");
    let opened = NSURL::URLWithString(&NSString::from_str(PANE))
        .is_some_and(|url| NSWorkspace::sharedWorkspace().openURL(&url));
    if !opened {
        tracing::warn!("couldn't open System Settings");
    }
}

pub struct AccessWindow {
    window: Retained<NSWindow>,
    // The buttons don't keep their target.
    _target: Retained<Target>,
}

impl std::fmt::Debug for AccessWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccessWindow").finish_non_exhaustive()
    }
}

const WIDTH: f64 = 480.0;
const PAD: f64 = 20.0;

fn rect(x: f64, y: f64, width: f64, height: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
}

impl AccessWindow {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let target = Target::new(mtm);
        // From the bottom up, as AppKit counts.
        let buttons_y = PAD;
        let how_y = buttons_y + 32.0 + 16.0;
        let why_y = how_y + 40.0 + 8.0;
        let title_y = why_y + 64.0 + 12.0;
        let height = title_y + 20.0 + PAD;

        let style = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable;
        // SAFETY: a plain window. It is kept here, so closing must not
        // free it.
        let window = unsafe {
            let w = NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect(0.0, 0.0, WIDTH, height),
                style,
                NSBackingStoreType::Buffered,
                false,
            );
            w.setReleasedWhenClosed(false);
            w
        };
        window.setTitle(&NSString::from_str("Hootkey"));

        let text_width = WIDTH - 2.0 * PAD;
        let title = NSTextField::labelWithString(&NSString::from_str(TITLE), mtm);
        title.setFont(Some(&NSFont::boldSystemFontOfSize(15.0)));
        title.setFrame(rect(PAD, title_y, text_width, 20.0));
        let why = NSTextField::wrappingLabelWithString(&NSString::from_str(WHY), mtm);
        why.setFrame(rect(PAD, why_y, text_width, 64.0));
        let how = NSTextField::wrappingLabelWithString(&NSString::from_str(HOW), mtm);
        how.setFrame(rect(PAD, how_y, text_width, 40.0));

        // SAFETY: the target outlives the buttons, and has both actions,
        // which take the sender.
        let (open, later) = unsafe {
            (
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str("Open System Settings"),
                    Some(&target),
                    Some(sel!(openSettings:)),
                    mtm,
                ),
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str("Later"),
                    Some(&target),
                    Some(sel!(later:)),
                    mtm,
                ),
            )
        };
        open.setKeyEquivalent(&NSString::from_str("\r"));
        later.setKeyEquivalent(&NSString::from_str("\u{1b}"));
        let open_width = 190.0;
        let later_width = 90.0;
        let open_x = WIDTH - PAD - open_width;
        open.setFrame(rect(open_x, buttons_y, open_width, 32.0));
        later.setFrame(rect(
            open_x - 10.0 - later_width,
            buttons_y,
            later_width,
            32.0,
        ));

        if let Some(content) = window.contentView() {
            for view in [&*title, &*why, &*how] {
                content.addSubview(view);
            }
            content.addSubview(&open);
            content.addSubview(&later);
        }
        window.center();
        Self {
            window,
            _target: target,
        }
    }

    /// In front, with the keyboard, so Return opens System Settings.
    pub fn show(&self, mtm: MainThreadMarker) {
        let app = NSApplication::sharedApplication(mtm);
        #[allow(deprecated, reason = "the cooperative replacement may refuse")]
        app.activateIgnoringOtherApps(true);
        self.window.makeKeyAndOrderFront(None);
    }

    pub fn hide(&self) {
        self.window.orderOut(None);
    }
}

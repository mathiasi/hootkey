// SPDX-License-Identifier: GPL-3.0-or-later
//! The window that asks for permissions: Accessibility, which Hootkey can't
//! do without (M3.md, first start), and Screen Recording for vision, as
//! optional and only once ([`super::recording`]). Each has a part that says
//! why, and a button that asks macOS, which may list Hootkey there, and
//! opens that pane of System Settings. The app takes a part out once its permission is
//! on, and closes the window with the last one.

#![allow(
    unsafe_code,
    reason = "a class for the buttons' actions, and AppKit's window calls"
)]

use objc2::rc::Retained;
use objc2::runtime::{NSObject, ProtocolObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSButton, NSFont, NSTextField, NSView, NSWindow,
    NSWindowDelegate, NSWindowStyleMask, NSWorkspace,
};
use objc2_foundation::{
    NSNotification, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, NSURL,
};

use super::recording::Asks;

/// One permission's part of the window.
struct Part {
    title: &'static str,
    why: &'static str,
    how: &'static str,
    /// The pane of System Settings, under Privacy & Security.
    pane: &'static str,
}

const ACCESSIBILITY: Part = Part {
    title: "Hootkey needs Accessibility",
    why: "Hootkey uses it to see the hotkey and the label keys you type after it, to find \
        where buttons and links are, and to click them. It never reads their text, or anything \
        else you type.",
    how: "Switch Hootkey on under Privacy & Security, Accessibility. Hints start as soon as you \
        do, without a restart.",
    pane: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
};

/// The same, where macOS can allow an app for some apps only: since 27.3.
/// Its list called Accessibility holds only apps that Apple chose. macOS
/// showed no question there, and the switch can't be turned on for an app
/// that is allowed some apps (D-hht88).
const WHOLE_MAC: Part = Part {
    title: "Hootkey needs to control your entire Mac",
    why: "Hootkey needs this to see the hotkey and the label keys you type after it, to find \
        where buttons and links are, and to click them. It never reads their text, or anything \
        else you type.",
    how: "Under Privacy & Security, System & App Protection Override, add Hootkey with the + button \
        and choose Override System Protections. Choosing single apps isn't enough: the hotkey then \
        does nothing. If Hootkey is listed for single apps, remove it first. Before macOS 27.3, \
        this was Accessibility. Hints start as soon as it's allowed, without a restart.",
    ..ACCESSIBILITY
};

const RECORDING: Part = Part {
    title: "Optional: Screen Recording, for more hints",
    why: "Some apps don't say where their buttons are. With Screen Recording, Hootkey finds them \
        by looking at the screen. The images stay in memory: they are never saved, and never \
        leave your Mac. macOS shows its recording indicator in the menu bar while Hootkey looks.",
    how: "Switch Hootkey on under Privacy & Security, Screen & System Audio Recording. If macOS \
        offers to quit and reopen it, you can choose Later. macOS then asks a second question, \
        whether Hootkey may “bypass the system private window picker”: choose Allow. It asks that \
        again about once a month. Hootkey never records sound.",
    pane: "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture",
};

impl Part {
    /// The parts that `asks` wants, from the top down. `some_apps` is whether
    /// macOS can allow Hootkey for some apps only.
    fn of(asks: Asks, some_apps: bool) -> Vec<(&'static Self, Sel)> {
        let allow = if some_apps {
            &WHOLE_MAC
        } else {
            &ACCESSIBILITY
        };
        let accessibility = asks
            .accessibility
            .then_some((allow, sel!(openAccessibility:)));
        let recording = asks.recording.then_some((&RECORDING, sel!(openRecording:)));
        accessibility.into_iter().chain(recording).collect()
    }
}

/// What the user did with the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// Wants Screen Recording: its button.
    Recording,
    /// Closed the window, by its button or otherwise.
    Closed,
}

struct Ivars {
    answered: Box<dyn Fn(Answer)>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and Target doesn't
    // implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Ivars]
    struct Target;

    // SAFETY: the protocol has no requirements.
    unsafe impl NSObjectProtocol for Target {}

    // SAFETY: the method has the protocol's signature.
    unsafe impl NSWindowDelegate for Target {
        #[unsafe(method(windowWillClose:))]
        fn will_close(&self, _: &NSNotification) {
            (self.ivars().answered)(Answer::Closed);
        }
    }

    impl Target {
        #[unsafe(method(openAccessibility:))]
        fn open_accessibility(&self, _sender: Option<&NSView>) {
            let trusted = hootkey_input::mac::ask_for_accessibility();
            tracing::info!(trusted, "asked macOS about Accessibility");
            // macOS may ask nothing and list nothing (D-hht88).
            open_pane(&ACCESSIBILITY);
        }

        #[unsafe(method(openRecording:))]
        fn open_recording(&self, _sender: Option<&NSView>) {
            let allowed = hootkey_capture::mac::ask();
            tracing::info!(allowed, "asked macOS to list Hootkey under Screen Recording");
            open_pane(&RECORDING);
            (self.ivars().answered)(Answer::Recording);
        }

        #[unsafe(method(later:))]
        fn later(&self, sender: Option<&NSView>) {
            if let Some(window) = sender.and_then(NSView::window) {
                window.close();
            }
        }
    }
);

impl Target {
    fn new(mtm: MainThreadMarker, answered: impl Fn(Answer) + 'static) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            answered: Box::new(answered),
        });
        // SAFETY: NSObject's init, on an object just allocated.
        unsafe { msg_send![super(this), init] }
    }
}

fn open_pane(part: &Part) {
    open_settings(part.pane);
}

/// The Camera pane of System Settings, under Privacy & Security, for the
/// menu's line once the camera was refused (M4 step 12).
const CAMERA_PANE: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_Camera";

/// Opens System Settings at Privacy & Security, Camera.
pub fn open_camera_settings() {
    open_settings(CAMERA_PANE);
}

fn open_settings(pane: &str) {
    let opened = NSURL::URLWithString(&NSString::from_str(pane))
        .is_some_and(|url| NSWorkspace::sharedWorkspace().openURL(&url));
    if !opened {
        tracing::warn!("couldn't open System Settings");
    }
}

pub struct AccessWindow {
    window: Retained<NSWindow>,
    /// The buttons and the window don't keep it.
    target: Retained<Target>,
}

impl std::fmt::Debug for AccessWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccessWindow").finish_non_exhaustive()
    }
}

const WIDTH: f64 = 480.0;
const PAD: f64 = 20.0;
const BUTTON: f64 = 32.0;

fn rect(x: f64, y: f64, width: f64, height: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
}

impl AccessWindow {
    /// `answered` is told what the user did, from inside AppKit's event
    /// handling; it should only queue it.
    pub fn new(mtm: MainThreadMarker, answered: impl Fn(Answer) + 'static) -> Self {
        let target = Target::new(mtm, answered);
        let style = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable;
        // SAFETY: a plain window. It is kept here, so closing must not
        // free it.
        let window = unsafe {
            let w = NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect(0.0, 0.0, WIDTH, WIDTH),
                style,
                NSBackingStoreType::Buffered,
                false,
            );
            w.setReleasedWhenClosed(false);
            w
        };
        window.setTitle(&NSString::from_str("Hootkey"));
        window.setDelegate(Some(ProtocolObject::from_ref(&*target)));
        Self { window, target }
    }

    fn button(
        &self,
        title: &str,
        action: Sel,
        key: &str,
        mtm: MainThreadMarker,
    ) -> Retained<NSButton> {
        // SAFETY: the target outlives the buttons, and has each action,
        // which takes the sender.
        let button = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str(title),
                Some(&self.target),
                Some(action),
                mtm,
            )
        };
        button.setKeyEquivalent(&NSString::from_str(key));
        button
    }

    /// The window's content for `asks`, from the bottom up, as AppKit
    /// counts. Texts get the height they need.
    fn content(&self, asks: Asks, mtm: MainThreadMarker) -> Retained<NSView> {
        let content = NSView::new(mtm);
        let text_width = WIDTH - 2.0 * PAD;
        let add = |view: &NSView, x: f64, y: f64, width: f64, height: f64| {
            view.setFrame(rect(x, y, width, height));
            content.addSubview(view);
        };
        let text = |text: &str, y: f64| {
            let label = NSTextField::wrappingLabelWithString(&NSString::from_str(text), mtm);
            let height = label
                .sizeThatFits(NSSize::new(text_width, f64::MAX))
                .height
                .ceil();
            add(&label, PAD, y, text_width, height);
            y + height
        };
        let parts = Part::of(asks, hootkey_input::mac::can_allow_some_apps());
        // Screen Recording alone is asked for once, so there is no later,
        // except from the menu.
        let no = if asks.accessibility {
            "Later"
        } else {
            "Not now"
        };
        let later = self.button(no, sel!(later:), "\u{1b}", mtm);
        let (open_width, later_width) = (190.0, 90.0);
        let open_x = WIDTH - PAD - open_width;
        let later_x = open_x - 10.0 - later_width;
        let mut y = PAD;
        for (i, (part, action)) in parts.iter().enumerate().rev() {
            // Return opens the first part's pane.
            let key = if i == 0 { "\r" } else { "" };
            let open = self.button("Open System Settings", *action, key, mtm);
            add(&open, open_x, y, open_width, BUTTON);
            if i + 1 == parts.len() {
                add(&later, later_x, y, later_width, BUTTON);
            }
            y = text(part.how, y + BUTTON + 14.0);
            y = text(part.why, y + 8.0);
            let title = NSTextField::labelWithString(&NSString::from_str(part.title), mtm);
            title.setFont(Some(&NSFont::boldSystemFontOfSize(15.0)));
            add(&title, PAD, y + 12.0, text_width, 20.0);
            y += 12.0 + 20.0 + if i == 0 { PAD } else { 1.5 * PAD };
        }
        content.setFrame(rect(0.0, 0.0, WIDTH, y));
        content
    }

    /// Asks for what is left, where the window is.
    pub fn update(&self, asks: Asks, mtm: MainThreadMarker) {
        let frame = self.window.frame();
        let top_left = NSPoint::new(frame.origin.x, frame.origin.y + frame.size.height);
        let content = self.content(asks, mtm);
        self.window.setContentSize(content.frame().size);
        self.window.setContentView(Some(&content));
        self.window.setFrameTopLeftPoint(top_left);
    }

    /// In front, with the keyboard, so Return opens System Settings.
    pub fn show(&self, asks: Asks, mtm: MainThreadMarker) {
        let shown = self.window.isVisible();
        self.update(asks, mtm);
        if !shown {
            self.window.center();
        }
        let app = NSApplication::sharedApplication(mtm);
        #[allow(deprecated, reason = "the cooperative replacement may refuse")]
        app.activateIgnoringOtherApps(true);
        self.window.makeKeyAndOrderFront(None);
    }

    /// Takes the window away without closing it, so it isn't an [`Answer`].
    pub fn hide(&self) {
        self.window.orderOut(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_has_the_parts_asked_for_accessibility_first() {
        let titles = |accessibility, recording| {
            let asks = Asks {
                accessibility,
                recording,
            };
            let parts = Part::of(asks, false);
            parts.iter().map(|(p, _)| p.title).collect::<Vec<_>>()
        };
        assert_eq!(titles(true, true), [ACCESSIBILITY.title, RECORDING.title]);
        assert_eq!(titles(true, false), [ACCESSIBILITY.title]);
        assert_eq!(titles(false, true), [RECORDING.title]);
        assert!(titles(false, false).is_empty());
    }

    /// Only macOS 27.3 and later have that way to the whole Mac, and that
    /// name for the list.
    #[test]
    fn the_whole_mac_is_asked_for_where_macos_can_allow_less() {
        let asks = Asks {
            accessibility: true,
            recording: false,
        };
        let part = |some_apps| Part::of(asks, some_apps)[0].0;
        let how = |some_apps| part(some_apps).how;
        for new in [
            "Override System Protections",
            "Protection Override",
            "remove it",
        ] {
            assert!(how(true).contains(new) && !how(false).contains(new));
        }
        assert!(how(false).contains("Accessibility"));
        assert!(!part(true).title.contains("Accessibility"));
        assert_eq!(WHOLE_MAC.pane, ACCESSIBILITY.pane);
    }
}

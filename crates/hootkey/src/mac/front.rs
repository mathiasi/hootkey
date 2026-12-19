// SPDX-License-Identifier: GPL-3.0-or-later
//! Another app or Space coming to the front (D-064). NSWorkspace posts
//! `NSWorkspaceDidActivateApplicationNotification` and
//! `NSWorkspaceActiveSpaceDidChangeNotification` on its own notification
//! centre. Hints up then sit on a screen that changed, so the app takes
//! them down.

#![allow(
    unsafe_code,
    reason = "a class to receive the notifications, and the notification centre's calls"
)]

use objc2::rc::Retained;
use objc2::runtime::NSObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSWorkspace, NSWorkspaceActiveSpaceDidChangeNotification,
    NSWorkspaceDidActivateApplicationNotification,
};
use objc2_foundation::{NSNotification, NSNotificationCenter, NSObjectProtocol};

use crate::invokes::Ending;

/// What came to the front.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Front {
    App,
    Space,
}

impl From<Front> for Ending {
    fn from(f: Front) -> Self {
        match f {
            Front::App => Self::App,
            Front::Space => Self::Space,
        }
    }
}

struct Ivars {
    on_change: fn(Front),
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and FrontObserver
    // doesn't implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Ivars]
    struct FrontObserver;

    // SAFETY: the protocol has no requirements.
    unsafe impl NSObjectProtocol for FrontObserver {}

    impl FrontObserver {
        #[unsafe(method(appActivated:))]
        fn app_activated(&self, _note: &NSNotification) {
            (self.ivars().on_change)(Front::App);
        }

        #[unsafe(method(spaceChanged:))]
        fn space_changed(&self, _note: &NSNotification) {
            (self.ivars().on_change)(Front::Space);
        }
    }
);

/// Calls `on_change` when another app or Space comes to the front, for as
/// long as it lives.
pub struct Watch {
    observer: Retained<FrontObserver>,
    center: Retained<NSNotificationCenter>,
}

impl std::fmt::Debug for Watch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Watch").finish_non_exhaustive()
    }
}

impl Watch {
    pub fn new(mtm: MainThreadMarker, on_change: fn(Front)) -> Self {
        let this = FrontObserver::alloc(mtm).set_ivars(Ivars { on_change });
        // SAFETY: NSObject's init, on an object just allocated.
        let observer: Retained<FrontObserver> = unsafe { msg_send![super(this), init] };
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        // SAFETY: the names are AppKit's constants, which live as long as the
        // process. The observer has the methods, which take the
        // notification, and `Drop` removes it before it is freed.
        unsafe {
            center.addObserver_selector_name_object(
                &observer,
                sel!(appActivated:),
                Some(NSWorkspaceDidActivateApplicationNotification),
                None,
            );
            center.addObserver_selector_name_object(
                &observer,
                sel!(spaceChanged:),
                Some(NSWorkspaceActiveSpaceDidChangeNotification),
                None,
            );
        }
        Self { observer, center }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: the observer added in `new`.
        unsafe { self.center.removeObserver(&self.observer) };
    }
}

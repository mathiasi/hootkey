// SPDX-License-Identifier: GPL-3.0-or-later
//! What AppKit tells the app about itself, with notifications on the default
//! centre, posted on the main thread.

#![allow(
    unsafe_code,
    reason = "a class to receive the notifications, their names, and the notification centre's calls"
)]

use objc2::rc::Retained;
use objc2::runtime::NSObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplicationDidChangeScreenParametersNotification, NSApplicationWillTerminateNotification,
};
use objc2_foundation::{
    NSNotification, NSNotificationCenter, NSNotificationName, NSObjectProtocol,
};

struct Ivars {
    on_posted: fn(),
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and Observer
    // doesn't implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Ivars]
    struct Observer;

    // SAFETY: the protocol has no requirements.
    unsafe impl NSObjectProtocol for Observer {}

    impl Observer {
        #[unsafe(method(posted:))]
        fn posted(&self, _note: &NSNotification) {
            (self.ivars().on_posted)();
        }
    }
);

/// Calls a function on the main thread each time a notification is posted,
/// before AppKit goes on, for as long as this lives. The function mustn't drop
/// it.
pub struct Watch {
    observer: Retained<Observer>,
}

impl std::fmt::Debug for Watch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Watch").finish_non_exhaustive()
    }
}

impl Watch {
    /// The displays changed.
    pub fn screens(mtm: MainThreadMarker, on_change: fn()) -> Self {
        // SAFETY: AppKit's constant, which lives as long as the process.
        let name = unsafe { NSApplicationDidChangeScreenParametersNotification };
        Self::new(mtm, name, on_change)
    }

    /// The app is being terminated: AppKit exits the process as soon as
    /// `on_end` returns, without ending the run loop.
    pub fn termination(mtm: MainThreadMarker, on_end: fn()) -> Self {
        // SAFETY: as above.
        let name = unsafe { NSApplicationWillTerminateNotification };
        Self::new(mtm, name, on_end)
    }

    fn new(mtm: MainThreadMarker, name: &'static NSNotificationName, on_posted: fn()) -> Self {
        let this = Observer::alloc(mtm).set_ivars(Ivars { on_posted });
        // SAFETY: NSObject's init, on an object just allocated.
        let observer: Retained<Observer> = unsafe { msg_send![super(this), init] };
        // SAFETY: the observer has the method, which takes the notification,
        // and `Drop` removes it before it is freed.
        unsafe {
            NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
                &observer,
                sel!(posted:),
                Some(name),
                None,
            );
        }
        Self { observer }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: the observer added in `new`.
        unsafe { NSNotificationCenter::defaultCenter().removeObserver(&self.observer) };
    }
}

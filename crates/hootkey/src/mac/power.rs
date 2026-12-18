// SPDX-License-Identifier: GPL-3.0-or-later
//! What vision's power rules need to hear from macOS (M3.md, the power
//! table): Low Power Mode, heat, a lock and the displays' sleep. Each comes
//! as a notification. [`now`] reads all four, at the start and once a minute,
//! in case one was missed.

#![allow(
    unsafe_code,
    reason = "a class to receive the notifications, and the notification centres' calls"
)]

use hootkey_a11y::mac::screen_locked;
use objc2::rc::Retained;
use objc2::runtime::NSObject;
use objc2::{AnyThread, DefinedClass, define_class, msg_send, sel};
use objc2_app_kit::{
    NSWorkspace, NSWorkspaceScreensDidSleepNotification, NSWorkspaceScreensDidWakeNotification,
};
use objc2_core_graphics::{CGDisplayIsAsleep, CGMainDisplayID};
use objc2_foundation::{
    NSDistributedNotificationCenter, NSNotification, NSNotificationCenter,
    NSNotificationSuspensionBehavior, NSObjectProtocol, NSProcessInfo,
    NSProcessInfoPowerStateDidChangeNotification, NSProcessInfoThermalState,
    NSProcessInfoThermalStateDidChangeNotification, NSString,
};

/// What macOS last said.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Power {
    pub low_power: bool,
    /// The thermal state is serious or critical.
    pub hot: bool,
    pub locked: bool,
    /// The displays sleep.
    pub asleep: bool,
}

impl Power {
    /// Nobody can see the desktop.
    pub fn away(self) -> bool {
        self.locked || self.asleep
    }

    /// With `change` taken in.
    pub fn after(self, change: Change) -> Self {
        match change {
            Change::LowPower(low_power) => Self { low_power, ..self },
            Change::Hot(hot) => Self { hot, ..self },
            Change::Locked(locked) => Self { locked, ..self },
            Change::Asleep(asleep) => Self { asleep, ..self },
        }
    }
}

/// What one notification said.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    LowPower(bool),
    Hot(bool),
    Locked(bool),
    Asleep(bool),
}

/// All four, read now.
pub fn now() -> Power {
    Power {
        low_power: low_power(),
        hot: hot(),
        locked: screen_locked(),
        asleep: CGDisplayIsAsleep(CGMainDisplayID()),
    }
}

fn low_power() -> bool {
    NSProcessInfo::processInfo().isLowPowerModeEnabled()
}

fn hot() -> bool {
    is_hot(NSProcessInfo::processInfo().thermalState())
}

/// Serious or critical: from serious on, macOS asks apps to do less (open
/// question 13).
fn is_hot(state: NSProcessInfoThermalState) -> bool {
    state.0 >= NSProcessInfoThermalState::Serious.0
}

struct Ivars {
    on_change: fn(Change),
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and PowerObserver
    // doesn't implement Drop.
    #[unsafe(super(NSObject))]
    #[ivars = Ivars]
    struct PowerObserver;

    // SAFETY: the protocol has no requirements.
    unsafe impl NSObjectProtocol for PowerObserver {}

    impl PowerObserver {
        #[unsafe(method(lowPowerChanged:))]
        fn low_power_changed(&self, _note: &NSNotification) {
            self.tell(Change::LowPower(low_power()));
        }

        #[unsafe(method(heatChanged:))]
        fn heat_changed(&self, _note: &NSNotification) {
            self.tell(Change::Hot(hot()));
        }

        #[unsafe(method(screenLocked:))]
        fn screen_locked(&self, _note: &NSNotification) {
            self.tell(Change::Locked(true));
        }

        #[unsafe(method(screenUnlocked:))]
        fn screen_unlocked(&self, _note: &NSNotification) {
            self.tell(Change::Locked(false));
        }

        #[unsafe(method(screensSlept:))]
        fn screens_slept(&self, _note: &NSNotification) {
            self.tell(Change::Asleep(true));
        }

        #[unsafe(method(screensWoke:))]
        fn screens_woke(&self, _note: &NSNotification) {
            self.tell(Change::Asleep(false));
        }
    }
);

impl PowerObserver {
    fn tell(&self, change: Change) {
        (self.ivars().on_change)(change);
    }
}

/// Calls `on_change` at each notification, for as long as it lives. The call
/// comes on any thread: macOS sends Low Power Mode's and the heat's from
/// threads of its own.
pub struct Watch {
    observer: Retained<PowerObserver>,
    centers: [Retained<NSNotificationCenter>; 3],
}

impl std::fmt::Debug for Watch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Watch").finish_non_exhaustive()
    }
}

impl Watch {
    pub fn new(on_change: fn(Change)) -> Self {
        // macOS only sends the heat's to a process that has read it before.
        let _ = hot();
        let this = PowerObserver::alloc().set_ivars(Ivars { on_change });
        // SAFETY: NSObject's init, on an object just allocated.
        let observer: Retained<PowerObserver> = unsafe { msg_send![super(this), init] };

        let process = NSNotificationCenter::defaultCenter();
        let workspace = NSWorkspace::sharedWorkspace().notificationCenter();
        // SAFETY: the names are constants of Foundation and AppKit, which
        // live as long as the process. The observer has the methods, which
        // take the notification, and `Drop` removes it before it is freed.
        unsafe {
            process.addObserver_selector_name_object(
                &observer,
                sel!(lowPowerChanged:),
                Some(NSProcessInfoPowerStateDidChangeNotification),
                None,
            );
            process.addObserver_selector_name_object(
                &observer,
                sel!(heatChanged:),
                Some(NSProcessInfoThermalStateDidChangeNotification),
                None,
            );
            workspace.addObserver_selector_name_object(
                &observer,
                sel!(screensSlept:),
                Some(NSWorkspaceScreensDidSleepNotification),
                None,
            );
            workspace.addObserver_selector_name_object(
                &observer,
                sel!(screensWoke:),
                Some(NSWorkspaceScreensDidWakeNotification),
                None,
            );
        }
        let session = NSDistributedNotificationCenter::defaultCenter();
        for (name, method) in [
            ("com.apple.screenIsLocked", sel!(screenLocked:)),
            ("com.apple.screenIsUnlocked", sel!(screenUnlocked:)),
        ] {
            // AppKit holds these back from an app that isn't active, which
            // Hootkey never is, unless they are asked for at once.
            // SAFETY: as above.
            unsafe {
                session.addObserver_selector_name_object_suspensionBehavior(
                    &observer,
                    method,
                    Some(&NSString::from_str(name)),
                    None,
                    NSNotificationSuspensionBehavior::DeliverImmediately,
                );
            }
        }
        Self {
            observer,
            centers: [process, workspace, session.into_super()],
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        for center in &self.centers {
            // SAFETY: the observer added in `new`.
            unsafe { center.removeObserver(&self.observer) };
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    /// Posted as macOS does, but only in this process. The lock's go straight
    /// to the observer: posted, every app would take the screen for locked.
    #[test]
    fn each_notification_says_what_changed_until_the_watch_ends() {
        static SEEN: Mutex<Vec<Change>> = Mutex::new(Vec::new());
        let seen = || std::mem::take(&mut *SEEN.lock().unwrap());
        let watch = Watch::new(|c| SEEN.lock().unwrap().push(c));
        let [process, workspace, _] = watch.centers.clone();
        let post_all = || {
            // SAFETY: constants of Foundation and AppKit, and no object.
            unsafe {
                process.postNotificationName_object(
                    NSProcessInfoPowerStateDidChangeNotification,
                    None,
                );
                process.postNotificationName_object(
                    NSProcessInfoThermalStateDidChangeNotification,
                    None,
                );
                workspace.postNotificationName_object(NSWorkspaceScreensDidSleepNotification, None);
                workspace.postNotificationName_object(NSWorkspaceScreensDidWakeNotification, None);
            }
        };
        post_all();
        let expected = [
            Change::LowPower(low_power()),
            Change::Hot(hot()),
            Change::Asleep(true),
            Change::Asleep(false),
        ];
        assert_eq!(seen(), expected);

        let name = NSString::from_str("lock");
        // SAFETY: no object. The observer's methods take a notification.
        unsafe {
            let note = NSNotification::notificationWithName_object(&name, None);
            let _: () = msg_send![&watch.observer, screenLocked: &*note];
            let _: () = msg_send![&watch.observer, screenUnlocked: &*note];
        }
        assert_eq!(seen(), [Change::Locked(true), Change::Locked(false)]);

        drop(watch);
        post_all();
        assert_eq!(seen(), []);
    }

    #[test]
    fn only_serious_heat_counts() {
        assert!(!is_hot(NSProcessInfoThermalState::Nominal));
        assert!(!is_hot(NSProcessInfoThermalState::Fair));
        assert!(is_hot(NSProcessInfoThermalState::Serious));
        assert!(is_hot(NSProcessInfoThermalState::Critical));
    }

    /// Display sleep locks too, and waking comes before the password.
    #[test]
    fn away_lasts_until_awake_and_unlocked() {
        let slept = Power::default()
            .after(Change::Asleep(true))
            .after(Change::Locked(true));
        assert!(slept.away());
        let woken = slept.after(Change::Asleep(false));
        assert!(woken.away(), "still locked");
        assert_eq!(woken.after(Change::Locked(false)), Power::default());
    }

    #[test]
    fn low_power_and_heat_are_not_away() {
        let p = Power::default()
            .after(Change::LowPower(true))
            .after(Change::Hot(true));
        assert!(p.low_power && p.hot && !p.away());
        assert_eq!(
            p.after(Change::LowPower(false)).after(Change::Hot(false)),
            Power::default()
        );
    }
}

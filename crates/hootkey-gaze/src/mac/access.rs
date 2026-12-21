// SPDX-License-Identifier: GPL-3.0-or-later
//! The Camera permission: whether Hootkey may use the camera, and asking
//! for it. macOS asks the user once, with the reason in the app's
//! Info.plist, and remembers the answer. Calibrating asks for it (M4 step
//! 11), and so does switching gaze on (step 12): from the menu, or with
//! `gaze = "on"` in the config, which asks as Hootkey starts or the config
//! is reloaded. Nothing else does (open question 9).
//!
//! macOS ends an app that asks without that reason
//! (`NSCameraUsageDescription`), so [`has_reason`] is looked at first: a bare
//! binary, or a bundle made without it, doesn't ask.
//!
//! Switching Camera off in System Settings doesn't stop a running app's
//! camera, and its permission still reads as allowed until it starts again
//! (Spike O).

#![allow(unsafe_code, reason = "AVFoundation's and Foundation's calls")]

use std::sync::{Mutex, PoisonError};

use block2::RcBlock;
use objc2::rc::autoreleasepool;
use objc2::runtime::Bool;
use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice};
use objc2_foundation::{NSBundle, ns_string};

use super::camera::video;
use crate::camera::CameraError;

/// What the user said about Hootkey and the camera.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CameraAccess {
    Allowed,
    /// Not asked yet: [`ask_for_camera`] shows macOS's dialog.
    NotAsked,
    /// Refused by the user. Only System Settings changes it; macOS doesn't
    /// ask again.
    Refused,
    /// Blocked by a profile or Screen Time, which the user may not be able
    /// to change.
    Restricted,
}

/// Whether Hootkey may use the camera. Doesn't ask.
pub fn camera_access() -> Result<CameraAccess, CameraError> {
    let video = video()?;
    let status = autoreleasepool(|_| {
        // SAFETY: asks with the media type the call is for.
        unsafe { AVCaptureDevice::authorizationStatusForMediaType(video) }
    });
    Ok(match status {
        AVAuthorizationStatus::Authorized => CameraAccess::Allowed,
        AVAuthorizationStatus::NotDetermined => CameraAccess::NotAsked,
        AVAuthorizationStatus::Restricted => CameraAccess::Restricted,
        _ => CameraAccess::Refused,
    })
}

/// Whether the app's Info.plist says why it wants the camera, which macOS
/// shows when it asks. Without it, macOS ends the app that asks.
pub fn has_reason() -> bool {
    autoreleasepool(|_| {
        NSBundle::mainBundle()
            .objectForInfoDictionaryKey(ns_string!("NSCameraUsageDescription"))
            .is_some()
    })
}

/// Why Hootkey can't ask without [`has_reason`].
pub const NO_REASON: &str =
    "this build of Hootkey gives no reason for the camera in its Info.plist, so macOS would end it";

/// Asks macOS for the camera, which shows its dialog if the user wasn't
/// asked yet, and calls `answered` with whether Hootkey may use it, on a
/// thread of the system's. Refused without the reason ([`has_reason`]),
/// with [`NO_REASON`], since macOS would end Hootkey.
pub fn ask_for_camera(answered: impl FnOnce(bool) + Send + 'static) -> Result<(), String> {
    if !has_reason() {
        return Err(NO_REASON.to_owned());
    }
    let video = video().map_err(|e| e.to_string())?;
    let answered = Mutex::new(Some(answered));
    let block = RcBlock::new(move |granted: Bool| {
        let once = answered
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(answered) = once {
            answered(granted.as_bool());
        }
    });
    autoreleasepool(|_| {
        // SAFETY: the media type the call is for, and a block that takes
        // the answer, which macOS copies and may call on any thread: it
        // holds only a lock round a closure that is Send.
        unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(video, &block) };
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_program_has_no_reason_and_doesnt_ask() {
        // Test programs are bare binaries, without an Info.plist.
        assert!(!has_reason());
        let asked = ask_for_camera(|_| panic!("not asked"));
        assert_eq!(asked, Err(NO_REASON.to_owned()));
        // Reading it asks nothing.
        assert!(camera_access().is_ok());
    }
}

// SPDX-License-Identifier: GPL-3.0-or-later
//! Spike O: the camera and the head's angles on the Mac (docs/plans/M4.md,
//! Part B, step 9). The camera and both candidates for the angles are here,
//! and so are the dots.
//!
//!   mac-headpose list
//!   mac-headpose times --log DIR [--rounds N] [CAMERA]
//!   mac-headpose watch --log DIR --commands FILE [CAMERA]
//!   mac-headpose live --log DIR [CAMERA]
//!   mac-headpose pass --log DIR [--postures sit,back,in] [--unseen yes] [CAMERA]
//!   mac-headpose look --log DIR
//!   mac-headpose cost --log DIR --name SETUP [--secs 60] [--camera-fps 30] [CAMERA]
//!   mac-headpose share --log DIR --commands FILE [CAMERA]
//!   mac-headpose sizes --log DIR [CAMERA]
//!   mac-headpose source --log DIR --commands FILE [CAMERA]
//!   mac-headpose scroll --log DIR [--secs 60] [--fps 5] [--dead 5] [--speed 2000] [--unseen yes] [CAMERA]
//!   mac-headpose idle --log DIR [--pixels nv12|native|nothing] [CAMERA]
//!   mac-headpose ways --log DIR [--rounds N] [--fps 5]
//!   mac-headpose bench
//!
//! CAMERA is [--camera NAME|built-in] [--size 640x480] [--fps 5].
//!
//! - `list` says what the Mac lists, and the Camera permission. It turns no
//!   camera on and asks for nothing.
//! - `times` opens and closes the camera N times: the time to the first
//!   frame, and from closing until macOS says that no app reads it.
//! - `watch` takes `ask`, `open`, `close` and `quit` from a file, a line
//!   each, and logs each change it sees: the permission, the session, the
//!   frames, and whether another app uses the camera.
//! - `live` runs both candidates for 20 s, while someone looks at four places
//!   in turn, and says what each read: for their signs, and a first look.
//! - `pass` shows a dot on each display's centre and edges in turn, in three
//!   postures, with both candidates on every frame: Spike N's pass.
//! - `look` draws the banner and a dot into a file, with nothing on screen.
//! - `cost` says what one setup costs over a minute, and how old its frames
//!   are; with `--camera-fps` the camera runs faster and frames are dropped.
//! - `share` opens and closes the camera as a file says, beside Chrome, and
//!   logs what came each second: `share.py` runs both.
//! - `sizes` compares the head at 640x480 and at 1280x720, in turns, with
//!   someone who keeps still.
//! - `source` runs Hootkey's own gaze source as a file says, and logs what it
//!   read each second: `source.py` runs it, beside Chrome.
//! - `idle` says what the open camera costs, with its frames only taken.
//! - `ways` runs Vision in several ways at 5 fps on drawn heads, with no
//!   camera, and says what each costs and whether its angles stay the same.
//! - `bench` runs both on a drawn face, with no camera.
//!
//! `scroll` came later (2026-12-20) and isn't part of Spike O: a trial of
//! scrolling by tilting the head while a key is held, beside J and K. It
//! needs the Accessibility permission too, for its keys and to scroll.
//!
//! It's an app of its own, so its Camera permission is its own too. `run.sh`
//! starts it. Frames stay in memory, and the log holds numbers, states and
//! the camera's name.

#[cfg(target_os = "macos")]
mod cam;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod choose;
#[cfg(target_os = "macos")]
mod cmio;
#[cfg(target_os = "macos")]
mod cost;
#[cfg(target_os = "macos")]
mod direct;
#[cfg(target_os = "macos")]
mod draw;
#[cfg(target_os = "macos")]
mod esc;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod keys;
#[cfg(target_os = "macos")]
mod live;
#[cfg(target_os = "macos")]
mod log;
#[cfg(target_os = "macos")]
mod minute;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod newest;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod order;
#[cfg(target_os = "macos")]
mod pass;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod points;
#[cfg(target_os = "macos")]
mod probe;
#[cfg(target_os = "macos")]
mod scroll;
#[cfg(target_os = "macos")]
mod share;
#[cfg(target_os = "macos")]
mod sizes;
#[cfg(target_os = "macos")]
mod source;
#[cfg(target_os = "macos")]
mod stage;
#[cfg(target_os = "macos")]
mod tap;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod tilt;
#[cfg(target_os = "macos")]
mod vision;
#[cfg(target_os = "macos")]
mod ways;

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("mac-headpose needs macOS");
    std::process::exit(1);
}

#[cfg(target_os = "macos")]
fn main() {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};

    let args: Vec<String> = std::env::args().skip(1).collect();
    // `scroll` asks itself this way, in a new process.
    if args == ["allowed"] {
        std::process::exit(i32::from(!tap::allowed()));
    }
    let opts = probe::Opts::parse(&args).unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(2);
    });
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    // An AppKit app with a run loop, as Hootkey is. The camera is worked from
    // a thread beside it, since starting and stopping a session block.
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    std::thread::spawn(move || {
        let done = std::panic::catch_unwind(|| probe::run(&opts));
        std::process::exit(match done {
            Ok(Ok(())) => 0,
            Ok(Err(e)) => {
                eprintln!("{e}");
                1
            }
            // The panic has said why.
            Err(_) => 3,
        });
    });
    app.run();
}

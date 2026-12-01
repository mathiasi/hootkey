// SPDX-License-Identifier: GPL-3.0-or-later
//! Which devices capture and reading add, and the driver threads they wake,
//! on a still screen. Each case runs as a process of its own (`run` starts
//! them), holds the overlay's devices as Hootkey does, adds capture its own
//! way, does one read per monitor, settles, and then measures itself.

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::Duration;

use serde::Serialize;

use crate::capture::{self, Capture, Reader, Reading, Setup};
use crate::census::{self, Cost};
use crate::gpu::{self, Gpu, OutputInfo};
use crate::overlay::Screen;
use crate::reads::{self, TIMEOUT_MS};
use crate::stats::Log;
use crate::tiles;

/// Each case: the overlay's devices, one per monitor or one per GPU; where
/// capture duplicates (none, on the overlay's device, or on a new device per
/// GPU); and where the reader reads (the capture device under its lock, or
/// the overlay's device through a shared texture).
pub const CASES: [&str; 5] = [
    "overlay",
    "capture-on-overlay",
    "capture-own-reader-on-overlay",
    "overlay-per-gpu",
    "overlay-per-gpu-capture-own-reader-on-overlay",
];

#[derive(Serialize)]
struct CaseRec<'a> {
    kind: &'static str,
    case: &'a str,
    /// Devices by GPU vendor: the overlay's, capture's and readers' together.
    devices: BTreeMap<&'static str, u32>,
    /// Frames with a new image per monitor while measuring.
    frames: BTreeMap<String, u64>,
    #[serde(flatten)]
    cost: Cost,
}

pub fn case(log: &Log, name: &str, seconds: u64) -> Result<(), String> {
    if !CASES.contains(&name) {
        return Err(format!("unknown case {name}; one of {CASES:?}"));
    }
    let outputs = gpu::outputs().map_err(|e| format!("outputs: {e}"))?;
    let cps = census::cycles_per_second();
    let per_gpu = name.starts_with("overlay-per-gpu");
    let capture_own = name.contains("capture-own");
    let reader_on_overlay = name.contains("reader-on-overlay");
    let mut devices: BTreeMap<&'static str, u32> = BTreeMap::new();
    let new_device =
        |o: &OutputInfo, devices: &mut BTreeMap<&'static str, u32>| -> Result<Gpu, String> {
            let g = gpu::create_device(&gpu::adapter(o.adapter).map_err(|e| e.to_string())?)
                .map_err(|e| format!("device: {e}"))?;
            *devices.entry(o.vendor).or_default() += 1;
            Ok(g)
        };

    // The overlay's devices and swap chains.
    let mut overlay_gpu: BTreeMap<u32, Gpu> = BTreeMap::new();
    let mut screens: Vec<Screen> = Vec::new();
    for o in &outputs {
        let g = match overlay_gpu.get(&o.adapter) {
            Some(g) if per_gpu => g.clone(),
            _ => {
                let g = new_device(o, &mut devices)?;
                overlay_gpu.insert(o.adapter, g.clone());
                g
            }
        };
        screens.push(Screen::on(g, o).map_err(|e| format!("overlay on {}: {e}", o.name))?);
    }

    let mut sessions: Vec<(Capture, Reader, &OutputInfo)> = Vec::new();
    if name != "overlay" && name != "overlay-per-gpu" {
        let mut capture_gpu: BTreeMap<u32, Gpu> = BTreeMap::new();
        for (o, screen) in outputs.iter().zip(&screens) {
            let device = if capture_own {
                match capture_gpu.get(&o.adapter) {
                    Some(g) => g.clone(),
                    None => {
                        let g = new_device(o, &mut devices)?;
                        capture_gpu.insert(o.adapter, g.clone());
                        g
                    }
                }
            } else {
                screen.gpu.clone()
            };
            let (reading, reader_device) = if reader_on_overlay {
                (Reading::Own, Some(screen.gpu.clone()))
            } else {
                (Reading::Shared, None)
            };
            let (cap, reader) = capture::start(Setup {
                info: o,
                reading,
                device: Some(device),
                reader_device,
                timeout_ms: TIMEOUT_MS,
            })
            .map_err(|e| format!("capture on {}: {e}", o.name))?;
            sessions.push((cap, reader, o));
        }
        for (_, reader, o) in &sessions {
            let grid = tiles::grid(o.w, o.h, o.scale);
            let mut out = reads::buffer(o, &grid);
            let t = reads::warm(reader, &mut out);
            if !t.served {
                return Err(format!("the first read on {} failed", o.name));
            }
        }
    }
    println!("case {name}: devices {devices:?}; settling 5 s, then measuring {seconds} s");
    thread::sleep(Duration::from_secs(5));
    let frames0: Vec<u64> = sessions
        .iter()
        .map(|(c, ..)| c.state.image_frames.load(Ordering::Acquire))
        .collect();
    let a = census::snapshot();
    thread::sleep(Duration::from_secs(seconds));
    let b = census::snapshot();
    let cost = census::cost(&a, &b, cps, census::me());
    let frames = sessions
        .iter()
        .zip(frames0)
        .map(|((c, _, o), f0)| {
            (
                o.name.clone(),
                c.state.image_frames.load(Ordering::Acquire) - f0,
            )
        })
        .collect();
    let rec = CaseRec {
        kind: "case",
        case: name,
        devices,
        frames,
        cost,
    };
    log.write(&rec);
    log.flush();
    println!(
        "  process {:.3}% of a core over {:.0} s, {} threads; frames with an image {:?}",
        rec.cost.process_core_pct, rec.cost.seconds, rec.cost.threads, rec.frames
    );
    for m in &rec.cost.modules {
        println!(
            "  | {} | {} threads | {} waking {:?} | {:.1} wakes/s | {:.3}% |",
            m.module, m.threads, m.waking, m.waking_rates, m.wakes_per_s, m.core_pct
        );
    }
    for (cap, reader, _) in sessions {
        drop(reader);
        let _ = cap.stop();
    }
    drop(screens);
    Ok(())
}

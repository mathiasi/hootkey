// SPDX-License-Identifier: GPL-3.0-or-later
//! "Save hints at each hotkey" (`crate::dump`): the front window walked
//! again while the hints are up, on a thread of its own so that the hotkey
//! and the run loop don't wait for it, then written to the log folder with
//! the newest [`dump::KEEP`] kept.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use hootkey_a11y::geom::ScreenRect;
use hootkey_a11y::mac::{MacA11y, StoredWalk, Visit};
use hootkey_core::{Element, Monitor, Timestamp};

use crate::dump::{self, Edges, Node, Stored, Walk};

fn edges(r: ScreenRect) -> Edges {
    [r.left, r.top, r.right, r.bottom]
}

/// How long before `hotkey` `t` was, in ms; negative when after it.
fn ms_before(t: Timestamp, hotkey: Timestamp) -> f64 {
    let ms = |d: std::time::Duration| d.as_secs_f64() * 1000.0;
    if t <= hotkey {
        ms(hotkey.duration_since(t))
    } else {
        -ms(t.duration_since(hotkey))
    }
}

fn stored(s: StoredWalk, hotkey: Timestamp) -> Stored {
    Stored {
        before_hotkey_ms: ms_before(s.taken_at, hotkey),
        window: edges(s.window),
        items: s.items,
        complete: s.complete,
    }
}

fn node(v: Visit) -> Node {
    Node {
        depth: v.depth,
        parent: v.parent,
        role: v.role,
        subrole: v.subrole,
        frame: v.frame.map(edges),
        clip: v.clip.map(edges),
        shown: v.shown.map(edges),
        enabled: v.enabled,
        action: v.action,
    }
}

/// Clears the flag it holds when dropped, however the save ends.
struct Busy(Arc<AtomicBool>);

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// One hotkey's hints, to be saved.
pub struct Invoke {
    /// Each label as drawn, and its element ([`hootkey_engine::Engine::hints_up`]).
    pub hints: Vec<(String, Element)>,
    pub monitors: Vec<Monitor>,
    /// The front app's executable.
    pub exe: String,
    /// When the hook saw the hotkey...
    pub hotkey: Timestamp,
    /// ...and when that was by the wall clock.
    pub unix_ms: u64,
}

/// Walks the front window and writes the dump of `invoke`'s hints with it
/// to `logs`, on a thread of its own. While `saving` says one is under
/// way, this saves nothing: a walk of a big page takes a third of a
/// second.
pub fn start(saving: &Arc<AtomicBool>, a11y: Arc<MacA11y>, invoke: Invoke, logs: &Path) {
    if saving.swap(true, Ordering::AcqRel) {
        tracing::info!("hints not saved: the last save is still under way");
        return;
    }
    let busy = Busy(saving.clone());
    let logs = logs.to_path_buf();
    let Invoke {
        hints,
        monitors,
        exe,
        hotkey,
        unix_ms,
    } = invoke;
    let path = dump::path_in(&logs, unix_ms);
    let spawned = thread::Builder::new()
        .name("hint dump".into())
        .spawn(move || {
            let _busy = busy;
            let (walk, nodes) = match a11y.walk_front() {
                Ok(f) => (
                    Ok(Walk {
                        exe: f.exe,
                        window: edges(f.window),
                        stored: f.stored.map(|s| stored(s, hotkey)),
                        truncated: f.truncated,
                        errors: f.errors,
                        walk_ms: f.walk_time.as_secs_f64() * 1000.0,
                    }),
                    f.visits.into_iter().map(node).collect(),
                ),
                Err(e) => (Err(e), Vec::new()),
            };
            let d = dump::dump(unix_ms, &exe, &hints, &monitors, walk, nodes);
            if let Err(e) = dump::write(&path, &d) {
                tracing::warn!("couldn't save the hints to {}: {e}", path.display());
                return;
            }
            let pruned = dump::prune(&logs);
            if let Err(e) = &pruned {
                tracing::warn!("couldn't remove older saved hints: {e}");
            }
            tracing::info!(
                path = %path.display(),
                hints = d.hints.len(),
                matched = d.hints.iter().filter(|h| !h.elements.is_empty()).count(),
                elements = d.elements.len(),
                walk_error = d.walk.as_ref().err().map(String::as_str),
                stored_before_hotkey_ms = d
                    .walk
                    .as_ref()
                    .ok()
                    .and_then(|w| w.stored.as_ref())
                    .map(|s| format!("{:.0}", s.before_hotkey_ms)),
                removed = pruned.ok(),
                "hints saved"
            );
        });
    if let Err(e) = spawned {
        // The closure, and the flag's guard in it, went with the error.
        tracing::warn!("couldn't start saving the hints: {e}");
    }
}

// SPDX-License-Identifier: GPL-3.0-or-later
//! Embeds a manifest per program: `probe.manifest` (uiAccess="true") in
//! `uiaccess-probe`, `plain.manifest` (uiAccess="false") in
//! `uiaccess-plain`. Both are per-monitor DPI aware (v2), as Hootkey is.

fn main() {
    for f in ["probe.rc", "probe.manifest", "plain.rc", "plain.manifest"] {
        println!("cargo:rerun-if-changed={f}");
    }
    for (rc, bin) in [("probe.rc", "uiaccess-probe"), ("plain.rc", "uiaccess-plain")] {
        if let Err(e) = embed_resource::compile_for(rc, [bin], embed_resource::NONE)
            .manifest_required()
        {
            panic!("embedding {rc} failed: {e}");
        }
    }
}

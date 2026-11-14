// SPDX-License-Identifier: GPL-3.0-or-later
//! Embeds the Windows manifest: per-monitor DPI awareness (v2), so every
//! coordinate is physical pixels, and `asInvoker`.

fn main() {
    println!("cargo:rerun-if-changed=hootkey.rc");
    println!("cargo:rerun-if-changed=hootkey.exe.manifest");
    if let Err(e) = embed_resource::compile("hootkey.rc", embed_resource::NONE).manifest_required()
    {
        panic!("embedding the Windows manifest failed: {e}");
    }
}

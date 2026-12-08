// SPDX-License-Identifier: GPL-3.0-or-later
//! Embeds the Windows manifest: per-monitor DPI awareness (v2), so every
//! coordinate is physical pixels, and `asInvoker`; and the app's icon.
//! The tray's and menu bar's images are included by `src/icons.rs`.

fn main() {
    println!("cargo:rerun-if-changed=hootkey.rc");
    println!("cargo:rerun-if-changed=hootkey.exe.manifest");
    println!("cargo:rerun-if-changed=icons/hootkey.ico");
    if let Err(e) = embed_resource::compile("hootkey.rc", embed_resource::NONE).manifest_required()
    {
        panic!("embedding the Windows manifest failed: {e}");
    }
}

// SPDX-License-Identifier: GPL-3.0-or-later
//! Embeds the Windows manifest: per-monitor DPI awareness (v2), so every
//! coordinate is physical pixels, and `asInvoker`; and the app's icon.
//! The tray's and menu bar's images are included by `src/icons.rs`.
//!
//! With `HOOTKEY_UIACCESS=1` in the environment, the manifest asks for
//! `uiAccess` instead (D-048's second build, which
//! `scripts/win-uiaccess.ps1` makes). Windows starts such a program only if
//! it is signed by a certificate it trusts and runs from Program Files, so
//! tests and CI never set it: a test binary of this crate would get the
//! manifest too, and fail to start with error 740.

use std::path::{Path, PathBuf};

/// Set to 1 for the `uiAccess` build.
const UIACCESS: &str = "HOOTKEY_UIACCESS";
const MANIFEST: &str = "hootkey.exe.manifest";
const ICON: &str = "icons/hootkey.ico";

fn main() {
    println!("cargo:rerun-if-changed=hootkey.rc");
    println!("cargo:rerun-if-changed={MANIFEST}");
    println!("cargo:rerun-if-changed={ICON}");
    println!("cargo:rerun-if-env-changed={UIACCESS}");
    let rc = match std::env::var(UIACCESS).as_deref() {
        Ok("1") => uiaccess_rc(),
        Ok("" | "0") | Err(_) => PathBuf::from("hootkey.rc"),
        Ok(other) => panic!("{UIACCESS} is {other:?}; it takes 1, or 0 for the default build"),
    };
    if let Err(e) = embed_resource::compile(&rc, embed_resource::NONE).manifest_required() {
        panic!("embedding the Windows manifest failed: {e}");
    }
}

/// Writes the `uiAccess` manifest and a resource script for it into
/// `OUT_DIR`, and returns the script. The manifest is the default one with
/// `uiAccess="true"`, so the two builds can't drift apart.
fn uiaccess_rc() -> PathBuf {
    let crate_dir = PathBuf::from(env("CARGO_MANIFEST_DIR"));
    let out = PathBuf::from(env("OUT_DIR"));
    let default = std::fs::read_to_string(crate_dir.join(MANIFEST))
        .unwrap_or_else(|e| panic!("reading {MANIFEST}: {e}"));
    let (from, to) = (r#"uiAccess="false""#, r#"uiAccess="true""#);
    let found = default.matches(from).count();
    assert!(
        found == 1,
        "{MANIFEST} should say {from} once, and says it {found} times"
    );
    let manifest = out.join(MANIFEST);
    write(&manifest, &default.replace(from, to));
    let rc = out.join("hootkey-uiaccess.rc");
    write(
        &rc,
        &format!(
            "// Written by build.rs for the uiAccess build (D-048).\n\
             1 24 \"{}\"\n\
             1 ICON \"{}\"\n",
            rc_path(&manifest),
            rc_path(&crate_dir.join(ICON)),
        ),
    );
    rc
}

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn write(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap_or_else(|e| panic!("writing {}: {e}", path.display()));
}

/// An absolute path as a resource script takes it: with forward slashes,
/// which both `rc.exe` and `llvm-rc` read, and no escapes to get wrong.
fn rc_path(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

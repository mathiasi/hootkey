// SPDX-License-Identifier: GPL-3.0-or-later
//! What `hootkey.exe` must not import. Windows doesn't start a program that
//! imports a DLL it can't find, whether the DLL's functions are called or
//! not. The program is only read here, not run.

#![cfg(windows)]
#![forbid(unsafe_code)]

/// Windows' N editions don't have Media Foundation until its Media Feature
/// Pack is added, and only "Camera" needs it (D-s5rax). Each `MF…` function
/// of the `windows` crate that is called is an import of its DLL; gaze looks
/// them up instead, in `hootkey-gaze`'s `win/mf.rs`.
#[test]
fn hootkey_starts_without_media_foundation() {
    let exe = std::fs::read(env!("CARGO_BIN_EXE_hootkey")).expect("hootkey.exe");
    // An import names its DLL in ASCII, with a null after it. The names gaze
    // loads are UTF-16. One pass, as other tests wait on timers beside this.
    let exe = exe.to_ascii_lowercase();
    let names: Vec<&[u8]> = exe
        .split(|&b| b == 0)
        .filter(|s| s.ends_with(b".dll"))
        .collect();
    let imports = |dll: &str| names.iter().any(|n| n.ends_with(dll.as_bytes()));
    assert!(imports("kernel32.dll"), "every program imports it");
    for dll in ["mfplat.dll", "mf.dll", "mfreadwrite.dll"] {
        assert!(!imports(dll), "hootkey.exe imports {dll}");
    }
}

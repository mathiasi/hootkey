// SPDX-License-Identifier: GPL-3.0-or-later
//! Microsoft's Visual C++ runtime, looked at before ONNX Runtime's DLL is
//! loaded (D-gvex5). That DLL uses the computer's `MSVCP140.dll`, and with an
//! old one the whole process crashes, so Hootkey refuses it and says what to
//! install. A missing one is left to the DLL's own load, which then fails.

#![allow(
    unsafe_code,
    reason = "loading MSVCP140.dll and reading its version, which only Win32 gives"
)]

use std::ffi::c_void;
use std::fmt;
use std::mem;
use std::ptr;

use windows::Win32::Foundation::HMODULE;
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VS_FIXEDFILEINFO, VerQueryValueW,
};
use windows::Win32::System::LibraryLoader::{
    GetModuleFileNameW, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LoadLibraryExW,
};
use windows::core::{Owned, PCWSTR, w};

/// Microsoft's permalink to the newest one for x64.
pub const DOWNLOAD: &str = "https://aka.ms/vc14/vc_redist.x64.exe";

/// The oldest `MSVCP140.dll` that ONNX Runtime 1.31.1 ran with: 14.30
/// crashed and 14.38 didn't (D-gvex5). Microsoft asks for 14.44, the toolset
/// the DLL was linked with, but refusing what works would help nobody.
const OLDEST: Version = Version(14, 38);

/// A file's version, its first two numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Version(u16, u16);

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.0, self.1)
    }
}

/// Fails, with what to install, if `MSVCP140.dll` is too old for ONNX
/// Runtime. One that isn't there passes, and so does one whose version can't
/// be read, with a warning in the log.
///
/// One that passes stays loaded for the rest of the process, so it is the
/// very one ONNX Runtime's DLL then gets.
pub fn check() -> Result<(), String> {
    // SAFETY: a null-terminated literal. The search takes the program's
    // folder, then System32, the first two places Windows looks for the
    // DLL's own imports, and never the current folder. The module's start-up
    // code is Microsoft's.
    let loaded =
        unsafe { LoadLibraryExW(w!("MSVCP140.dll"), None, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS) };
    let Ok(module) = loaded else {
        return Ok(());
    };
    // SAFETY: the handle is this call's own reference to the module.
    let module = unsafe { Owned::new(module) };
    match version(*module) {
        // Let go again, so that the newest can be installed and tried
        // without quitting Hootkey.
        Some(v) if v < OLDEST => return Err(too_old(v)),
        Some(_) => {}
        None => tracing::warn!("gaze: the version of MSVCP140.dll can't be read"),
    }
    mem::forget(module);
    Ok(())
}

fn too_old(v: Version) -> String {
    format!(
        "Microsoft's Visual C++ runtime is {v} here, which is too old. \
         Install the newest one for x64, {DOWNLOAD}"
    )
}

/// The version in a loaded module's file.
fn version(module: HMODULE) -> Option<Version> {
    // Longer than MAX_PATH, as a program's folder can be.
    let mut path = [0u16; 1024];
    // SAFETY: a loaded module, and a buffer whose length goes with it.
    let len = unsafe { GetModuleFileNameW(Some(module), &mut path) } as usize;
    // Zero is a failure, and a full buffer a path cut short.
    if len == 0 || len >= path.len() {
        return None;
    }
    let path = PCWSTR(path.as_ptr());
    // SAFETY: a null-terminated path that outlives the call.
    let size = unsafe { GetFileVersionInfoSizeW(path, None) };
    if size == 0 {
        return None;
    }
    // u32s, so that the block is aligned for the struct read from it.
    let mut block = vec![0u32; (size as usize).div_ceil(size_of::<u32>())];
    // SAFETY: as above, and a buffer of at least `size` bytes.
    unsafe { GetFileVersionInfoW(path, None, size, block.as_mut_ptr().cast::<c_void>()) }.ok()?;
    let mut info: *mut c_void = ptr::null_mut();
    let mut bytes = 0u32;
    // SAFETY: the block just filled in, a null-terminated literal, and two
    // places to write to.
    let found = unsafe {
        VerQueryValueW(
            block.as_ptr().cast::<c_void>(),
            w!("\\"),
            &mut info,
            &mut bytes,
        )
    };
    if !found.as_bool() || info.is_null() || (bytes as usize) < size_of::<VS_FIXEDFILEINFO>() {
        return None;
    }
    // SAFETY: Windows says that this many bytes at `info`, inside `block`,
    // are the struct, and `block` is still alive. Read without counting on
    // its alignment.
    let fixed = unsafe { ptr::read_unaligned(info.cast::<VS_FIXEDFILEINFO>()) };
    let ms = fixed.dwFileVersionMS;
    Some(Version((ms >> 16) as u16, (ms & 0xffff) as u16))
}

#[cfg(test)]
mod tests {
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;

    use super::*;

    #[test]
    fn versions_compare_by_major_then_minor() {
        assert!(Version(14, 30) < OLDEST);
        assert!(Version(12, 40) < OLDEST);
        assert!(Version(14, 38) >= OLDEST);
        assert!(Version(15, 0) >= OLDEST);
        let words = too_old(Version(14, 30));
        assert!(words.contains("is 14.30 here"), "{words}");
        assert!(words.contains(DOWNLOAD), "{words}");
    }

    #[test]
    fn a_loaded_modules_version_is_read_from_its_file() {
        // The Visual C++ runtime's other half, which this program imports.
        // Not kernel32: the version Windows gives for its own files can
        // depend on which Windows the program's manifest names.
        // SAFETY: a null-terminated literal.
        let module = unsafe { GetModuleHandleW(w!("VCRUNTIME140.dll")) }.unwrap();
        let v = version(module).unwrap();
        // The 140 in its name is toolset 14, whose minor version was 0 only
        // in 2015.
        assert!(v > Version(14, 0) && v < Version(15, 0), "{v}");
    }
}

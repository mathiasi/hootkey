// SPDX-License-Identifier: GPL-3.0-or-later
//! Microsoft's Visual C++ runtime, looked at before ONNX Runtime's DLL is
//! loaded (D-gvex5). That DLL uses the computer's `MSVCP140.dll`, and with an
//! old one the whole process crashes, so Hootkey refuses it and says what to
//! install. If Windows finds none, the DLL's own load fails next, and says so.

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
use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, LoadLibraryW};
use windows::core::{HSTRING, Owned, w};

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
    // By its bare name, so that Windows looks where it looks for the imports
    // of ONNX Runtime's DLL, which `ort` loads without flags: the program's
    // folder and System32 first, and the PATH last. Looking in fewer places
    // could miss an old one that is loaded a moment later.
    // SAFETY: a null-terminated literal. The start-up code it runs is what
    // loading ONNX Runtime's DLL would run anyway.
    let Ok(module) = (unsafe { LoadLibraryW(w!("MSVCP140.dll")) }) else {
        return Ok(());
    };
    // SAFETY: the handle is this call's own reference to the module.
    let module = unsafe { Owned::new(module) };
    let file = file(*module);
    // A refused one is let go here, and the next try looks again.
    judge(version(&file), &file)?;
    mem::forget(module);
    Ok(())
}

/// Whether the runtime in `file` will do. The words name the file: a copy
/// beside the program comes before the installed one, and installing the
/// newest doesn't replace it.
fn judge(version: Option<Version>, file: &HSTRING) -> Result<(), String> {
    match version {
        Some(v) if v < OLDEST => Err(format!(
            "Microsoft's Visual C++ runtime is {v} here, which is too old. \
             Install the newest one for x64, {DOWNLOAD}, then start Hootkey \
             again. The old one is {file}"
        )),
        Some(_) => Ok(()),
        None => {
            tracing::warn!("gaze: can't read the version of MSVCP140.dll ({file})");
            Ok(())
        }
    }
}

/// A loaded module's file; empty if Windows doesn't say, or if its path is
/// longer than the buffer.
fn file(module: HMODULE) -> HSTRING {
    // Longer than MAX_PATH, as a program's folder can be.
    let mut path = [0u16; 1024];
    // SAFETY: a loaded module, and a buffer whose length goes with it.
    let len = unsafe { GetModuleFileNameW(Some(module), &mut path) } as usize;
    // Zero is a failure, and a full buffer a path cut short.
    match path.get(..len) {
        Some(p) if len < path.len() => HSTRING::from_wide(p),
        _ => HSTRING::new(),
    }
}

/// The version in a file.
fn version(file: &HSTRING) -> Option<Version> {
    if file.is_empty() {
        return None;
    }
    // SAFETY: an HSTRING is null-terminated, and outlives the call.
    let size = unsafe { GetFileVersionInfoSizeW(file, None) };
    if size == 0 {
        return None;
    }
    let mut block = vec![0u8; size as usize];
    // SAFETY: as above, and a buffer of `size` bytes.
    unsafe { GetFileVersionInfoW(file, None, size, block.as_mut_ptr().cast()) }.ok()?;
    let mut info: *mut c_void = ptr::null_mut();
    let mut bytes = 0u32;
    // SAFETY: the block just filled in, a null-terminated literal, and two
    // places to write to.
    let found =
        unsafe { VerQueryValueW(block.as_ptr().cast(), w!("\\"), &mut info, &mut bytes) }.as_bool();
    if !found || info.is_null() || (bytes as usize) < size_of::<VS_FIXEDFILEINFO>() {
        return None;
    }
    // SAFETY: Windows says that this many bytes at `info`, inside `block`,
    // are the struct, and `block` is still alive. `read_unaligned`, as a
    // `Vec<u8>` promises no alignment.
    let fixed = unsafe { ptr::read_unaligned(info.cast::<VS_FIXEDFILEINFO>()) };
    let ms = fixed.dwFileVersionMS;
    Some(Version((ms >> 16) as u16, (ms & 0xffff) as u16))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_major_then_minor() {
        assert!(Version(14, 30) < OLDEST);
        assert!(Version(12, 40) < OLDEST);
        assert!(Version(14, 38) >= OLDEST);
        assert!(Version(15, 0) >= OLDEST);
    }

    #[test]
    fn only_a_version_known_to_be_too_old_is_refused() {
        let file = HSTRING::from(r"C:\old\msvcp140.dll");
        let words = judge(Some(Version(14, 30)), &file).unwrap_err();
        assert!(words.contains("is 14.30 here"), "{words}");
        assert!(words.contains(DOWNLOAD), "{words}");
        assert!(words.ends_with(r"C:\old\msvcp140.dll"), "{words}");
        assert_eq!(judge(Some(Version(14, 38)), &file), Ok(()));
        assert_eq!(judge(None, &HSTRING::new()), Ok(()));
    }

    /// Fails on a computer whose runtime gaze refuses, and says so.
    #[test]
    fn this_computers_runtime_will_do() {
        assert_eq!(check(), Ok(()));
    }

    #[test]
    fn a_loaded_modules_version_is_read_from_its_file() {
        // The Visual C++ runtime's other half, which this computer has to
        // have for this test: the program has its own inside it (D-x6e8d).
        // Not kernel32: the version Windows gives for its own files can
        // depend on which Windows the program's manifest names.
        // SAFETY: a null-terminated literal, and Microsoft's own start-up
        // code.
        let module = unsafe { LoadLibraryW(w!("VCRUNTIME140.dll")) }.unwrap();
        // SAFETY: the handle is this call's own reference to the module.
        let module = unsafe { Owned::new(module) };
        let v = version(&file(*module)).unwrap();
        // The 140 in its name is toolset 14, whose minor version was 0 only
        // in 2015.
        assert!(v > Version(14, 0) && v < Version(15, 0), "{v}");
        assert_eq!(version(&HSTRING::from(r"C:\no\such.dll")), None);
    }
}

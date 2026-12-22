// SPDX-License-Identifier: GPL-3.0-or-later
//! Media Foundation's functions, looked up when gaze starts and not imported
//! (D-s5rax). Windows' N editions leave Media Foundation out until its Media
//! Feature Pack is added, and Windows doesn't start a program that imports a
//! DLL it can't find. So `hootkey.exe` imports none of its DLLs, and without
//! them only "Camera" doesn't work.
//!
//! Only these four are functions. The rest of what gaze uses is COM, through
//! the `windows` crate's interfaces, which import nothing. The crate's own
//! `MF…` functions do: each one called is an import of its DLL, which a test
//! here and `release.yml` look for.

#![allow(
    unsafe_code,
    reason = "loading Media Foundation's DLLs and calling their functions"
)]

use std::ffi::c_void;
use std::mem::transmute;
use std::sync::OnceLock;

use windows::Win32::Foundation::{E_NOTIMPL, ERROR_MOD_NOT_FOUND, FARPROC, HMODULE};
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFAttributes, IMFMediaSource, IMFSourceReader, MF_VERSION, MFSTARTUP_NOSOCKET,
};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::core::{Error, HRESULT, Interface, PCSTR, PCWSTR, Result, s, w};

use super::camera::failed;
use crate::camera::CameraError;

type Startup = unsafe extern "system" fn(version: u32, flags: u32) -> HRESULT;
type CreateAttributes =
    unsafe extern "system" fn(attributes: *mut Option<IMFAttributes>, size: u32) -> HRESULT;
type EnumDeviceSources = unsafe extern "system" fn(
    attributes: *mut c_void,
    list: *mut *mut Option<IMFActivate>,
    n: *mut u32,
) -> HRESULT;
type CreateSourceReader = unsafe extern "system" fn(
    source: *mut c_void,
    attributes: *mut c_void,
    reader: *mut Option<IMFSourceReader>,
) -> HRESULT;

/// Media Foundation's functions that gaze calls, each from the DLL that
/// Microsoft's page on it names.
#[derive(Clone, Copy, Debug)]
pub struct MediaFoundation {
    startup: Startup,
    create_attributes: CreateAttributes,
    enum_device_sources: EnumDeviceSources,
    create_source_reader: CreateSourceReader,
}

impl MediaFoundation {
    /// The functions, once their DLLs are loaded, which stay loaded for the
    /// rest of the process. A failure isn't kept: the next call tries again.
    pub fn get() -> std::result::Result<&'static Self, CameraError> {
        static LOADED: OnceLock<MediaFoundation> = OnceLock::new();
        if let Some(mf) = LOADED.get() {
            return Ok(mf);
        }
        let mf = Self::load()?;
        Ok(LOADED.get_or_init(|| mf))
    }

    fn load() -> std::result::Result<Self, CameraError> {
        let mfplat = library(w!("mfplat.dll"))?;
        let mf = library(w!("mf.dll"))?;
        let mfreadwrite = library(w!("mfreadwrite.dll"))?;
        let startup = function(mfplat, s!("MFStartup"))?;
        let create_attributes = function(mfplat, s!("MFCreateAttributes"))?;
        let enum_device_sources = function(mf, s!("MFEnumDeviceSources"))?;
        let create_source_reader =
            function(mfreadwrite, s!("MFCreateSourceReaderFromMediaSource"))?;
        // SAFETY: each is the function of that name, never unloaded, and its
        // type above is the one in Microsoft's headers: an interface is a
        // pointer that is never null, so an Option of one is a pointer that
        // may be.
        unsafe {
            Ok(Self {
                startup: transmute::<Found, Startup>(startup),
                create_attributes: transmute::<Found, CreateAttributes>(create_attributes),
                enum_device_sources: transmute::<Found, EnumDeviceSources>(enum_device_sources),
                create_source_reader: transmute::<Found, CreateSourceReader>(create_source_reader),
            })
        }
    }

    /// `MFStartup`, without sockets. `E_NOTIMPL` is its answer where the
    /// DLLs are there and the rest of Media Foundation isn't.
    pub fn startup(&self) -> std::result::Result<(), CameraError> {
        // SAFETY: a plain call.
        let answer = unsafe { (self.startup)(MF_VERSION, MFSTARTUP_NOSOCKET) };
        answer.ok().map_err(|e| {
            if e.code() == E_NOTIMPL {
                CameraError::NoMediaFoundation
            } else {
                failed("MFStartup")(e)
            }
        })
    }

    /// `MFCreateAttributes`: an attribute store with room for `size`, which
    /// it grows from.
    pub fn attributes(&self, size: u32) -> Result<IMFAttributes> {
        let mut attributes = None;
        // SAFETY: an out-pointer to an Option.
        unsafe { (self.create_attributes)(&mut attributes, size) }.ok()?;
        attributes.ok_or_else(Error::empty)
    }

    /// `MFEnumDeviceSources`: `n` devices in an array at `list`.
    ///
    /// # Safety
    ///
    /// `list` and `n` must be valid to write to. The array and the devices
    /// in it are the caller's: take each one, then free the array with
    /// `CoTaskMemFree`.
    pub unsafe fn enum_device_sources(
        &self,
        attributes: &IMFAttributes,
        list: *mut *mut Option<IMFActivate>,
        n: *mut u32,
    ) -> Result<()> {
        // SAFETY: a live attribute store, and the caller's out-pointers.
        unsafe { (self.enum_device_sources)(attributes.as_raw(), list, n) }.ok()
    }

    /// `MFCreateSourceReaderFromMediaSource`.
    pub fn source_reader(
        &self,
        source: &IMFMediaSource,
        attributes: &IMFAttributes,
    ) -> Result<IMFSourceReader> {
        let mut reader = None;
        // SAFETY: live objects, and an out-pointer to an Option.
        unsafe { (self.create_source_reader)(source.as_raw(), attributes.as_raw(), &mut reader) }
            .ok()?;
        reader.ok_or_else(Error::empty)
    }
}

/// A function's address, as `GetProcAddress` gives it.
type Found = unsafe extern "system" fn() -> isize;

/// One of Windows' own DLLs, from System32 only: a file of that name beside
/// Hootkey isn't it.
fn library(name: PCWSTR) -> std::result::Result<HMODULE, CameraError> {
    // SAFETY: a null-terminated name; Microsoft's own start-up code runs.
    unsafe { LoadLibraryExW(name, None, LOAD_LIBRARY_SEARCH_SYSTEM32) }.map_err(|e| {
        // SAFETY: as above.
        let file = unsafe { name.display() };
        tracing::warn!("gaze: {file} didn't load: {e}");
        if e.code() == ERROR_MOD_NOT_FOUND.to_hresult() {
            CameraError::NoMediaFoundation
        } else {
            failed("loading Media Foundation")(e)
        }
    })
}

fn function(module: HMODULE, name: PCSTR) -> std::result::Result<Found, CameraError> {
    // SAFETY: a loaded module and a null-terminated name.
    let found: FARPROC = unsafe { GetProcAddress(module, name) };
    found.ok_or_else(|| failed("finding Media Foundation's functions")(Error::from_thread()))
}

#[cfg(test)]
mod tests {
    use windows::Win32::Foundation::E_FAIL;

    use super::*;

    #[test]
    fn the_functions_are_found_and_work() {
        let mf = MediaFoundation::get().expect("Media Foundation");
        mf.startup().expect("it starts");
        let attributes = mf.attributes(1).expect("an attribute store");
        // SAFETY: a plain COM call on our own object.
        assert_eq!(unsafe { attributes.GetCount() }, Ok(0));
        // No source type to list: refused, by the function that was meant.
        let (mut list, mut n) = (std::ptr::null_mut(), 0);
        // SAFETY: two places to write to, and an error gives no array.
        let listed = unsafe { mf.enum_device_sources(&attributes, &mut list, &mut n) };
        assert!(listed.is_err() && list.is_null(), "{listed:?}");
    }

    #[test]
    fn without_a_dll_it_says_what_to_install() {
        let missing = library(w!("hootkey-has-no-such.dll"));
        assert_eq!(missing, Err(CameraError::NoMediaFoundation));
    }

    #[test]
    fn dlls_that_only_stand_in_for_it_say_so_too() {
        unsafe extern "system" fn not_there(_: u32, _: u32) -> HRESULT {
            E_NOTIMPL
        }
        unsafe extern "system" fn broken(_: u32, _: u32) -> HRESULT {
            E_FAIL
        }
        let mf = *MediaFoundation::get().expect("Media Foundation");
        let startup = |startup| MediaFoundation { startup, ..mf }.startup();
        assert_eq!(startup(not_there), Err(CameraError::NoMediaFoundation));
        assert!(matches!(startup(broken), Err(CameraError::Failed { .. })));
    }

    /// This program has all of gaze's code in it, as the live tests call it.
    #[test]
    fn nothing_imports_media_foundation() {
        let exe = std::env::current_exe().expect("this program");
        let file = std::fs::read(exe).expect("its file");
        let text = String::from_utf8_lossy(&file).to_ascii_lowercase();
        // An import names its DLL in ASCII, and the names above are UTF-16.
        // Put together here, so that this test's own aren't in the file.
        let imports = |name: &str| text.contains(&format!("{name}.dll\0"));
        assert!(imports("ole32"), "the camera's COM calls import it");
        for name in ["mfplat", "mf", "mfreadwrite"] {
            assert!(!imports(name), "{name} is imported");
        }
    }
}

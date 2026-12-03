// SPDX-License-Identifier: GPL-3.0-or-later
//! What a process's token says: integrity level, uiAccess, elevation, and
//! whether the process is in a job.

use std::ffi::c_void;
use std::process::ExitCode;

use serde_json::{Value, json};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_ELEVATION,
    TOKEN_INFORMATION_CLASS, TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
    TokenElevation, TokenElevationType, TokenIntegrityLevel, TokenUIAccess,
};
use windows::Win32::System::JobObjects::IsProcessInJob;
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::core::BOOL;

/// Integrity levels by their RID, for reading the log.
pub fn level_name(rid: u32) -> &'static str {
    match rid {
        0x0000 => "untrusted",
        0x1000 => "low",
        0x2000 => "medium",
        0x2010 => "medium+16",
        0x2100 => "medium plus",
        0x3000 => "high",
        0x4000 => "system",
        _ => "other",
    }
}

fn query(token: HANDLE, class: TOKEN_INFORMATION_CLASS) -> Result<Vec<u64>, String> {
    let mut len = 0u32;
    // SAFETY: asking for the size only.
    let _ = unsafe { GetTokenInformation(token, class, None, 0, &mut len) };
    let mut buf = vec![0u64; (len as usize).div_ceil(8).max(1)];
    // Exactly the size asked for: fixed-size classes such as TokenElevation
    // fail with ERROR_BAD_LENGTH for any other.
    let size = len;
    // SAFETY: the buffer holds at least `size` bytes, aligned for any token
    // structure.
    unsafe {
        GetTokenInformation(
            token,
            class,
            Some(buf.as_mut_ptr().cast::<c_void>()),
            size,
            &mut len,
        )
    }
    .map_err(|e| format!("{:#x}", e.code().0))?;
    Ok(buf)
}

fn integrity(token: HANDLE) -> Result<u32, String> {
    let buf = query(token, TokenIntegrityLevel)?;
    // SAFETY: the buffer holds a TOKEN_MANDATORY_LABEL and the SID it
    // points to.
    unsafe {
        let label = &*buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>();
        let sid = label.Label.Sid;
        let count = *GetSidSubAuthorityCount(sid);
        Ok(*GetSidSubAuthority(sid, u32::from(count.saturating_sub(1))))
    }
}

fn dword(token: HANDLE, class: TOKEN_INFORMATION_CLASS) -> Result<u32, String> {
    let buf = query(token, class)?;
    Ok(buf[0] as u32)
}

/// The token of `process` (opened with at least
/// PROCESS_QUERY_LIMITED_INFORMATION), as JSON. Errors are kept as values:
/// what can't be read says something too.
pub fn describe(process: HANDLE) -> Value {
    let mut token = HANDLE::default();
    // SAFETY: plain call; the handle is closed below.
    if let Err(e) = unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } {
        return json!({ "token_error": format!("{:#x}", e.code().0) });
    }
    let il = integrity(token);
    let ui_access = dword(token, TokenUIAccess);
    let elevation_type = query(token, TokenElevationType).map(|b| b[0] as u32 as i32);
    let elevated = query(token, TokenElevation).map(|b| {
        // SAFETY: the buffer holds a TOKEN_ELEVATION.
        unsafe { (*b.as_ptr().cast::<TOKEN_ELEVATION>()).TokenIsElevated != 0 }
    });
    // SAFETY: ours to close.
    let _ = unsafe { CloseHandle(token) };
    json!({
        "integrity_rid": il.as_ref().ok().map(|r| format!("{r:#x}")),
        "integrity": il.as_ref().map(|&r| level_name(r)).unwrap_or("error"),
        "integrity_error": il.err(),
        "ui_access": ui_access.as_ref().ok().map(|&v| v != 0),
        "ui_access_error": ui_access.err(),
        // 1 default (no split token), 2 full (elevated), 3 limited.
        "elevation_type": elevation_type.ok(),
        "elevated": elevated.ok(),
    })
}

/// Whether `process` is in any job.
pub fn in_job(process: HANDLE) -> Option<bool> {
    let mut result = BOOL(0);
    // SAFETY: plain call.
    unsafe { IsProcessInJob(process, None, &mut result) }.ok()?;
    Some(result.as_bool())
}

/// This process: its token, its job and where it runs from.
pub fn this_process() -> Value {
    // SAFETY: the pseudo handle needs no closing.
    let me = unsafe { GetCurrentProcess() };
    let mut v = describe(me);
    let exe = std::env::current_exe().ok();
    let dir = exe
        .as_ref()
        .and_then(|p| p.parent())
        .map(|d| d.display().to_string());
    if let Some(o) = v.as_object_mut() {
        o.insert("pid".into(), json!(std::process::id()));
        o.insert("in_job".into(), json!(in_job(me)));
        // The folder, never anything of the user's: Program Files or the
        // build's out\windows.
        o.insert("exe_dir".into(), json!(dir));
    }
    v
}

/// Another process by ID, as far as this one may read it.
pub fn of_pid(pid: u32) -> Value {
    // SAFETY: plain call; closed below.
    match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
        Ok(h) => {
            let mut v = describe(h);
            if let Some(o) = v.as_object_mut() {
                o.insert("in_job".into(), json!(in_job(h)));
            }
            // SAFETY: ours to close.
            let _ = unsafe { CloseHandle(h) };
            v
        }
        Err(e) => json!({ "open_error": format!("{:#x}", e.code().0) }),
    }
}

pub fn info_command(name: &str, args: &[String]) -> ExitCode {
    let mut v = this_process();
    if let Some(o) = v.as_object_mut() {
        o.insert("program".into(), json!(name));
    }
    let text = v.to_string();
    println!("{text}");
    if let Some(i) = args.iter().position(|a| a == "--out")
        && let Some(path) = args.get(i + 1)
        && let Err(e) = std::fs::write(path, &text)
    {
        println!("can't write {path}: {e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

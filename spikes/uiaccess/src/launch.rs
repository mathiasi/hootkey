// SPDX-License-Identifier: GPL-3.0-or-later
//! How a uiAccess program can be started, and quit.
//!
//! - `launch EXE` starts `EXE info --out FILE` with `CreateProcessW` (what
//!   a shell's `& exe`, Rust's `Command` and most launchers use), then with
//!   `ShellExecuteExW` (what Explorer, `Start-Process` and the Run key use),
//!   and reports each: the error, or the child's own account of its token.
//! - `quit` does what `hootkey quit` does: `FindWindowW` on the app
//!   window's class and a posted `WM_APP + 2`.

use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use windows::Win32::Foundation::{CloseHandle, HANDLE, LPARAM, WPARAM};
use windows::Win32::System::Threading::{
    CreateProcessW, GetExitCodeProcess, GetProcessId, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION,
    STARTUPINFOW, WaitForSingleObject,
};
use windows::Win32::UI::Shell::{
    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW, SW_SHOWNORMAL, WM_APP};
use windows::core::{HSTRING, PCWSTR, PWSTR};

use crate::log;
use crate::token;

/// The class of `run`'s app window, which `quit` looks for.
pub const APP_CLASS: PCWSTR = windows::core::w!("UiaccessProbe.App");
/// As Hootkey's `WM_APP_QUIT`.
pub const WM_APP_QUIT: u32 = WM_APP + 2;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn out_file(method: &str) -> Option<std::path::PathBuf> {
    let dir = log::dir()?;
    let _ = std::fs::create_dir_all(&dir);
    Some(dir.join(format!("launch-{method}-{}.json", log::unix_ms())))
}

/// Waits up to 15 s for the child, then reads what it wrote about itself.
fn finish(process: HANDLE, out: &std::path::Path, started: Instant) -> Value {
    // SAFETY: a process handle we own.
    let pid = unsafe { GetProcessId(process) };
    // What this process may read of the child's token from outside.
    let from_outside = token::of_pid(pid);
    // SAFETY: as above.
    let waited = unsafe { WaitForSingleObject(process, 15_000) };
    let mut code = 0u32;
    // SAFETY: as above.
    let _ = unsafe { GetExitCodeProcess(process, &mut code) };
    // SAFETY: ours to close.
    let _ = unsafe { CloseHandle(process) };
    let child: Value = std::fs::read_to_string(out)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null);
    let _ = std::fs::remove_file(out);
    json!({
        "ok": true,
        "ms_to_end": started.elapsed().as_millis() as u64,
        "wait": waited.0,
        "exit_code": code,
        "child_from_outside": from_outside,
        "child_says": child,
    })
}

fn create_process(exe: &str) -> Value {
    let Some(out) = out_file("createprocess") else {
        return json!({ "ok": false, "error": "no LOCALAPPDATA" });
    };
    let mut cmd = wide(&format!("\"{exe}\" info --out \"{}\"", out.display()));
    let si = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut pi = PROCESS_INFORMATION::default();
    let started = Instant::now();
    // SAFETY: the command line is a writable, NUL-terminated buffer that
    // outlives the call; the handles returned are closed in `finish`.
    let r = unsafe {
        CreateProcessW(
            PCWSTR::null(),
            Some(PWSTR(cmd.as_mut_ptr())),
            None,
            None,
            false,
            PROCESS_CREATION_FLAGS(0),
            None,
            PCWSTR::null(),
            &si,
            &mut pi,
        )
    };
    match r {
        Ok(()) => {
            // SAFETY: ours to close.
            let _ = unsafe { CloseHandle(pi.hThread) };
            finish(pi.hProcess, &out, started)
        }
        Err(e) => json!({
            "ok": false,
            "error": format!("{:#x}", e.code().0),
            "error_win32": e.code().0 & 0xFFFF,
            "message": e.message().to_string(),
        }),
    }
}

fn shell_execute(exe: &str) -> Value {
    let Some(out) = out_file("shellexecute") else {
        return json!({ "ok": false, "error": "no LOCALAPPDATA" });
    };
    let file = HSTRING::from(exe);
    let params = HSTRING::from(format!("info --out \"{}\"", out.display()));
    let verb = HSTRING::from("open");
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    let started = Instant::now();
    // SAFETY: the strings outlive the call; the process handle is closed in
    // `finish`.
    match unsafe { ShellExecuteExW(&mut info) } {
        Ok(()) if !info.hProcess.is_invalid() => finish(info.hProcess, &out, started),
        Ok(()) => json!({ "ok": true, "note": "no process handle" }),
        Err(e) => json!({
            "ok": false,
            "error": format!("{:#x}", e.code().0),
            "error_win32": e.code().0 & 0xFFFF,
            "message": e.message().to_string(),
            "hinstapp": info.hInstApp.0 as isize,
        }),
    }
}

pub fn launch(args: &[String]) -> ExitCode {
    let Some(exe) = args.first() else {
        println!("usage: launch EXE");
        return ExitCode::from(2);
    };
    let me = token::this_process();
    for (method, result) in [
        ("CreateProcessW", create_process(exe)),
        ("ShellExecuteExW", shell_execute(exe)),
    ] {
        println!(
            "{}",
            json!({ "method": method, "exe": exe, "launcher": me, "result": result })
        );
    }
    ExitCode::SUCCESS
}

pub fn quit() -> ExitCode {
    // SAFETY: plain call.
    let Ok(hwnd) = (unsafe { FindWindowW(APP_CLASS, PCWSTR::null()) }) else {
        println!("{}", json!({ "found": false }));
        return ExitCode::FAILURE;
    };
    let pid = crate::desk::pid_of(hwnd);
    let target = token::of_pid(pid);
    // SAFETY: plain call.
    let posted = unsafe { PostMessageW(Some(hwnd), WM_APP_QUIT, WPARAM(0), LPARAM(0)) };
    let started = Instant::now();
    let mut ended_ms = None;
    while started.elapsed() < Duration::from_secs(3) {
        // SAFETY: plain call.
        if unsafe { FindWindowW(APP_CLASS, PCWSTR::null()) }.is_err() {
            ended_ms = Some(started.elapsed().as_millis() as u64);
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    println!(
        "{}",
        json!({
            "found": true,
            "quitter": token::this_process(),
            "target": target,
            "posted": posted.is_ok(),
            "post_error": posted.err().map(|e| format!("{:#x}", e.code().0)),
            "ended_ms": ended_ms,
        })
    );
    if ended_ms.is_some() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

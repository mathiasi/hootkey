// SPDX-License-Identifier: GPL-3.0-or-later
//! The program with `uiAccess="true"` in its manifest. A GUI program, so
//! starting it never opens a console; it writes only to its log.
#![windows_subsystem = "windows"]

fn main() -> std::process::ExitCode {
    uiaccess::main("uiaccess-probe")
}

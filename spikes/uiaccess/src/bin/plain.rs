// SPDX-License-Identifier: GPL-3.0-or-later
//! The program without uiAccess: the baseline, and the launcher and quitter
//! for the other one. A console program, so it prints what it finds.

fn main() -> std::process::ExitCode {
    uiaccess::main("uiaccess-plain")
}

//! `luma-tcbridge`: loads one Total Commander plugin out of process for
//! LumaFiles and carries calls to it over a named pipe (design document §2,
//! §5).
//!
//! The main program starts it with `--pipe <name> --token <token>`. It
//! connects, proves it holds the token, and answers requests until the main
//! program asks it to unload or goes away. Windows x64 only: 32-bit plugins are
//! not supported (§5.1). Nothing here may depend on `nohrs-core` or anything
//! above it (§2.1).
//!
//! This is the one crate where third-party code runs, so it is also the one
//! crate where `unsafe` is allowed (§2.1); every block says why it is sound.
#![allow(unsafe_code)]
#![warn(clippy::undocumented_unsafe_blocks)]

#[cfg(windows)]
mod bridge;
#[cfg(windows)]
mod fs;
#[cfg(windows)]
mod fs_sdk;
#[cfg(windows)]
mod plugin;
#[cfg(windows)]
mod sdk;
#[cfg(windows)]
mod viewer;
#[cfg(windows)]
mod wlx_sdk;

#[cfg(all(windows, not(target_arch = "x86_64")))]
compile_error!(
    "luma-tcbridge is built for x64 only: Total Commander plugins are loaded as 64-bit DLLs"
);

use std::process::ExitCode;

fn main() -> ExitCode {
    #[cfg(windows)]
    return bridge::main();

    #[cfg(not(windows))]
    {
        eprintln!("luma-tcbridge: this bridge runs on Windows x64 only");
        return ExitCode::from(2);
    }
}

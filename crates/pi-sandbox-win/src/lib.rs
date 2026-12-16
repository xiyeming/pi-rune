//! Windows AppContainer launch helper for pi-rune.
//!
//! Invoked through the desktop binary's hidden `--pi-sandbox-helper` mode, with `windows-sys`
//! FFI isolated in this crate so the rest of the workspace keeps `forbid(unsafe_code)`. On
//! non-Windows targets this compiles to a stub; the desktop only calls it under `cfg(windows)`.

/// Parses the helper arguments (everything after `--pi-sandbox-helper`) and runs the sandboxed
/// child, returning its exit code (or 1 on sandbox setup failure).
pub fn run_helper(args: &[std::ffi::OsString]) -> i32 {
    #[cfg(windows)]
    {
        windows::run(args)
    }
    #[cfg(not(windows))]
    {
        let _ = args;
        eprintln!("pi-sandbox-win: AppContainer helper is only available on Windows");
        1
    }
}

#[cfg(windows)]
mod windows;

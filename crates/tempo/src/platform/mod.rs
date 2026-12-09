//! OS windowing and event-loop shell boundary for Tempo.
//!
//! # Responsibilities & Boundaries
//! All OS-specific windowing, menu bar, display pacing, and native input plumbing live beneath
//! this module (currently [`macos`]). Everything outside `platform` stays platform-agnostic.
//!
//! # Thread Contract
//! **Main thread only.** [`run`] must be invoked on the OS main thread.

#[cfg(target_os = "macos")]
mod macos;

/// Launch the native platform window shell and enter the OS event loop.
pub fn run() {
    #[cfg(target_os = "macos")]
    macos::run();

    #[cfg(not(target_os = "macos"))]
    compile_error!("Tempo currently only implements a macOS platform shell");
}

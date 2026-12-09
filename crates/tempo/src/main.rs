//! Tempo — native DAW frontend built on `wgpu` and a thin OS windowing shell.
//!
//! # Architecture
//! - [`platform`]: OS-specific windowing and event loop (currently macOS AppKit + `CAMetalLayer`)
//! - [`gpu`]: cross-platform `wgpu` surface configuration and frame rendering

#![warn(rustdoc::broken_intra_doc_links)]

mod gpu;
mod platform;
mod util;

fn main() {
    platform::run();
}

//! Tempo — native DAW frontend built on `wgpu` and a thin OS windowing shell.
//!
//! # Architecture
//! - [`platform`]: OS-specific windowing and event loop (currently macOS AppKit + `CAMetalLayer`)
//! - [`gpu`]: cross-platform `wgpu` surface configuration and frame rendering
//! - [`quad`]: instanced 2D quad primitive and `wgpu` render pipeline
//! - [`color`] / [`theme`]: sRGB/linear color types and centralized graphite design tokens

#![warn(rustdoc::broken_intra_doc_links)]

mod color;
mod gpu;
mod platform;
mod quad;
mod theme;
mod util;

fn main() {
    platform::run();
}

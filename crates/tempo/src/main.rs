//! Tempo — native DAW frontend built on `wgpu` and a thin OS windowing shell.
//!
//! # Architecture
//! - [`platform`]: platform-neutral event/host seam and OS windowing shell
//! - [`ui`]: arena-backed immediate-tree / retained-interaction UI framework
//! - [`app`]: platform-agnostic application state and declarative UI assembly
//! - [`gpu`]: cross-platform `wgpu` surface configuration and frame rendering
//! - [`quad`]: instanced 2D quad primitive and `wgpu` render pipeline
//! - [`color`] / [`theme`]: sRGB/linear color types and centralized graphite design tokens

#![warn(rustdoc::broken_intra_doc_links)]

mod app;
mod color;
mod gpu;
mod platform;
mod quad;
mod theme;
mod ui;
mod util;

use crate::app::App;
use crate::theme::Theme;

fn main() {
    platform::run(App::new(), Theme::WELL);
}

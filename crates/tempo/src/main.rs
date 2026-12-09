//! Tempo — native DAW frontend built on `wgpu` and a thin OS windowing shell.
//!
//! # Architecture
//! - [`platform`]: platform-neutral event/host seam and OS windowing shell
//! - [`ui`]: arena-backed immediate-tree / retained-interaction UI framework
//! - [`app`]: platform-agnostic application state and declarative UI assembly
//! - [`scene`]: explicit painter's-order multi-shader [`scene::Scene`]
//! - [`gpu`]: cross-platform `wgpu` surface configuration and frame execution
//! - [`quad`]: instanced 2D SDF quad & triangle [`quad::QuadLayer`]
//! - [`text`]: instanced `fontdue` glyph-atlas [`text::TextLayer`]
//! - [`geom`]: shared 2D logical-point geometry (`Vec2`, `Rect`, `Edges`, `ClipRect`)
//! - [`color`] / [`theme`]: sRGB/linear color types and centralized graphite design tokens

#![warn(rustdoc::broken_intra_doc_links)]

mod app;
mod color;
mod geom;
mod gpu;
mod platform;
mod quad;
mod scene;
mod text;
mod theme;
mod ui;
mod util;

use crate::app::App;
use crate::theme::Theme;

fn main() {
    platform::run(App::new(), Theme::WELL);
}

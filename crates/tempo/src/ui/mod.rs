//! Lightweight immediate-tree, retained-interaction UI framework for Tempo.
//!
//! # Responsibilities & Boundaries
//! Owns flex-like single-axis layout, clip-aware hit testing, pointer capture/dispatch, and
//! painter's-order primitive emission into [`SceneBatch`]. Intentionally decoupled from AppKit,
//! `wgpu`, and DAW domain types — every [`Element`] and [`InteractionState`] is generic over
//! application state `S`.
//!
//! # Thread Contract
//! **Main thread only.**
//!
//! # Coordinate Space
//! All layout rects, hitboxes, pointer positions, and paint primitives use **logical points**
//! (`f32`) with a top-left origin `(0, 0)`. Display `scale_factor` is applied only when snapping
//! 1-physical-pixel hairlines or rasterizing glyphs.
//!
//! # Frame Lifecycle
//! ```text
//! build tree ──► 1. layout   (measure ↑ / arrange ↓)
//!            ──► 2. prepaint (hitboxes + handlers ──► InteractionState)
//!            ──► 3. paint    (quads, waveforms, glyphs ──► SceneBatch)
//!                               └─ glyph atlas rolled over? repaint once
//! ```
//!
//! # Entrypoints
//! - Frame driver: [`render_ui_frame`]
//! - Core trait & contexts: [`Element`], [`InteractionState`], [`MeasureCx`], [`PrepaintCx`],
//!   [`PaintCx`]
//! - Built-in elements: [`Div`], [`div()`], [`canvas`], [`paint_canvas`], [`text()`]

pub mod div;
pub mod element;
mod fnv;
pub mod layout;
pub mod text;

pub use div::{Div, canvas, div, paint_canvas};
pub use element::{
    CursorHint, Element, ElementId, InteractionState, MeasureCx, Modifiers, PaintCx, PinchEvent,
    PrepaintCx, ScrollEvent,
};
pub use layout::{Align, Edges, Justify, Rect};
pub use text::text;

use crate::gpu::SceneBatch;
pub use crate::text::FontFace;
use crate::text::FontSystem;

/// Run layout, hitbox/handler collection (`prepaint`), and primitive emission (`paint`) for one frame.
///
/// `viewport_size` is in logical points `(width, height)`. If the glyph atlas rolls over during
/// `paint`, the paint pass runs a second time so every emitted glyph references post-reset UVs.
pub fn render_ui_frame<S>(
    root: &mut impl Element<S>,
    viewport_size: (f32, f32),
    scale_factor: f32,
    interaction: &mut InteractionState<S>,
    fonts: &mut FontSystem,
    scene: &mut SceneBatch,
) {
    let window_rect = Rect::new(0.0, 0.0, viewport_size.0, viewport_size.1);

    let measure_cx = MeasureCx {
        fonts,
        scale_factor,
    };
    root.measure(&measure_cx);
    root.arrange(window_rect);

    let mut prepaint_cx = PrepaintCx::new();
    root.prepaint(&mut prepaint_cx);
    let (hitboxes, handlers) = prepaint_cx.finish();
    interaction.replace_frame_data(hitboxes, handlers);

    // If the glyph atlas rolls over mid-frame, earlier glyphs hold invalidated UVs; repaint once.
    let gen_before = fonts.atlas_generation();
    scene.clear();
    let mut paint_cx = PaintCx::new(
        scene,
        fonts,
        interaction.hovered,
        interaction.active,
        scale_factor,
    );
    root.paint(&mut paint_cx);
    if fonts.atlas_generation() != gen_before {
        scene.clear();
        let mut paint_cx = PaintCx::new(
            scene,
            fonts,
            interaction.hovered,
            interaction.active,
            scale_factor,
        );
        root.paint(&mut paint_cx);
    }
}

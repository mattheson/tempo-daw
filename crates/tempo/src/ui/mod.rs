#![allow(dead_code, unused_imports)]

pub mod div;
pub mod element;
mod fnv;
pub mod layout;
pub mod text;

pub use div::{Div, canvas, div};
pub use element::{
    CursorHint, Element, ElementId, InteractionState, MeasureCx, Modifiers, PaintCx, PinchEvent,
    PointerEvent, PrepaintCx, ScrollEvent,
};
pub use layout::{Align, Edges, Justify, Rect};
pub use text::{Text, text};

use crate::quad::QuadBatch;
use crate::text::{FontSystem, GlyphBatch};
use crate::waveform::WaveformBatch;

/// Run layout, hitbox/handler collection (`prepaint`), and primitive emission (`paint`).
#[allow(clippy::too_many_arguments)]
pub fn render_ui_frame<S>(
    root: &mut impl Element<S>,
    viewport_size: (f32, f32),
    scale_factor: f32,
    interaction: &mut InteractionState<S>,
    fonts: &mut FontSystem,
    quads: &mut QuadBatch,
    waveforms: &mut WaveformBatch,
    glyphs: &mut GlyphBatch,
) {
    let window_rect = Rect::new(0.0, 0.0, viewport_size.0, viewport_size.1);

    // 1. Layout: bottom-up intrinsic measure, then top-down bounds assignment.
    let measure_cx = MeasureCx {
        fonts,
        scale_factor,
    };
    root.measure(&measure_cx);
    root.arrange(window_rect);

    // 2. Prepaint: collect hitboxes and local event handlers in paint order.
    let mut prepaint_cx = PrepaintCx::new();
    root.prepaint(&mut prepaint_cx);
    let (hitboxes, handlers) = prepaint_cx.finish();
    interaction.replace_frame_data(hitboxes, handlers);

    // 3. Paint: emit quads, waveforms, and glyphs using finalized bounds and updated hover/active state.
    quads.clear();
    waveforms.clear();
    glyphs.clear();
    let mut paint_cx = PaintCx::new(
        quads,
        waveforms,
        glyphs,
        fonts,
        interaction.hovered,
        interaction.active,
        scale_factor,
    );
    root.paint(&mut paint_cx);
}

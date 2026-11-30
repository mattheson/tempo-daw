#![allow(dead_code)]

pub mod div;
pub mod element;
mod fnv;
pub mod layout;

pub use div::{Div, canvas, div};
pub use element::{Element, ElementId, InteractionState, PaintCx, PrepaintCx};
pub use layout::{Align, Edges, Rect};

use crate::quad::QuadBatch;

/// Run layout, hitbox collection (`prepaint`), and quad emission (`paint`) for a root element.
pub fn render_ui_frame(
    root: &mut impl Element,
    viewport_size: (f32, f32),
    scale_factor: f32,
    interaction: &mut InteractionState,
    quads: &mut QuadBatch,
) {
    let window_rect = Rect::new(0.0, 0.0, viewport_size.0, viewport_size.1);

    // 1. Layout: bottom-up intrinsic measure, then top-down bounds assignment.
    root.measure();
    root.arrange(window_rect);

    // 2. Prepaint: collect hitboxes in paint order with active clip rects.
    let mut prepaint_cx = PrepaintCx::new();
    root.prepaint(&mut prepaint_cx);
    interaction.replace_hitboxes(prepaint_cx.finish());

    // 3. Paint: emit quads using finalized bounds and updated hover/active state.
    quads.clear();
    let mut paint_cx = PaintCx::new(quads, interaction, scale_factor);
    root.paint(&mut paint_cx);
}

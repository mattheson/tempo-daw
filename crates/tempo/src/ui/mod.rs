#![allow(dead_code, unused_imports)]

pub mod div;
pub mod element;
mod fnv;
pub mod layout;

pub use div::{Div, canvas, div};
pub use element::{
    Element, ElementId, InteractionState, PaintCx, PinchEvent, PointerEvent, PrepaintCx,
    ScrollEvent,
};
pub use layout::{Align, Edges, Rect};

use crate::quad::QuadBatch;

/// Run layout, hitbox/handler collection (`prepaint`), and quad emission (`paint`) for a root element.
pub fn render_ui_frame<S>(
    root: &mut impl Element<S>,
    viewport_size: (f32, f32),
    scale_factor: f32,
    interaction: &mut InteractionState<S>,
    quads: &mut QuadBatch,
) {
    let window_rect = Rect::new(0.0, 0.0, viewport_size.0, viewport_size.1);

    // 1. Layout: bottom-up intrinsic measure, then top-down bounds assignment.
    root.measure();
    root.arrange(window_rect);

    // 2. Prepaint: collect hitboxes and local event handlers in paint order.
    let mut prepaint_cx = PrepaintCx::new();
    root.prepaint(&mut prepaint_cx);
    let (hitboxes, handlers) = prepaint_cx.finish();
    interaction.replace_frame_data(hitboxes, handlers);

    // 3. Paint: emit quads using finalized bounds and updated hover/active state.
    quads.clear();
    let mut paint_cx = PaintCx::new(quads, interaction.hovered, interaction.active, scale_factor);
    root.paint(&mut paint_cx);
}

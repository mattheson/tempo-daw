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

/// Run layout, hitbox/handler collection (`prepaint`), and primitive emission (`paint`).
pub fn render_ui_frame<S>(
    root: &mut impl Element<S>,
    viewport_size: (f32, f32),
    scale_factor: f32,
    interaction: &mut InteractionState<S>,
    fonts: &mut FontSystem,
    scene: &mut SceneBatch,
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

    // 3. Paint: emit painter's-order quads, waveforms, and glyphs.
    // If the glyph atlas rolls over mid-frame, repaint once so all glyphs reference post-reset UVs.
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

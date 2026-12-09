//! Arena-backed immediate-tree / retained-interaction UI framework for Tempo.
//!
//! # Responsibilities & Boundaries
//! Owns 2D flex layout ([`layout`]), retained pointer/focus hit-testing ([`interaction`]), and the
//! persistent flat-`Vec` node arena ([`tree`]). Completely decoupled from OS windowing, `wgpu`,
//! and DAW domain types — every tree and handler is generic over application state `S`.
//!
//! # Thread Contract
//! **Main thread only.**
//!
//! # Coordinate Space
//! All sizes, positions, hitboxes, and clip rects are in **logical points** (`f32`, top-left
//! origin, Y-down).
//!
//! # Frame Lifecycle
//! ```text
//! UiTree::render(&state, viewport_size, scale, &mut interaction, &mut scene, |ui| ...)
//!   1. Build    ──► writes flat `Vec<Node<S>>` via intrusive child indices (reusing capacity)
//!   2. Layout   ──► bottom-up intrinsic measure, top-down `arrange_children` into `Node::bounds`
//!   3. Prepaint ──► collects hitboxes + handlers into `InteractionState` (reusing buffers)
//!   4. Paint    ──► emits clipped primitives into registered `GpuLayer`s on `Scene`
//! ```

mod interaction;
mod layout;
mod tree;

#[allow(unused_imports)]
pub use crate::geom::{Edges, Rect, Vec2};
#[allow(unused_imports)]
pub use interaction::{
    ElementHandlers, ElementId, Hitbox, InteractionState, PaintCx, PinchEvent, PointerEvent,
    PrepaintCx, ScrollEvent,
};
#[allow(unused_imports)]
pub use layout::{Align, Axis, Justify, LayoutStyle, Size};
#[allow(unused_imports)]
pub use tree::{Div, DivId, Text, TextStyle, Ui, UiTree, div, text, text_style};

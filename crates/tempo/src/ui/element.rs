use std::hash::Hash;

use crate::quad::{ClipRect, QuadBatch};
use crate::ui::fnv::FnvHasher;
use crate::ui::layout::{LayoutStyle, Rect};

/// Stable lightweight identifier for interactive UI elements (buttons, clips, ruler, etc.).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ElementId(pub u64);

impl ElementId {
    pub fn new(key: impl Hash) -> Self {
        Self(FnvHasher::hash_one(key))
    }
}

/// Interactive region recorded during prepaint along with its active clip rect.
#[derive(Clone, Copy, Debug)]
pub struct Hitbox {
    pub id: ElementId,
    pub bounds: Rect,
    pub clip: ClipRect,
}

impl Hitbox {
    pub fn contains(self, x: f32, y: f32) -> bool {
        self.bounds.contains(x, y)
            && x >= self.clip.min_x
            && x <= self.clip.max_x
            && y >= self.clip.min_y
            && y <= self.clip.max_y
    }
}

/// Pointer hover and active mouse-capture state across frames.
#[derive(Default, Debug)]
pub struct InteractionState {
    pub cursor: Option<(f32, f32)>,
    pub hovered: Option<ElementId>,
    pub active: Option<ElementId>,
    pub drag_origin: Option<(f32, f32)>,
    hitboxes: Vec<Hitbox>,
}

impl InteractionState {
    /// Find the top-most hitbox under `(x, y)` (walked back-to-front in paint order).
    pub fn hit_test(&self, x: f32, y: f32) -> Option<ElementId> {
        self.hitboxes
            .iter()
            .rev()
            .find(|hb| hb.contains(x, y))
            .map(|hb| hb.id)
    }

    pub fn is_hovered(&self, id: ElementId) -> bool {
        self.hovered == Some(id)
    }

    pub fn is_active(&self, id: ElementId) -> bool {
        self.active == Some(id)
    }

    pub fn on_cursor_moved(&mut self, pos: (f32, f32)) {
        self.cursor = Some(pos);
        self.hovered = self.hit_test(pos.0, pos.1);
    }

    pub fn on_cursor_left(&mut self) {
        self.cursor = None;
        self.hovered = None;
    }

    /// Capture the top-most hitbox on left mouse press. Returns the captured `ElementId`.
    pub fn on_left_press(&mut self) -> Option<ElementId> {
        let pos = self.cursor?;
        let hit = self.hit_test(pos.0, pos.1);
        self.hovered = hit;
        self.active = hit;
        self.drag_origin = Some(pos);
        hit
    }

    /// Finish a left mouse press. Returns `Some(id)` if a full click occurred (pressed & released on same ID).
    pub fn on_left_release(&mut self) -> Option<ElementId> {
        let hit = self.cursor.and_then(|(x, y)| self.hit_test(x, y));
        self.hovered = hit;
        let clicked = match (self.active, hit) {
            (Some(a), Some(h)) if a == h => Some(a),
            _ => None,
        };
        self.active = None;
        self.drag_origin = None;
        clicked
    }

    pub(crate) fn replace_hitboxes(&mut self, hitboxes: Vec<Hitbox>) {
        self.hitboxes = hitboxes;
        // Re-evaluate hover against this frame's hitboxes so scroll updates hover immediately.
        self.hovered = self.cursor.and_then(|(x, y)| self.hit_test(x, y));
    }
}

/// Context passed into `prepaint` to register hitboxes under the active clip stack.
pub struct PrepaintCx {
    hitboxes: Vec<Hitbox>,
    clip_stack: Vec<ClipRect>,
}

impl PrepaintCx {
    pub fn new() -> Self {
        Self {
            hitboxes: Vec::with_capacity(64),
            clip_stack: vec![ClipRect::UNCLIPPED],
        }
    }

    pub fn current_clip(&self) -> ClipRect {
        *self.clip_stack.last().unwrap_or(&ClipRect::UNCLIPPED)
    }

    pub fn push_clip(&mut self, rect: Rect) {
        let next = self.current_clip().intersect(rect.to_clip_rect());
        self.clip_stack.push(next);
    }

    pub fn pop_clip(&mut self) {
        if self.clip_stack.len() > 1 {
            self.clip_stack.pop();
        }
    }

    pub fn insert_hitbox(&mut self, id: ElementId, bounds: Rect) {
        let clip = self.current_clip();
        if !clip.is_empty() && bounds.w > 0.0 && bounds.h > 0.0 {
            self.hitboxes.push(Hitbox { id, bounds, clip });
        }
    }

    pub fn finish(self) -> Vec<Hitbox> {
        self.hitboxes
    }
}

/// Context passed into `paint` to emit quads under the active clip stack.
pub struct PaintCx<'a> {
    pub quads: &'a mut QuadBatch,
    pub interaction: &'a InteractionState,
    pub scale_factor: f32,
    clip_stack: Vec<ClipRect>,
}

impl<'a> PaintCx<'a> {
    pub fn new(
        quads: &'a mut QuadBatch,
        interaction: &'a InteractionState,
        scale_factor: f32,
    ) -> Self {
        Self {
            quads,
            interaction,
            scale_factor,
            clip_stack: vec![ClipRect::UNCLIPPED],
        }
    }

    pub fn current_clip(&self) -> ClipRect {
        *self.clip_stack.last().unwrap_or(&ClipRect::UNCLIPPED)
    }

    pub fn push_clip(&mut self, rect: Rect) {
        let next = self.current_clip().intersect(rect.to_clip_rect());
        self.clip_stack.push(next);
    }

    pub fn pop_clip(&mut self) {
        if self.clip_stack.len() > 1 {
            self.clip_stack.pop();
        }
    }

    pub fn is_hovered(&self, id: ElementId) -> bool {
        self.interaction.is_hovered(id)
    }

    pub fn is_active(&self, id: ElementId) -> bool {
        self.interaction.is_active(id)
    }
}

/// Three-phase UI element lifecycle: layout (`measure`/`arrange`), `prepaint`, and `paint`.
pub trait Element {
    fn layout_style(&self) -> LayoutStyle;
    fn measure(&mut self) -> (f32, f32);
    fn arrange(&mut self, bounds: Rect);
    fn prepaint(&mut self, cx: &mut PrepaintCx);
    fn paint(&mut self, cx: &mut PaintCx);
}

pub type AnyElement<'a> = Box<dyn Element + 'a>;

//! Retained pointer/focus interaction state, clip stack, and prepaint/paint contexts.

use std::collections::HashMap;
use std::hash::Hash;

use crate::color::Color;
use crate::platform::{CursorHint, Modifiers};
use crate::quad::{Direction, QuadInstance};
use crate::scene::{ClipRect, Scene};
use crate::text::FontFace;
use crate::ui::layout::Rect;
use crate::util::fnv1a_hash;

/// Stable lightweight identifier for interactive UI elements (64-bit FNV-1a hash).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ElementId(pub u64);

impl ElementId {
    pub fn new(key: impl Hash) -> Self {
        Self(fnv1a_hash(key))
    }
}

/// Interactive region recorded during prepaint along with its active [`ClipRect`].
#[derive(Clone, Copy, Debug)]
pub struct Hitbox {
    pub id: ElementId,
    pub bounds: Rect,
    pub clip: ClipRect,
}

impl Hitbox {
    /// True when `(x, y)` lies inside both `bounds` and `clip` (half-open logical points).
    pub fn contains(self, x: f32, y: f32) -> bool {
        self.bounds.contains(x, y)
            && x >= self.clip.min_x
            && x < self.clip.max_x
            && y >= self.clip.min_y
            && y < self.clip.max_y
    }
}

/// Pointer position, per-event delta, modifiers, and target bounds in top-left logical points.
#[derive(Clone, Copy, Debug)]
#[allow(dead_code)]
pub struct PointerEvent {
    pub x: f32,
    pub y: f32,
    pub dx: f32,
    pub dy: f32,
    pub modifiers: Modifiers,
    pub bounds: Rect,
}

/// Scroll event at logical cursor position `(x, y)` with logical-point deltas `(dx, dy)`.
#[derive(Clone, Copy, Debug)]
#[allow(dead_code)]
pub struct ScrollEvent {
    pub x: f32,
    pub y: f32,
    pub dx: f32,
    pub dy: f32,
    pub modifiers: Modifiers,
    pub bounds: Rect,
}

/// Trackpad pinch gesture at logical cursor position `(x, y)`.
#[derive(Clone, Copy, Debug)]
#[allow(dead_code)]
pub struct PinchEvent {
    pub x: f32,
    pub y: f32,
    pub delta: f32,
    pub modifiers: Modifiers,
    pub bounds: Rect,
}

pub(crate) type PointerHandler<S> = Box<dyn FnMut(PointerEvent, &mut S)>;
pub(crate) type ClickHandler<S> = Box<dyn FnMut(&mut S)>;
pub(crate) type ScrollHandler<S> = Box<dyn FnMut(ScrollEvent, &mut S)>;
pub(crate) type PinchHandler<S> = Box<dyn FnMut(PinchEvent, &mut S)>;

/// Event callbacks and cursor hint registered for one [`ElementId`] during prepaint.
pub struct ElementHandlers<S> {
    pub(crate) on_mouse_down: Option<PointerHandler<S>>,
    pub(crate) on_drag: Option<PointerHandler<S>>,
    pub(crate) on_middle_drag: Option<PointerHandler<S>>,
    pub(crate) on_click: Option<ClickHandler<S>>,
    pub(crate) on_scroll: Option<ScrollHandler<S>>,
    pub(crate) on_pinch: Option<PinchHandler<S>>,
    pub(crate) cursor: CursorHint,
}

impl<S> Default for ElementHandlers<S> {
    fn default() -> Self {
        Self {
            on_mouse_down: None,
            on_drag: None,
            on_middle_drag: None,
            on_click: None,
            on_scroll: None,
            on_pinch: None,
            cursor: CursorHint::Default,
        }
    }
}

/// Shared hierarchical [`ClipRect`] stack (reusable across frames via [`ClipStack::reset`]).
pub(crate) struct ClipStack {
    stack: Vec<ClipRect>,
}

impl ClipStack {
    pub(crate) fn new() -> Self {
        Self {
            stack: vec![ClipRect::UNCLIPPED],
        }
    }

    pub(crate) fn reset(&mut self) {
        self.stack.clear();
        self.stack.push(ClipRect::UNCLIPPED);
    }

    pub(crate) fn current(&self) -> ClipRect {
        *self.stack.last().unwrap_or(&ClipRect::UNCLIPPED)
    }

    pub(crate) fn push(&mut self, rect: Rect) {
        let next = intersect_clip(self.current(), rect.to_clip_rect());
        self.stack.push(next);
    }

    pub(crate) fn pop(&mut self) {
        debug_assert!(self.stack.len() > 1, "unbalanced ClipStack::pop");
        if self.stack.len() > 1 {
            self.stack.pop();
        }
    }
}

fn intersect_clip(a: ClipRect, b: ClipRect) -> ClipRect {
    ClipRect {
        min_x: a.min_x.max(b.min_x),
        min_y: a.min_y.max(b.min_y),
        max_x: a.max_x.min(b.max_x),
        max_y: a.max_y.min(b.max_y),
    }
}

/// Minimum pointer travel in logical points before a draggable press transitions into a drag.
const DRAG_THRESHOLD_PT: f32 = 3.0;

/// Retained pointer hover, active capture, drag, and hitbox/handler tables across frames.
///
/// Reuses its `hitboxes` and `handlers` allocations across frames via [`PrepaintCx`].
pub struct InteractionState<S> {
    cursor: Option<(f32, f32)>,
    pub(crate) hovered: Option<ElementId>,
    pub(crate) active: Option<ElementId>,
    middle_active: Option<ElementId>,
    drag_origin: Option<(f32, f32)>,
    dragging: bool,
    active_bounds: Option<Rect>,
    middle_bounds: Option<Rect>,
    hitboxes: Vec<Hitbox>,
    handlers: HashMap<ElementId, ElementHandlers<S>>,
}

impl<S> Default for InteractionState<S> {
    fn default() -> Self {
        Self {
            cursor: None,
            hovered: None,
            active: None,
            middle_active: None,
            drag_origin: None,
            dragging: false,
            active_bounds: None,
            middle_bounds: None,
            hitboxes: Vec::with_capacity(64),
            handlers: HashMap::with_capacity(64),
        }
    }
}

#[allow(dead_code)]
impl<S> InteractionState<S> {
    /// Prepare for a new prepaint pass, reusing `hitboxes`, `handlers`, and `clips` while saving
    /// only active drag handlers (never `on_click` / `on_mouse_down`) in case a dragged element is
    /// culled off-screen this frame.
    pub(crate) fn begin_prepaint<'a>(
        &'a mut self,
        clips: &'a mut ClipStack,
    ) -> (PrepaintCx<'a, S>, SavedDragCapture<S>) {
        let saved_active = self.active.and_then(|id| {
            let h = self.handlers.get_mut(&id)?;
            Some((id, h.on_drag.take()?, h.cursor))
        });
        let saved_middle = self.middle_active.and_then(|id| {
            let h = self.handlers.get_mut(&id)?;
            Some((id, h.on_middle_drag.take()?, h.cursor))
        });
        self.hitboxes.clear();
        self.handlers.clear();
        clips.reset();
        let cx = PrepaintCx {
            hitboxes: &mut self.hitboxes,
            handlers: &mut self.handlers,
            clips,
        };
        (
            cx,
            SavedDragCapture {
                saved_active,
                saved_middle,
            },
        )
    }

    pub(crate) fn finish_prepaint(&mut self, saved: SavedDragCapture<S>) {
        // Only restore a saved drag callback when the captured element was actually culled from
        // this frame — never resurrect stale handlers on a live element that dropped them.
        if let Some((id, on_drag, cursor)) = saved.saved_active {
            if self.bounds_of(id).is_none() {
                let entry = self.handlers.entry(id).or_default();
                entry.on_drag.get_or_insert(on_drag);
                entry.cursor = cursor;
            }
        }
        if let Some((id, on_middle_drag, cursor)) = saved.saved_middle {
            if self.bounds_of(id).is_none() {
                let entry = self.handlers.entry(id).or_default();
                entry.on_middle_drag.get_or_insert(on_middle_drag);
                entry.cursor = cursor;
            }
        }
        if let Some(id) = self.active {
            if let Some(b) = self.bounds_of(id) {
                self.active_bounds = Some(b);
            }
        }
        if let Some(id) = self.middle_active {
            if let Some(b) = self.bounds_of(id) {
                self.middle_bounds = Some(b);
            }
        }
        self.hovered = self.compute_hovered();
    }

    pub fn bounds_of(&self, id: ElementId) -> Option<Rect> {
        self.hitboxes
            .iter()
            .rev()
            .find(|hb| hb.id == id)
            .map(|hb| hb.bounds)
    }

    pub fn has_active_capture(&self) -> bool {
        self.active.is_some() || self.middle_active.is_some()
    }

    /// Topmost interactive hitbox under `pos` (reverse paint order).
    pub fn hit_test(&self, pos: (f32, f32)) -> Option<Hitbox> {
        self.hitboxes
            .iter()
            .rev()
            .find(|hb| hb.contains(pos.0, pos.1))
            .copied()
    }

    pub fn cursor_hint(&self) -> CursorHint {
        if let Some(id) = self.active {
            if let Some(h) = self.handlers.get(&id) {
                return h.cursor;
            }
        }
        if let Some(id) = self.middle_active {
            if let Some(h) = self.handlers.get(&id) {
                return h.cursor;
            }
        }
        if let Some(id) = self.hovered {
            if let Some(h) = self.handlers.get(&id) {
                return h.cursor;
            }
        }
        CursorHint::Default
    }

    fn compute_hovered(&self) -> Option<ElementId> {
        let pos = self.cursor?;
        let hit = self.hit_test(pos).map(|hb| hb.id);
        // Suppress hover bleed onto unrelated widgets while a left-button press is captured.
        if let Some(active) = self.active {
            if hit == Some(active) {
                Some(active)
            } else {
                None
            }
        } else {
            hit
        }
    }

    fn active_has_drag_handler(&self) -> bool {
        self.active
            .and_then(|id| self.handlers.get(&id))
            .is_some_and(|h| h.on_drag.is_some())
    }

    /// Process cursor motion; returns `true` when hover or an active drag changed state.
    pub fn on_cursor_moved(
        &mut self,
        pos: (f32, f32),
        modifiers: Modifiers,
        state: &mut S,
    ) -> bool {
        let prev = self.cursor.unwrap_or(pos);
        let prev_hovered = self.hovered;
        self.cursor = Some(pos);
        self.hovered = self.compute_hovered();

        let dx = pos.0 - prev.0;
        let dy = pos.1 - prev.1;
        let moved = dx.abs() > 1e-4 || dy.abs() > 1e-4;
        let mut dirty = self.hovered != prev_hovered;

        if let Some(id) = self.active {
            let has_drag = self.active_has_drag_handler();
            let mut started_drag = false;
            if has_drag && !self.dragging {
                if let Some((ox, oy)) = self.drag_origin {
                    let dist_sq = (pos.0 - ox) * (pos.0 - ox) + (pos.1 - oy) * (pos.1 - oy);
                    if dist_sq >= DRAG_THRESHOLD_PT * DRAG_THRESHOLD_PT {
                        self.dragging = true;
                        started_drag = true;
                    }
                }
            }
            if self.dragging && (moved || started_drag) {
                // Deliver accumulated travel from `drag_origin` when crossing the threshold so
                // total delivered drag distance does not depend on OS motion event coalescing.
                let (drag_dx, drag_dy) = if started_drag {
                    if let Some((ox, oy)) = self.drag_origin {
                        (pos.0 - ox, pos.1 - oy)
                    } else {
                        (dx, dy)
                    }
                } else {
                    (dx, dy)
                };
                let bounds = self
                    .bounds_of(id)
                    .or(self.active_bounds)
                    .unwrap_or_default();
                if let Some(cb) = self.handlers.get_mut(&id).and_then(|h| h.on_drag.as_mut()) {
                    cb(
                        PointerEvent {
                            x: pos.0,
                            y: pos.1,
                            dx: drag_dx,
                            dy: drag_dy,
                            modifiers,
                            bounds,
                        },
                        state,
                    );
                    dirty = true;
                }
            }
        }

        if let Some(id) = self.middle_active {
            if moved {
                let bounds = self
                    .bounds_of(id)
                    .or(self.middle_bounds)
                    .unwrap_or_default();
                if let Some(cb) = self
                    .handlers
                    .get_mut(&id)
                    .and_then(|h| h.on_middle_drag.as_mut())
                {
                    cb(
                        PointerEvent {
                            x: pos.0,
                            y: pos.1,
                            dx,
                            dy,
                            modifiers,
                            bounds,
                        },
                        state,
                    );
                    dirty = true;
                }
            }
        }

        dirty
    }

    /// Clear hover when the cursor leaves the window (keeping active drags alive).
    pub fn on_cursor_left(&mut self) -> bool {
        let had = self.hovered.is_some();
        self.cursor = None;
        self.hovered = None;
        had
    }

    /// Capture the topmost hitbox under `pos` on left press; returns `true` if a hitbox matched.
    pub fn on_left_press(&mut self, pos: (f32, f32), modifiers: Modifiers, state: &mut S) -> bool {
        self.cursor = Some(pos);
        let Some(hit) = self.hit_test(pos) else {
            self.active = None;
            self.drag_origin = None;
            self.dragging = false;
            self.active_bounds = None;
            return false;
        };

        self.active = Some(hit.id);
        self.drag_origin = Some(pos);
        self.dragging = false;
        self.active_bounds = Some(hit.bounds);
        self.hovered = Some(hit.id);

        if let Some(cb) = self
            .handlers
            .get_mut(&hit.id)
            .and_then(|h| h.on_mouse_down.as_mut())
        {
            cb(
                PointerEvent {
                    x: pos.0,
                    y: pos.1,
                    dx: 0.0,
                    dy: 0.0,
                    modifiers,
                    bounds: hit.bounds,
                },
                state,
            );
        }
        true
    }

    /// Release left capture, firing `on_click` if the pointer is still over the captured hitbox
    /// and did not transition into a drag. Returns `true` if state changed.
    pub fn on_left_release(&mut self, pos: (f32, f32), state: &mut S) -> bool {
        self.cursor = Some(pos);
        let Some(id) = self.active.take() else {
            return false;
        };
        let was_dragging = self.dragging;
        self.drag_origin = None;
        self.dragging = false;
        self.active_bounds = None;

        if !was_dragging && self.hit_test(pos).is_some_and(|hb| hb.id == id) {
            if let Some(cb) = self.handlers.get_mut(&id).and_then(|h| h.on_click.as_mut()) {
                cb(state);
            }
        }
        self.hovered = self.compute_hovered();
        true
    }

    fn topmost_hitbox(
        &self,
        pos: (f32, f32),
        pred: impl Fn(&ElementHandlers<S>) -> bool,
    ) -> Option<Hitbox> {
        self.hitboxes
            .iter()
            .rev()
            .find(|hb| hb.contains(pos.0, pos.1) && self.handlers.get(&hb.id).is_some_and(&pred))
            .copied()
    }

    /// Capture the topmost hitbox supporting `on_middle_drag` under `pos`.
    pub fn on_middle_press(&mut self, pos: (f32, f32)) -> bool {
        self.cursor = Some(pos);
        if let Some(hb) = self.topmost_hitbox(pos, |h| h.on_middle_drag.is_some()) {
            self.middle_active = Some(hb.id);
            self.middle_bounds = Some(hb.bounds);
            true
        } else {
            false
        }
    }

    pub fn on_middle_release(&mut self) -> bool {
        let had = self.middle_active.take().is_some();
        self.middle_bounds = None;
        self.hovered = self.compute_hovered();
        had
    }

    /// Cancel any active pointer capture without firing `on_click` (e.g. on focus loss).
    pub fn cancel_active(&mut self) -> bool {
        let had_left = self.active.take().is_some();
        let had_middle = self.middle_active.take().is_some();
        self.drag_origin = None;
        self.dragging = false;
        self.active_bounds = None;
        self.middle_bounds = None;
        self.hovered = self.compute_hovered();
        had_left || had_middle
    }

    /// Dispatch a scroll event to the topmost hitbox under `pos` that registered `on_scroll`.
    pub fn on_scroll(
        &mut self,
        pos: (f32, f32),
        dx: f32,
        dy: f32,
        modifiers: Modifiers,
        state: &mut S,
    ) -> bool {
        self.cursor = Some(pos);
        let Some(hb) = self.topmost_hitbox(pos, |h| h.on_scroll.is_some()) else {
            return false;
        };
        if let Some(cb) = self
            .handlers
            .get_mut(&hb.id)
            .and_then(|h| h.on_scroll.as_mut())
        {
            cb(
                ScrollEvent {
                    x: pos.0,
                    y: pos.1,
                    dx,
                    dy,
                    modifiers,
                    bounds: hb.bounds,
                },
                state,
            );
            return true;
        }
        false
    }

    /// Dispatch a pinch gesture to the topmost hitbox under `pos` that registered `on_pinch`.
    pub fn on_pinch(
        &mut self,
        pos: (f32, f32),
        delta: f32,
        modifiers: Modifiers,
        state: &mut S,
    ) -> bool {
        self.cursor = Some(pos);
        let Some(hb) = self.topmost_hitbox(pos, |h| h.on_pinch.is_some()) else {
            return false;
        };
        if let Some(cb) = self
            .handlers
            .get_mut(&hb.id)
            .and_then(|h| h.on_pinch.as_mut())
        {
            cb(
                PinchEvent {
                    x: pos.0,
                    y: pos.1,
                    delta,
                    modifiers,
                    bounds: hb.bounds,
                },
                state,
            );
            return true;
        }
        false
    }
}

/// Drag-only capture state preserved across a prepaint pass if the captured element is culled.
///
/// Storing only `PointerHandler` (never `on_click` / `on_mouse_down`) makes it impossible for
/// culled-drag preservation to resurrect a removed click handler on a live element.
pub(crate) struct SavedDragCapture<S> {
    saved_active: Option<(ElementId, PointerHandler<S>, CursorHint)>,
    saved_middle: Option<(ElementId, PointerHandler<S>, CursorHint)>,
}

/// Context passed during the prepaint pass to record hitboxes and event handlers in paint order.
pub struct PrepaintCx<'a, S> {
    hitboxes: &'a mut Vec<Hitbox>,
    handlers: &'a mut HashMap<ElementId, ElementHandlers<S>>,
    clips: &'a mut ClipStack,
}

#[allow(dead_code)]
impl<S> PrepaintCx<'_, S> {
    pub fn push_clip(&mut self, rect: Rect) {
        self.clips.push(rect);
    }

    pub fn pop_clip(&mut self) {
        self.clips.pop();
    }

    pub fn insert_hitbox(&mut self, id: ElementId, bounds: Rect) {
        debug_assert!(
            !self.hitboxes.iter().any(|h| h.id == id),
            "duplicate ElementId ({:#x}) registered in the same frame",
            id.0
        );
        self.hitboxes.push(Hitbox {
            id,
            bounds,
            clip: self.clips.current(),
        });
    }

    pub fn handlers_mut(&mut self, id: ElementId) -> &mut ElementHandlers<S> {
        self.handlers.entry(id).or_default()
    }

    pub(crate) fn insert_handlers(&mut self, id: ElementId, handlers: ElementHandlers<S>) {
        self.handlers.insert(id, handlers);
    }

    pub fn set_cursor(&mut self, id: ElementId, cursor: CursorHint) {
        self.handlers_mut(id).cursor = cursor;
    }

    pub fn on_mouse_down(&mut self, id: ElementId, f: impl FnMut(PointerEvent, &mut S) + 'static) {
        self.handlers_mut(id).on_mouse_down = Some(Box::new(f));
    }

    pub fn on_drag(&mut self, id: ElementId, f: impl FnMut(PointerEvent, &mut S) + 'static) {
        self.handlers_mut(id).on_drag = Some(Box::new(f));
    }

    pub fn on_middle_drag(
        &mut self,
        id: ElementId,
        f: impl FnMut(PointerEvent, &mut S) + 'static,
    ) {
        self.handlers_mut(id).on_middle_drag = Some(Box::new(f));
    }

    pub fn on_click(&mut self, id: ElementId, f: impl FnMut(&mut S) + 'static) {
        self.handlers_mut(id).on_click = Some(Box::new(f));
    }

    pub fn on_scroll(&mut self, id: ElementId, f: impl FnMut(ScrollEvent, &mut S) + 'static) {
        self.handlers_mut(id).on_scroll = Some(Box::new(f));
    }

    pub fn on_pinch(&mut self, id: ElementId, f: impl FnMut(PinchEvent, &mut S) + 'static) {
        self.handlers_mut(id).on_pinch = Some(Box::new(f));
    }
}

/// Context passed during the paint pass to emit clipped primitives into [`Scene`] in logical points.
pub struct PaintCx<'a> {
    scene: &'a mut Scene,
    clips: &'a mut ClipStack,
    hovered: Option<ElementId>,
    active: Option<ElementId>,
    /// Display backing scale factor (`physical_px / logical_pt`).
    #[allow(dead_code)]
    pub scale_factor: f32,
}

#[allow(dead_code)]
impl<'a> PaintCx<'a> {
    pub(crate) fn new(
        scene: &'a mut Scene,
        clips: &'a mut ClipStack,
        hovered: Option<ElementId>,
        active: Option<ElementId>,
        scale_factor: f32,
    ) -> Self {
        clips.reset();
        Self {
            scene,
            clips,
            hovered,
            active,
            scale_factor,
        }
    }

    pub fn is_hovered(&self, id: ElementId) -> bool {
        self.hovered == Some(id)
    }

    pub fn is_active(&self, id: ElementId) -> bool {
        self.active == Some(id)
    }

    pub fn push_clip(&mut self, rect: Rect) {
        self.clips.push(rect);
    }

    pub fn pop_clip(&mut self) {
        self.clips.pop();
    }

    pub fn current_clip(&self) -> ClipRect {
        self.clips.current()
    }

    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, fill: Color) {
        let clip = self.clips.current();
        self.scene.draw_quads(|q| {
            q.push(QuadInstance::rect(x, y, w, h, fill).with_clip(clip));
        });
    }

    pub fn fill_rounded_rect(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, fill: Color) {
        self.rounded_rect(x, y, w, h, radius, fill, 0.0, Color::TRANSPARENT);
    }

    pub fn rounded_rect(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        fill: Color,
        border_width: f32,
        border_color: Color,
    ) {
        let clip = self.clips.current();
        self.scene.draw_quads(|q| {
            q.push(
                QuadInstance::rect(x, y, w, h, fill)
                    .with_radius(radius)
                    .with_border(border_width, border_color)
                    .with_clip(clip),
            );
        });
    }

    pub fn triangle(&mut self, x: f32, y: f32, w: f32, h: f32, dir: Direction, fill: Color) {
        let clip = self.clips.current();
        self.scene.draw_quads(|q| {
            q.push(QuadInstance::triangle(x, y, w, h, dir, fill).with_clip(clip));
        });
    }

    /// Measure single-line `(width, height)` in logical points at the current `scale_factor`.
    pub fn measure_text(&self, text: &str, size_logical: f32, face: FontFace) -> (f32, f32) {
        self.scene
            .text()
            .measure_text(text, size_logical, face, self.scale_factor)
    }

    /// Emit clipped single-line text at top-left logical `(x, y)` into [`TextLayer`](crate::text::TextLayer).
    pub fn text(
        &mut self,
        x: f32,
        y: f32,
        text: &str,
        size_logical: f32,
        face: FontFace,
        color: Color,
    ) {
        let clip = self.clips.current();
        let scale = self.scale_factor;
        self.scene.draw_text(|t| {
            t.push_text(x, y, text, size_logical, face, scale, color, clip);
        });
    }

    /// Emit clipped single-line text truncated with `'…'` to fit within `max_width` logical points.
    #[allow(clippy::too_many_arguments)]
    pub fn text_ellipsis(
        &mut self,
        x: f32,
        y: f32,
        max_width: f32,
        text: &str,
        size_logical: f32,
        face: FontFace,
        color: Color,
    ) {
        let clip = self.clips.current();
        let scale = self.scale_factor;
        self.scene.draw_text(|t| {
            t.push_text_ellipsis(
                x,
                y,
                max_width,
                text,
                size_logical,
                face,
                scale,
                color,
                clip,
            );
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_drag_survives_frame_culling() {
        let mut inter = InteractionState::<i32>::default();
        let mut clips = ClipStack::new();
        let mut state = 0i32;
        let id = ElementId::new("drag_target");

        {
            let (mut pp, saved) = inter.begin_prepaint(&mut clips);
            pp.insert_hitbox(id, Rect::new(0.0, 0.0, 40.0, 20.0));
            pp.on_drag(id, |ev, s: &mut i32| *s += ev.dx as i32);
            inter.finish_prepaint(saved);
        }

        assert!(inter.on_left_press((10.0, 10.0), Modifiers::default(), &mut state));
        inter.on_cursor_moved((20.0, 10.0), Modifiers::default(), &mut state);
        assert_eq!(state, 10);

        // Next frame culls the element completely (empty prepaint).
        let (_, saved) = inter.begin_prepaint(&mut clips);
        inter.finish_prepaint(saved);
        inter.on_cursor_moved((35.0, 10.0), Modifiers::default(), &mut state);
        assert_eq!(state, 25);
    }

    #[test]
    fn click_tolerates_jitter_suppresses_hover_bleed_and_cancels_on_focus_loss() {
        let mut inter = InteractionState::<i32>::default();
        let mut clips = ClipStack::new();
        let mut state = 0i32;
        let btn = ElementId::new("btn");
        let other = ElementId::new("other");

        {
            let (mut pp, saved) = inter.begin_prepaint(&mut clips);
            pp.insert_hitbox(btn, Rect::new(0.0, 0.0, 40.0, 24.0));
            pp.on_click(btn, |s: &mut i32| *s += 1);
            pp.insert_hitbox(other, Rect::new(50.0, 0.0, 40.0, 24.0));
            inter.finish_prepaint(saved);
        }

        // Click-only button still fires on release even after moving > 3pt inside bounds.
        assert!(inter.on_left_press((10.0, 12.0), Modifiers::default(), &mut state));
        inter.on_cursor_moved((20.0, 12.0), Modifiers::default(), &mut state);
        inter.on_left_release((20.0, 12.0), &mut state);
        assert_eq!(state, 1);

        // Moving onto `other` while holding `btn` suppresses hover bleed and cancels click.
        assert!(inter.on_left_press((10.0, 12.0), Modifiers::default(), &mut state));
        inter.on_cursor_moved((60.0, 12.0), Modifiers::default(), &mut state);
        assert_eq!(inter.hovered, None);
        inter.on_left_release((60.0, 12.0), &mut state);
        assert_eq!(state, 1);

        // Focus loss cancels both left and middle captures even when both are held simultaneously.
        {
            let (mut pp, saved) = inter.begin_prepaint(&mut clips);
            pp.insert_hitbox(btn, Rect::new(0.0, 0.0, 40.0, 24.0));
            pp.on_click(btn, |s: &mut i32| *s += 1);
            pp.on_middle_drag(btn, |ev, s: &mut i32| *s += ev.dx as i32);
            inter.finish_prepaint(saved);
        }
        assert!(inter.on_left_press((10.0, 12.0), Modifiers::default(), &mut state));
        assert!(inter.on_middle_press((10.0, 12.0)));
        assert!(inter.cancel_active());
        assert!(!inter.has_active_capture());
        inter.on_cursor_moved((30.0, 12.0), Modifiers::default(), &mut state);
        assert_eq!(state, 1);

        // Removing a button's `on_click` handler mid-press must NOT fire the stale click on release.
        assert!(inter.on_left_press((10.0, 12.0), Modifiers::default(), &mut state));
        {
            let (mut pp, saved) = inter.begin_prepaint(&mut clips);
            pp.insert_hitbox(btn, Rect::new(0.0, 0.0, 40.0, 24.0));
            inter.finish_prepaint(saved);
        }
        inter.on_left_release((10.0, 12.0), &mut state);
        assert_eq!(state, 1);
    }

    #[test]
    fn drag_delivers_consistent_total_delta_across_event_coalescing() {
        let run_drag = |steps: &[f32]| -> f32 {
            let mut inter = InteractionState::<f32>::default();
            let mut clips = ClipStack::new();
            let mut total_dx = 0.0f32;
            let id = ElementId::new("fader");

            {
                let (mut pp, saved) = inter.begin_prepaint(&mut clips);
                pp.insert_hitbox(id, Rect::new(0.0, 0.0, 40.0, 20.0));
                pp.on_drag(id, |ev, acc: &mut f32| *acc += ev.dx);
                inter.finish_prepaint(saved);
            }

            assert!(inter.on_left_press((10.0, 10.0), Modifiers::default(), &mut total_dx));
            for &x in steps {
                inter.on_cursor_moved((x, 10.0), Modifiers::default(), &mut total_dx);
            }
            total_dx
        };

        let one_jump = run_drag(&[14.0]);
        let four_steps = run_drag(&[11.0, 12.0, 13.0, 14.0]);
        assert!((one_jump - 4.0).abs() < 1e-4);
        assert!((four_steps - 4.0).abs() < 1e-4);
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "duplicate ElementId")]
    fn duplicate_element_id_panics_in_debug() {
        let mut inter = InteractionState::<()>::default();
        let mut clips = ClipStack::new();
        let (mut pp, saved) = inter.begin_prepaint(&mut clips);
        let id = ElementId::new("dup");
        pp.insert_hitbox(id, Rect::new(0.0, 0.0, 20.0, 20.0));
        pp.insert_hitbox(id, Rect::new(30.0, 0.0, 20.0, 20.0));
        inter.finish_prepaint(saved);
    }
}

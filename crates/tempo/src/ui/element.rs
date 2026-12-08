//! Core [`Element`] trait, input events, retained [`InteractionState`], and phase contexts.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::Arc;

use tempo_core::{AudioAssetId, AudioData};

use crate::gpu::SceneBatch;
use crate::quad::{ClipRect, Color, Direction};
use crate::text::{FontFace, FontSystem};
use crate::ui::fnv::FnvHasher;
use crate::ui::layout::{LayoutStyle, Rect};

/// Stable 64-bit identifier for interactive UI elements, hashed deterministically via FNV-1a.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ElementId(pub u64);

impl ElementId {
    /// Derive a deterministic [`ElementId`] from any hashable key.
    pub fn new(key: impl Hash) -> Self {
        Self(FnvHasher::hash_one(key))
    }
}

/// Interactive region recorded during [`Element::prepaint`] with its active [`ClipRect`] (logical points, top-left origin).
#[derive(Clone, Copy, Debug)]
pub struct Hitbox {
    pub id: ElementId,
    pub bounds: Rect,
    pub clip: ClipRect,
}

impl Hitbox {
    /// Half-open point test against both `bounds` and `clip` (`[min, max)` in logical points).
    pub fn contains(self, x: f32, y: f32) -> bool {
        self.bounds.contains(x, y)
            && x >= self.clip.min_x
            && x < self.clip.max_x
            && y >= self.clip.min_y
            && y < self.clip.max_y
    }
}

/// Platform-independent keyboard modifier flags.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub alt: bool,
    pub super_key: bool,
    pub ctrl: bool,
}

impl Modifiers {
    /// Returns `true` when the primary command modifier (`Cmd` on macOS or `Ctrl`) is held.
    pub fn command(self) -> bool {
        self.super_key || self.ctrl
    }
}

/// Cursor icon hint requested by an interactive element for the host window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CursorHint {
    #[default]
    Default,
    Pointer,
    IBeam,
    EwResize,
    NsResize,
}

/// Pointer position `(x, y)`, per-event delta `(dx, dy)`, active [`Modifiers`], and target bounds in logical points (top-left origin).
#[derive(Clone, Copy, Debug)]
pub struct PointerEvent {
    pub x: f32,
    pub y: f32,
    pub dx: f32,
    pub dy: f32,
    pub modifiers: Modifiers,
    pub bounds: Rect,
}

/// Scroll event at logical cursor position `(x, y)` with logical-point deltas `(dx, dy)` and target bounds.
#[derive(Clone, Copy, Debug)]
pub struct ScrollEvent {
    pub x: f32,
    pub y: f32,
    pub dx: f32,
    pub dy: f32,
    pub zoom_mod: bool,
    pub shift: bool,
    pub bounds: Rect,
}

/// Trackpad pinch gesture at logical cursor position `(x, y)` with fractional magnification `delta` and target bounds.
#[derive(Clone, Copy, Debug)]
pub struct PinchEvent {
    pub x: f32,
    pub y: f32,
    pub delta: f32,
    pub bounds: Rect,
}

type PointerHandler<S> = Box<dyn FnMut(PointerEvent, &mut S)>;
type ClickHandler<S> = Box<dyn FnMut(&mut S)>;
type ScrollHandler<S> = Box<dyn FnMut(ScrollEvent, &mut S)>;
type PinchHandler<S> = Box<dyn FnMut(PinchEvent, &mut S)>;

/// Per-element event callbacks and [`CursorHint`] collected during [`Element::prepaint`].
pub struct ElementHandlers<S> {
    pub on_mouse_down: Option<PointerHandler<S>>,
    pub on_drag: Option<PointerHandler<S>>,
    pub on_middle_drag: Option<PointerHandler<S>>,
    pub on_click: Option<ClickHandler<S>>,
    pub on_scroll: Option<ScrollHandler<S>>,
    pub on_pinch: Option<PinchHandler<S>>,
    pub cursor: CursorHint,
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

/// Hierarchical clip stack shared by [`PrepaintCx`] and [`PaintCx`].
struct ClipStack {
    stack: Vec<ClipRect>,
}

impl ClipStack {
    fn new() -> Self {
        Self {
            stack: vec![ClipRect::UNCLIPPED],
        }
    }

    fn current(&self) -> ClipRect {
        *self.stack.last().unwrap_or(&ClipRect::UNCLIPPED)
    }

    fn push(&mut self, rect: Rect) {
        let next = self.current().intersect(rect.to_clip_rect());
        self.stack.push(next);
    }

    fn pop(&mut self) {
        debug_assert!(self.stack.len() > 1, "unbalanced ClipStack::pop");
        if self.stack.len() > 1 {
            self.stack.pop();
        }
    }
}

/// Minimum pointer travel in logical points before a draggable press transitions into a drag.
const DRAG_THRESHOLD_PX: f32 = 3.0;

/// Main-thread pointer hover, capture, and element-local event dispatch state retained across frames.
pub struct InteractionState<S> {
    pub cursor: Option<(f32, f32)>,
    pub(crate) hovered: Option<ElementId>,
    pub(crate) active: Option<ElementId>,
    middle_active: Option<ElementId>,
    active_bounds: Option<Rect>,
    middle_active_bounds: Option<Rect>,
    drag_origin: Option<(f32, f32)>,
    dragging: bool,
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
            active_bounds: None,
            middle_active_bounds: None,
            drag_origin: None,
            dragging: false,
            hitboxes: Vec::new(),
            handlers: HashMap::new(),
        }
    }
}

impl<S> InteractionState<S> {
    /// Find the top-most [`Hitbox`] under logical point `(x, y)` in reverse paint order.
    pub fn hit_test(&self, x: f32, y: f32) -> Option<Hitbox> {
        self.hitboxes
            .iter()
            .rev()
            .copied()
            .find(|hb| hb.contains(x, y))
    }

    /// Find the top-most [`Hitbox`] under `(x, y)` whose [`ElementHandlers`] satisfy `pred`.
    fn hit_test_matching(
        &self,
        x: f32,
        y: f32,
        pred: impl Fn(&ElementHandlers<S>) -> bool,
    ) -> Option<Hitbox> {
        self.hitboxes
            .iter()
            .rev()
            .copied()
            .find(|hb| hb.contains(x, y) && self.handlers.get(&hb.id).is_some_and(&pred))
    }

    /// Look up the arranged logical-point bounds of `id` from the most recent frame.
    pub fn bounds_of(&self, id: ElementId) -> Option<Rect> {
        self.hitboxes
            .iter()
            .rev()
            .find(|hb| hb.id == id)
            .map(|hb| hb.bounds)
    }

    fn active_has_drag_handler(&self) -> bool {
        self.active
            .and_then(|id| self.handlers.get(&id))
            .is_some_and(|h| h.on_drag.is_some())
    }

    fn compute_hovered(&self) -> Option<ElementId> {
        // Suppress hover bleed onto unrelated widgets during active drags and middle-mouse pan.
        if self.middle_active.is_some() || (self.active.is_some() && self.active_has_drag_handler())
        {
            return None;
        }
        let hit = self
            .cursor
            .and_then(|(x, y)| self.hit_test(x, y))
            .map(|hb| hb.id);
        match self.active {
            Some(active_id) => (hit == Some(active_id)).then_some(active_id),
            None => hit,
        }
    }

    /// Active [`CursorHint`] with precedence: left-captured, middle-captured, hovered, then default.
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

    /// Update pointer position (logical points), refresh hover, and dispatch active drags.
    ///
    /// Returns `true` when hover or drag state changed and warrants a redraw.
    pub fn on_cursor_moved(&mut self, pos: (f32, f32), modifiers: Modifiers, state: &mut S) -> bool {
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
            if has_drag && !self.dragging {
                if let Some((ox, oy)) = self.drag_origin {
                    let dist_sq = (pos.0 - ox) * (pos.0 - ox) + (pos.1 - oy) * (pos.1 - oy);
                    if dist_sq >= DRAG_THRESHOLD_PX * DRAG_THRESHOLD_PX {
                        self.dragging = true;
                    }
                }
            }
            if self.dragging && moved {
                let bounds = self
                    .bounds_of(id)
                    .or(self.active_bounds)
                    .unwrap_or_default();
                if let Some(cb) = self.handlers.get_mut(&id).and_then(|h| h.on_drag.as_mut()) {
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
        if let Some(id) = self.middle_active {
            if moved {
                let bounds = self
                    .bounds_of(id)
                    .or(self.middle_active_bounds)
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

    /// Clear hover when the cursor leaves the window, preserving drag origin/cursor during active drags.
    pub fn on_cursor_left(&mut self) {
        // Keep last cursor during an active drag so dragging past the window border doesn't drop deltas.
        if self.active.is_none() && self.middle_active.is_none() {
            self.cursor = None;
        }
        self.hovered = None;
    }

    /// Capture the top-most hitbox under the cursor and invoke `on_mouse_down`; returns `true` on hit.
    pub fn on_left_press(&mut self, modifiers: Modifiers, state: &mut S) -> bool {
        let Some((x, y)) = self.cursor else {
            return false;
        };
        let hit = self.hit_test(x, y);
        self.active = hit.map(|hb| hb.id);
        self.active_bounds = hit.map(|hb| hb.bounds);
        self.drag_origin = Some((x, y));
        self.dragging = false;
        self.hovered = self.compute_hovered();

        if let Some(hb) = hit {
            if let Some(cb) = self
                .handlers
                .get_mut(&hb.id)
                .and_then(|h| h.on_mouse_down.as_mut())
            {
                cb(
                    PointerEvent {
                        x,
                        y,
                        dx: 0.0,
                        dy: 0.0,
                        modifiers,
                        bounds: hb.bounds,
                    },
                    state,
                );
            }
            true
        } else {
            false
        }
    }

    /// Release left-button capture and fire `on_click` if released over the same element without dragging.
    pub fn on_left_release(&mut self, state: &mut S) {
        let hit = self
            .cursor
            .and_then(|(x, y)| self.hit_test(x, y))
            .map(|hb| hb.id);
        let prev_active = self.active;
        let was_dragging = self.dragging;
        let clicked = match (prev_active, hit) {
            (Some(a), Some(h)) if a == h && !was_dragging => Some(a),
            _ => None,
        };
        self.active = None;
        self.active_bounds = None;
        self.drag_origin = None;
        self.dragging = false;
        self.hovered = self.compute_hovered();

        if let Some(id) = clicked {
            if let Some(cb) = self.handlers.get_mut(&id).and_then(|h| h.on_click.as_mut()) {
                cb(state);
            }
        }
    }

    pub fn has_active_capture(&self) -> bool {
        self.active.is_some()
    }

    /// Release left-button pointer capture without firing `on_click` (used for `Esc` cancel or focus loss).
    pub fn cancel_active(&mut self) -> bool {
        let had = self.active.is_some();
        self.active = None;
        self.active_bounds = None;
        self.drag_origin = None;
        self.dragging = false;
        self.hovered = self.compute_hovered();
        had
    }

    pub fn on_middle_press(&mut self) {
        let Some((x, y)) = self.cursor else {
            return;
        };
        let hit = self.hit_test_matching(x, y, |h| h.on_middle_drag.is_some());
        self.middle_active = hit.map(|hb| hb.id);
        self.middle_active_bounds = hit.map(|hb| hb.bounds);
        self.hovered = self.compute_hovered();
    }

    pub fn on_middle_release(&mut self) {
        self.middle_active = None;
        self.middle_active_bounds = None;
        self.hovered = self.compute_hovered();
    }

    pub fn on_scroll(&mut self, mut ev: ScrollEvent, state: &mut S) {
        if let Some(hb) = self.hit_test_matching(ev.x, ev.y, |h| h.on_scroll.is_some()) {
            ev.bounds = hb.bounds;
            if let Some(cb) = self
                .handlers
                .get_mut(&hb.id)
                .and_then(|h| h.on_scroll.as_mut())
            {
                cb(ev, state);
            }
        }
    }

    pub fn on_pinch(&mut self, mut ev: PinchEvent, state: &mut S) {
        if let Some(hb) = self.hit_test_matching(ev.x, ev.y, |h| h.on_pinch.is_some()) {
            ev.bounds = hb.bounds;
            if let Some(cb) = self
                .handlers
                .get_mut(&hb.id)
                .and_then(|h| h.on_pinch.as_mut())
            {
                cb(ev, state);
            }
        }
    }

    pub(crate) fn replace_frame_data(
        &mut self,
        hitboxes: Vec<Hitbox>,
        mut handlers: HashMap<ElementId, ElementHandlers<S>>,
    ) {
        // Retain captured pointer handlers across frames even if the element scrolls off-screen
        // or shrinks below its visual hitbox threshold mid-drag.
        for captured_id in [self.active, self.middle_active].into_iter().flatten() {
            if !handlers.contains_key(&captured_id) {
                if let Some(old_handlers) = self.handlers.remove(&captured_id) {
                    handlers.insert(captured_id, old_handlers);
                }
            }
        }

        self.hitboxes = hitboxes;
        self.handlers = handlers;

        if let Some(id) = self.active {
            if let Some(b) = self.bounds_of(id) {
                self.active_bounds = Some(b);
            }
        }
        if let Some(id) = self.middle_active {
            if let Some(b) = self.bounds_of(id) {
                self.middle_active_bounds = Some(b);
            }
        }

        // Re-evaluate hover against this frame's hitboxes so scroll updates hover immediately.
        self.hovered = self.compute_hovered();
    }
}

/// Context passed into [`Element::prepaint`] to register [`Hitbox`]es and handlers under the active clip stack.
pub struct PrepaintCx<S> {
    hitboxes: Vec<Hitbox>,
    handlers: HashMap<ElementId, ElementHandlers<S>>,
    clips: ClipStack,
}

impl<S> PrepaintCx<S> {
    pub fn new() -> Self {
        Self {
            hitboxes: Vec::with_capacity(64),
            handlers: HashMap::with_capacity(32),
            clips: ClipStack::new(),
        }
    }

    pub fn push_clip(&mut self, rect: Rect) {
        self.clips.push(rect);
    }

    pub fn pop_clip(&mut self) {
        self.clips.pop();
    }

    /// Register a hitbox clipped by the current clip stack (empty bounds or clips are ignored).
    pub fn insert_hitbox(&mut self, id: ElementId, bounds: Rect) {
        let clip = self.clips.current();
        if !clip.is_empty() && bounds.w > 0.0 && bounds.h > 0.0 {
            debug_assert!(
                !self.hitboxes.iter().any(|hb| hb.id == id),
                "duplicate hitbox ElementId registered in same frame"
            );
            self.hitboxes.push(Hitbox { id, bounds, clip });
        }
    }

    pub(crate) fn handlers_mut(&mut self, id: ElementId) -> &mut ElementHandlers<S> {
        self.handlers.entry(id).or_default()
    }

    pub fn on_mouse_down(&mut self, id: ElementId, f: impl FnMut(PointerEvent, &mut S) + 'static) {
        self.handlers_mut(id).on_mouse_down = Some(Box::new(f));
    }

    pub fn set_cursor(&mut self, id: ElementId, cursor: CursorHint) {
        self.handlers_mut(id).cursor = cursor;
    }

    pub fn on_drag(&mut self, id: ElementId, f: impl FnMut(PointerEvent, &mut S) + 'static) {
        self.handlers_mut(id).on_drag = Some(Box::new(f));
    }

    pub fn on_middle_drag(&mut self, id: ElementId, f: impl FnMut(PointerEvent, &mut S) + 'static) {
        self.handlers_mut(id).on_middle_drag = Some(Box::new(f));
    }

    pub fn on_scroll(&mut self, id: ElementId, f: impl FnMut(ScrollEvent, &mut S) + 'static) {
        self.handlers_mut(id).on_scroll = Some(Box::new(f));
    }

    pub fn on_pinch(&mut self, id: ElementId, f: impl FnMut(PinchEvent, &mut S) + 'static) {
        self.handlers_mut(id).on_pinch = Some(Box::new(f));
    }

    pub fn finish(self) -> (Vec<Hitbox>, HashMap<ElementId, ElementHandlers<S>>) {
        (self.hitboxes, self.handlers)
    }
}

/// Read-only measurement context passed during the bottom-up [`Element::measure`] pass.
pub struct MeasureCx<'a> {
    pub fonts: &'a FontSystem,
    pub scale_factor: f32,
}

/// Context passed into [`Element::paint`] to emit painter's-order quads, waveforms, and glyphs into [`SceneBatch`].
///
/// All coordinates and sizes are in logical points (top-left origin) and are clipped against the
/// active [`ClipRect`] stack.
pub struct PaintCx<'a> {
    scene: &'a mut SceneBatch,
    pub fonts: &'a mut FontSystem,
    pub scale_factor: f32,
    hovered: Option<ElementId>,
    active: Option<ElementId>,
    clips: ClipStack,
}

impl<'a> PaintCx<'a> {
    pub fn new(
        scene: &'a mut SceneBatch,
        fonts: &'a mut FontSystem,
        hovered: Option<ElementId>,
        active: Option<ElementId>,
        scale_factor: f32,
    ) -> Self {
        Self {
            scene,
            fonts,
            scale_factor,
            hovered,
            active,
            clips: ClipStack::new(),
        }
    }

    pub fn current_clip(&self) -> ClipRect {
        self.clips.current()
    }

    pub fn push_clip(&mut self, rect: Rect) {
        self.clips.push(rect);
    }

    pub fn pop_clip(&mut self) {
        self.clips.pop();
    }

    pub fn is_hovered(&self, id: ElementId) -> bool {
        self.hovered == Some(id)
    }

    pub fn is_active(&self, id: ElementId) -> bool {
        self.active == Some(id)
    }

    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, fill: Color) {
        let clip = self.current_clip();
        self.scene.rect(x, y, w, h, fill, clip);
    }

    pub fn fill_rounded_rect(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, fill: Color) {
        self.rounded_rect(x, y, w, h, radius, fill, 0.0, Color::TRANSPARENT);
    }

    #[allow(clippy::too_many_arguments)]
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
        let clip = self.current_clip();
        self.scene
            .rounded_rect(x, y, w, h, radius, fill, border_width, border_color, clip);
    }

    /// Emit a rounded rectangle clipped to the intersection of `clip` and the active clip stack.
    #[allow(clippy::too_many_arguments)]
    pub fn rounded_rect_clipped(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        fill: Color,
        border_width: f32,
        border_color: Color,
        clip: ClipRect,
    ) {
        let clip = self.current_clip().intersect(clip);
        self.scene
            .rounded_rect(x, y, w, h, radius, fill, border_width, border_color, clip);
    }

    pub fn triangle(&mut self, x: f32, y: f32, w: f32, h: f32, dir: Direction, fill: Color) {
        let clip = self.current_clip();
        self.scene.triangle(x, y, w, h, dir, fill, clip);
    }

    /// Emit a GPU waveform clipped to the intersection of `clip` and the active clip stack.
    ///
    /// `start_sample` is in the asset's native sample rate and `samples_per_logical_px` maps one
    /// logical point to native samples.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_waveform(
        &mut self,
        asset_id: AudioAssetId,
        asset: Arc<AudioData>,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        color: Color,
        clip: ClipRect,
        start_sample: f64,
        samples_per_logical_px: f32,
        gain: f32,
    ) {
        let clip = self.current_clip().intersect(clip);
        self.scene.waveform(
            asset_id,
            asset,
            x,
            y,
            w,
            h,
            color,
            clip,
            start_sample,
            samples_per_logical_px,
            gain,
        );
    }

    pub fn draw_text(
        &mut self,
        x: f32,
        y: f32,
        text: &str,
        size: f32,
        face: FontFace,
        color: Color,
    ) {
        let clip = self.current_clip();
        let range = self.fonts.push_text(
            x,
            y,
            text,
            size,
            face,
            self.scale_factor,
            color,
            clip,
            &mut self.scene.glyphs,
        );
        self.scene.record_glyph_range(range);
    }

    /// Emit text clipped to the intersection of `clip` and the active clip stack.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_clipped(
        &mut self,
        x: f32,
        y: f32,
        text: &str,
        size: f32,
        face: FontFace,
        color: Color,
        clip: ClipRect,
    ) {
        let clip = self.current_clip().intersect(clip);
        let range = self.fonts.push_text(
            x,
            y,
            text,
            size,
            face,
            self.scale_factor,
            color,
            clip,
            &mut self.scene.glyphs,
        );
        self.scene.record_glyph_range(range);
    }

    /// Emit text truncated with `'…'` to fit within `max_w` logical points.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_ellipsis(
        &mut self,
        x: f32,
        y: f32,
        max_w: f32,
        text: &str,
        size: f32,
        face: FontFace,
        color: Color,
    ) {
        let fitted = self
            .fonts
            .fit_text_with_ellipsis(text, max_w, size, face, self.scale_factor)
            .into_owned();
        if fitted.is_empty() {
            return;
        }
        self.draw_text(x, y, &fitted, size, face, color);
    }
}

/// Three-phase UI element lifecycle: layout (`measure`/`arrange`), `prepaint`, and `paint`.
pub trait Element<S> {
    fn layout_style(&self) -> LayoutStyle;
    fn measure(&mut self, cx: &MeasureCx) -> (f32, f32);
    fn arrange(&mut self, bounds: Rect);
    fn prepaint(&mut self, cx: &mut PrepaintCx<S>);
    fn paint(&mut self, cx: &mut PaintCx);
}

/// Type-erased [`Element`] child boxed for heterogeneous container trees.
pub type AnyElement<'a, S> = Box<dyn Element<S> + 'a>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_drag_survives_frame_culling() {
        let mut inter = InteractionState::<i32>::default();
        let mut state = 0i32;
        let id = ElementId::new("drag_target");

        let mut pp = PrepaintCx::new();
        pp.insert_hitbox(id, Rect::new(0.0, 0.0, 40.0, 20.0));
        pp.on_drag(id, |ev, s: &mut i32| *s += ev.dx as i32);
        let (hb, h) = pp.finish();
        inter.replace_frame_data(hb, h);

        inter.on_cursor_moved((10.0, 10.0), Modifiers::default(), &mut state);
        assert!(inter.on_left_press(Modifiers::default(), &mut state));
        inter.on_cursor_moved((20.0, 10.0), Modifiers::default(), &mut state);
        assert_eq!(state, 10);

        // Next frame culls the element completely (empty hitboxes/handlers).
        inter.replace_frame_data(Vec::new(), HashMap::new());
        inter.on_cursor_moved((35.0, 10.0), Modifiers::default(), &mut state);
        assert_eq!(state, 25);
    }

    #[test]
    fn click_only_button_tolerates_jitter_and_suppresses_hover_bleed() {
        let mut inter = InteractionState::<i32>::default();
        let mut state = 0i32;
        let btn = ElementId::new("btn");
        let other = ElementId::new("other");

        let mut pp = PrepaintCx::new();
        pp.insert_hitbox(btn, Rect::new(0.0, 0.0, 40.0, 24.0));
        pp.handlers_mut(btn).on_click = Some(Box::new(|s: &mut i32| *s += 1));
        pp.insert_hitbox(other, Rect::new(50.0, 0.0, 40.0, 24.0));
        let (hb, h) = pp.finish();
        inter.replace_frame_data(hb, h);

        inter.on_cursor_moved((10.0, 12.0), Modifiers::default(), &mut state);
        assert!(inter.on_left_press(Modifiers::default(), &mut state));
        // Move 8px inside the button (> 3px drag threshold): click must still fire.
        inter.on_cursor_moved((18.0, 12.0), Modifiers::default(), &mut state);
        inter.on_left_release(&mut state);
        assert_eq!(state, 1);

        // Press and drag onto `other`: hover must not bleed onto `other` and click must cancel.
        inter.on_cursor_moved((10.0, 12.0), Modifiers::default(), &mut state);
        assert!(inter.on_left_press(Modifiers::default(), &mut state));
        inter.on_cursor_moved((60.0, 12.0), Modifiers::default(), &mut state);
        assert_eq!(inter.hovered, None);
        inter.on_left_release(&mut state);
        assert_eq!(state, 1);

        // Cancelling pointer capture (e.g. window resigns key) must not fire `on_click`.
        inter.on_cursor_moved((10.0, 12.0), Modifiers::default(), &mut state);
        assert!(inter.on_left_press(Modifiers::default(), &mut state));
        assert!(inter.cancel_active());
        assert!(!inter.has_active_capture());
        assert_eq!(state, 1);
    }
}

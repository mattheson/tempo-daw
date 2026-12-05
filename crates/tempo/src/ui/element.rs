use std::collections::HashMap;
use std::hash::Hash;
use std::sync::Arc;

use tempo_model::{AudioAssetId, AudioData};

use crate::gpu::SceneBatch;
use crate::quad::{ClipRect, Color, Corner, Direction};
use crate::text::{FontFace, FontSystem};
use crate::ui::fnv::FnvHasher;
use crate::ui::layout::{LayoutStyle, Rect};

/// Stable lightweight identifier for interactive UI elements.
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

/// Keyboard modifier flags decoupled from platform windowing types.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub alt: bool,
    pub super_key: bool,
    pub ctrl: bool,
}

/// Cursor icon hint requested by an interactive element.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CursorHint {
    #[default]
    Default,
    Pointer,
    IBeam,
    EwResize,
    NsResize,
}

/// Pointer position, per-event delta, active modifiers, and target element bounds in logical pixels.
#[derive(Clone, Copy, Debug)]
pub struct PointerEvent {
    pub x: f32,
    pub y: f32,
    pub dx: f32,
    pub dy: f32,
    pub modifiers: Modifiers,
    pub bounds: Rect,
}

/// Scroll event at logical cursor position `(x, y)` with logical pixel deltas `(dx, dy)`.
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

/// Trackpad pinch gesture at logical cursor position `(x, y)`.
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

pub struct ElementHandlers<S> {
    pub on_mouse_down: Option<PointerHandler<S>>,
    pub on_mouse_up: Option<ClickHandler<S>>,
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
            on_mouse_up: None,
            on_drag: None,
            on_middle_drag: None,
            on_click: None,
            on_scroll: None,
            on_pinch: None,
            cursor: CursorHint::Default,
        }
    }
}

/// Minimum pointer travel in logical pixels before a press transitions into a drag.
const DRAG_THRESHOLD_PX: f32 = 3.0;

/// Pointer hover, capture, and element-local event dispatch state across frames.
pub struct InteractionState<S> {
    pub cursor: Option<(f32, f32)>,
    pub hovered: Option<ElementId>,
    pub active: Option<ElementId>,
    pub middle_active: Option<ElementId>,
    pub drag_origin: Option<(f32, f32)>,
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
            drag_origin: None,
            dragging: false,
            hitboxes: Vec::new(),
            handlers: HashMap::new(),
        }
    }
}

impl<S> InteractionState<S> {
    /// Find the top-most hitbox under `(x, y)` in reverse paint order.
    pub fn hit_test(&self, x: f32, y: f32) -> Option<Hitbox> {
        self.hitboxes
            .iter()
            .rev()
            .copied()
            .find(|hb| hb.contains(x, y))
    }

    /// Find the top-most hitbox under `(x, y)` whose handler satisfies `pred`.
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
            .find(|hb| {
                hb.contains(x, y) && self.handlers.get(&hb.id).is_some_and(&pred)
            })
    }

    /// Look up the arranged bounds of a registered hitbox from the previous frame.
    pub fn bounds_of(&self, id: ElementId) -> Option<Rect> {
        self.hitboxes
            .iter()
            .rev()
            .find(|hb| hb.id == id)
            .map(|hb| hb.bounds)
    }

    fn bounds_for(&self, id: ElementId) -> Rect {
        self.bounds_of(id).unwrap_or_default()
    }

    /// Active cursor hint for the current active or hovered element.
    pub fn cursor_hint(&self) -> CursorHint {
        if let Some(id) = self.active {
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

    /// Returns `true` when hover or active drag state changed and warrants a redraw.
    pub fn on_cursor_moved(&mut self, pos: (f32, f32), modifiers: Modifiers, state: &mut S) -> bool {
        let prev = self.cursor.unwrap_or(pos);
        let prev_hovered = self.hovered;
        self.cursor = Some(pos);
        self.hovered = self.hit_test(pos.0, pos.1).map(|hb| hb.id);

        let dx = pos.0 - prev.0;
        let dy = pos.1 - prev.1;
        let moved = dx.abs() > 1e-4 || dy.abs() > 1e-4;
        let mut dirty = self.hovered != prev_hovered;

        if let Some(id) = self.active {
            if !self.dragging {
                if let Some((ox, oy)) = self.drag_origin {
                    let dist_sq = (pos.0 - ox) * (pos.0 - ox) + (pos.1 - oy) * (pos.1 - oy);
                    if dist_sq >= DRAG_THRESHOLD_PX * DRAG_THRESHOLD_PX {
                        self.dragging = true;
                    }
                }
            }
            if self.dragging && moved {
                let bounds = self.bounds_for(id);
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
                let bounds = self.bounds_for(id);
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

    pub fn on_cursor_left(&mut self) {
        self.cursor = None;
        self.hovered = None;
    }

    pub fn on_left_press(&mut self, modifiers: Modifiers, state: &mut S) -> bool {
        let Some((x, y)) = self.cursor else {
            return false;
        };
        let hit = self.hit_test(x, y);
        self.hovered = hit.map(|hb| hb.id);
        self.active = hit.map(|hb| hb.id);
        self.drag_origin = Some((x, y));
        self.dragging = false;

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

    pub fn on_left_release(&mut self, state: &mut S) {
        let hit = self.cursor.and_then(|(x, y)| self.hit_test(x, y)).map(|hb| hb.id);
        self.hovered = hit;
        let prev_active = self.active;
        let was_dragging = self.dragging;
        let clicked = match (prev_active, hit) {
            (Some(a), Some(h)) if a == h && !was_dragging => Some(a),
            _ => None,
        };
        self.active = None;
        self.drag_origin = None;
        self.dragging = false;

        if let Some(id) = prev_active {
            if let Some(cb) = self
                .handlers
                .get_mut(&id)
                .and_then(|h| h.on_mouse_up.as_mut())
            {
                cb(state);
            }
        }
        if let Some(id) = clicked {
            if let Some(cb) = self.handlers.get_mut(&id).and_then(|h| h.on_click.as_mut()) {
                cb(state);
            }
        }
    }

    pub fn on_middle_press(&mut self) {
        let Some((x, y)) = self.cursor else {
            return;
        };
        self.middle_active = self
            .hit_test_matching(x, y, |h| h.on_middle_drag.is_some())
            .map(|hb| hb.id);
    }

    pub fn on_middle_release(&mut self) {
        self.middle_active = None;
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
        handlers: HashMap<ElementId, ElementHandlers<S>>,
    ) {
        self.hitboxes = hitboxes;
        self.handlers = handlers;
        // Re-evaluate hover against this frame's hitboxes so scroll updates hover immediately.
        self.hovered = self.cursor.and_then(|(x, y)| self.hit_test(x, y)).map(|hb| hb.id);
    }
}

/// Context passed into `prepaint` to register hitboxes and local event handlers under the active clip stack.
pub struct PrepaintCx<S> {
    hitboxes: Vec<Hitbox>,
    handlers: HashMap<ElementId, ElementHandlers<S>>,
    clip_stack: Vec<ClipRect>,
}

impl<S> PrepaintCx<S> {
    pub fn new() -> Self {
        Self {
            hitboxes: Vec::with_capacity(64),
            handlers: HashMap::with_capacity(32),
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

    pub fn on_mouse_down(&mut self, id: ElementId, f: impl FnMut(PointerEvent, &mut S) + 'static) {
        self.handlers.entry(id).or_default().on_mouse_down = Some(Box::new(f));
    }

    pub fn on_mouse_up(&mut self, id: ElementId, f: impl FnMut(&mut S) + 'static) {
        self.handlers.entry(id).or_default().on_mouse_up = Some(Box::new(f));
    }

    pub fn set_cursor(&mut self, id: ElementId, cursor: CursorHint) {
        self.handlers.entry(id).or_default().cursor = cursor;
    }

    pub fn on_drag(&mut self, id: ElementId, f: impl FnMut(PointerEvent, &mut S) + 'static) {
        self.handlers.entry(id).or_default().on_drag = Some(Box::new(f));
    }

    pub fn on_middle_drag(&mut self, id: ElementId, f: impl FnMut(PointerEvent, &mut S) + 'static) {
        self.handlers.entry(id).or_default().on_middle_drag = Some(Box::new(f));
    }

    #[allow(dead_code)]
    pub fn on_click(&mut self, id: ElementId, f: impl FnMut(&mut S) + 'static) {
        self.handlers.entry(id).or_default().on_click = Some(Box::new(f));
    }

    pub fn on_scroll(&mut self, id: ElementId, f: impl FnMut(ScrollEvent, &mut S) + 'static) {
        self.handlers.entry(id).or_default().on_scroll = Some(Box::new(f));
    }

    pub fn on_pinch(&mut self, id: ElementId, f: impl FnMut(PinchEvent, &mut S) + 'static) {
        self.handlers.entry(id).or_default().on_pinch = Some(Box::new(f));
    }

    pub(crate) fn insert_click_boxed(&mut self, id: ElementId, f: ClickHandler<S>) {
        self.handlers.entry(id).or_default().on_click = Some(f);
    }

    pub(crate) fn insert_scroll_boxed(&mut self, id: ElementId, f: ScrollHandler<S>) {
        self.handlers.entry(id).or_default().on_scroll = Some(f);
    }

    pub(crate) fn insert_middle_drag_boxed(&mut self, id: ElementId, f: PointerHandler<S>) {
        self.handlers.entry(id).or_default().on_middle_drag = Some(f);
    }

    pub fn finish(self) -> (Vec<Hitbox>, HashMap<ElementId, ElementHandlers<S>>) {
        (self.hitboxes, self.handlers)
    }
}

/// Read-only measurement context passed during the bottom-up `measure` pass.
pub struct MeasureCx<'a> {
    pub fonts: &'a FontSystem,
    pub scale_factor: f32,
}

/// Context passed into `paint` to emit painter's-order quads, waveforms, and glyphs under the active clip stack.
pub struct PaintCx<'a> {
    scene: &'a mut SceneBatch,
    pub fonts: &'a mut FontSystem,
    pub scale_factor: f32,
    hovered: Option<ElementId>,
    active: Option<ElementId>,
    clip_stack: Vec<ClipRect>,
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
        self.hovered == Some(id)
    }

    pub fn is_active(&self, id: ElementId) -> bool {
        self.active == Some(id)
    }

    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, fill: Color) {
        let clip = self.current_clip();
        self.scene.rect(x, y, w, h, fill, clip);
    }

    #[allow(dead_code)]
    pub fn rect_clipped(&mut self, x: f32, y: f32, w: f32, h: f32, fill: Color, clip: ClipRect) {
        self.scene.rect(x, y, w, h, fill, clip);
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
        self.scene
            .rounded_rect(x, y, w, h, radius, fill, border_width, border_color, clip);
    }

    #[allow(dead_code)]
    pub fn triangle(&mut self, x: f32, y: f32, w: f32, h: f32, dir: Direction, fill: Color) {
        let clip = self.current_clip();
        self.scene
            .triangle(x, y, w, h, dir, fill, 0.0, Color::TRANSPARENT, clip);
    }

    #[allow(dead_code, clippy::too_many_arguments)]
    pub fn triangle_bordered(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        dir: Direction,
        fill: Color,
        border_width: f32,
        border_color: Color,
    ) {
        let clip = self.current_clip();
        self.scene
            .triangle(x, y, w, h, dir, fill, border_width, border_color, clip);
    }

    #[allow(dead_code)]
    pub fn wedge(&mut self, x: f32, y: f32, w: f32, h: f32, corner: Corner, fill: Color) {
        let clip = self.current_clip();
        self.scene
            .wedge(x, y, w, h, corner, fill, 0.0, Color::TRANSPARENT, clip);
    }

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
}

/// Three-phase UI element lifecycle: layout (`measure`/`arrange`), `prepaint`, and `paint`.
pub trait Element<S> {
    fn layout_style(&self) -> LayoutStyle;
    fn measure(&mut self, cx: &MeasureCx) -> (f32, f32);
    fn arrange(&mut self, bounds: Rect);
    fn prepaint(&mut self, cx: &mut PrepaintCx<S>);
    fn paint(&mut self, cx: &mut PaintCx);
}

pub type AnyElement<'a, S> = Box<dyn Element<S> + 'a>;

//! Flat arena-backed UI tree ([`UiTree`]) with stack-allocated [`Div`] builders and procedural
//! canvas leaves.
//!
//! All nodes live in a single persistent `Vec<Node<S>>` linked via intrusive child indices
//! (`first_child` / `last_child` / `next_sibling`). Calling `nodes.clear()` at frame start drops
//! closures cleanly while keeping the backing heap capacity warm across frames.

use std::fmt::{self, Write as _};
use std::hash::Hash;
use std::ops::Range;

use crate::color::{Color, Srgb};
use crate::geom::{Edges, Rect, Vec2};
use crate::platform::CursorHint;
use crate::scene::Scene;
use crate::text::FontFace;
use crate::ui::interaction::{
    ClipStack, ElementHandlers, ElementId, InteractionState, PaintCx, PinchEvent, PointerEvent,
    PrepaintCx, ScrollEvent,
};
use crate::ui::layout::{Align, Axis, FlexSlot, Justify, LayoutStyle, Size, arrange_children};

mod sealed {
    pub trait Sealed {}
    impl Sealed for () {}
    impl Sealed for super::ElementId {}
}

/// Typestate marker for [`Div`]'s identity: `()` (anonymous) or [`ElementId`] (interactive).
pub trait DivId: sealed::Sealed {
    fn into_optional_id(self) -> Option<ElementId>;
}

impl DivId for () {
    fn into_optional_id(self) -> Option<ElementId> {
        None
    }
}

impl DivId for ElementId {
    fn into_optional_id(self) -> Option<ElementId> {
        Some(self)
    }
}

/// Stack-allocated configuration builder for a flex container / rounded-rectangle node.
///
/// Interactive modifiers (`hover_bg`, `active_bg`, `cursor`, `on_click`, ...) require calling
/// [`Div::id`] first, transitioning `Div<S, ()>` to `Div<S, ElementId>`.
pub struct Div<S, I = ()> {
    style: LayoutStyle,
    bg: Option<Color>,
    hover_bg: Option<Color>,
    active_bg: Option<Color>,
    border_width: f32,
    border_color: Color,
    corner_radius: f32,
    clip_children: bool,
    id: I,
    // Boxed lazily so non-interactive layout `Div`s stay compact in `UiTree::nodes`.
    handlers: Option<Box<ElementHandlers<S>>>,
}

/// Start a default anonymous [`Div`] configuration (row flex, auto size, transparent).
pub fn div<S>() -> Div<S> {
    Div {
        style: LayoutStyle::default(),
        bg: None,
        hover_bg: None,
        active_bg: None,
        border_width: 0.0,
        border_color: Color::TRANSPARENT,
        corner_radius: 0.0,
        clip_children: false,
        id: (),
        handlers: None,
    }
}

#[allow(dead_code)]
impl<S, I> Div<S, I> {
    pub fn row(mut self) -> Self {
        self.style.axis = Axis::Row;
        self
    }

    pub fn col(mut self) -> Self {
        self.style.axis = Axis::Col;
        self
    }

    pub fn align_items(mut self, align: Align) -> Self {
        self.style.align = align;
        self
    }

    pub fn justify(mut self, justify: Justify) -> Self {
        self.style.justify = justify;
        self
    }

    pub fn center(mut self) -> Self {
        self.style.align = Align::Center;
        self.style.justify = Justify::Center;
        self
    }

    pub fn w(mut self, pt: f32) -> Self {
        self.style.width = Size::Px(pt);
        self
    }

    pub fn min_w(mut self, pt: f32) -> Self {
        self.style.min_width = pt.max(0.0);
        self
    }

    pub fn shrink(mut self) -> Self {
        self.style.shrink_x = 1.0;
        self.style.shrink_y = 1.0;
        self
    }

    pub fn h(mut self, pt: f32) -> Self {
        self.style.height = Size::Px(pt);
        self
    }

    pub fn size(mut self, w: f32, h: f32) -> Self {
        self.style.width = Size::Px(w);
        self.style.height = Size::Px(h);
        self
    }

    pub fn fill_w(mut self) -> Self {
        self.style.width = Size::FILL;
        self
    }

    pub fn fill_h(mut self) -> Self {
        self.style.height = Size::FILL;
        self
    }

    pub fn fill(mut self) -> Self {
        self.style.width = Size::FILL;
        self.style.height = Size::FILL;
        self
    }

    pub fn p_xy(mut self, horizontal: f32, vertical: f32) -> Self {
        self.style.padding = Edges::xy(horizontal, vertical);
        self
    }

    pub fn padding(mut self, edges: Edges) -> Self {
        self.style.padding = edges;
        self
    }

    pub fn gap(mut self, pt: f32) -> Self {
        self.style.gap = pt;
        self
    }

    pub fn clip(mut self) -> Self {
        self.clip_children = true;
        self
    }

    pub fn scroll_y(mut self, offset_pt: f32) -> Self {
        self.style.scroll_y = offset_pt;
        self
    }

    pub fn bg(mut self, color: Color) -> Self {
        self.bg = Some(color);
        self
    }

    pub fn rounded(mut self, radius: f32) -> Self {
        self.corner_radius = radius;
        self
    }

    pub fn border(mut self, width: f32, color: Color) -> Self {
        self.border_width = width;
        self.border_color = color;
        self
    }

    fn into_stored(self) -> Div<S, Option<ElementId>>
    where
        I: DivId,
    {
        Div {
            style: self.style,
            bg: self.bg,
            hover_bg: self.hover_bg,
            active_bg: self.active_bg,
            border_width: self.border_width,
            border_color: self.border_color,
            corner_radius: self.corner_radius,
            clip_children: self.clip_children,
            id: self.id.into_optional_id(),
            handlers: self.handlers,
        }
    }
}

impl<S> Div<S, ()> {
    /// Assign a stable [`ElementId`], unlocking interactive state and event handler builders.
    pub fn id(self, key: impl Hash) -> Div<S, ElementId> {
        Div {
            style: self.style,
            bg: self.bg,
            hover_bg: self.hover_bg,
            active_bg: self.active_bg,
            border_width: self.border_width,
            border_color: self.border_color,
            corner_radius: self.corner_radius,
            clip_children: self.clip_children,
            id: ElementId::new(key),
            handlers: self.handlers,
        }
    }
}

#[allow(dead_code)]
impl<S> Div<S, ElementId> {
    pub fn hover_bg(mut self, color: Color) -> Self {
        self.hover_bg = Some(color);
        self
    }

    pub fn active_bg(mut self, color: Color) -> Self {
        self.active_bg = Some(color);
        self
    }

    fn handlers_mut(&mut self) -> &mut ElementHandlers<S> {
        self.handlers.get_or_insert_with(Default::default)
    }

    pub fn cursor(mut self, cursor: CursorHint) -> Self {
        self.handlers_mut().cursor = cursor;
        self
    }

    /// Attach a click handler; also sets [`CursorHint::Pointer`] unless another cursor was set.
    pub fn on_click(mut self, f: impl FnMut(&mut S) + 'static) -> Self {
        let h = self.handlers_mut();
        h.on_click = Some(Box::new(f));
        if h.cursor == CursorHint::Default {
            h.cursor = CursorHint::Pointer;
        }
        self
    }

    pub fn on_scroll(mut self, f: impl FnMut(ScrollEvent, &mut S) + 'static) -> Self {
        self.handlers_mut().on_scroll = Some(Box::new(f));
        self
    }

    pub fn on_pinch(mut self, f: impl FnMut(PinchEvent, &mut S) + 'static) -> Self {
        self.handlers_mut().on_pinch = Some(Box::new(f));
        self
    }

    pub fn on_middle_drag(mut self, f: impl FnMut(PointerEvent, &mut S) + 'static) -> Self {
        self.handlers_mut().on_middle_drag = Some(Box::new(f));
        self
    }
}

/// Visual styling for a single-line text node.
#[derive(Clone, Copy, Debug)]
pub struct TextStyle {
    pub font_size: f32,
    pub face: FontFace,
    pub color: Color,
    pub ellipsis: bool,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            font_size: 12.0,
            face: FontFace::UiRegular,
            color: Srgb::from_hex(0xECEDEF).opaque(),
            ellipsis: false,
        }
    }
}

/// Start a default [`TextStyle`] (`12.0` pt [`FontFace::UiRegular`]).
#[allow(dead_code)]
pub fn text_style() -> TextStyle {
    TextStyle::default()
}

#[allow(dead_code)]
impl TextStyle {
    pub fn size(mut self, pt: f32) -> Self {
        self.font_size = pt;
        self
    }

    pub fn medium(mut self) -> Self {
        self.face = FontFace::UiMedium;
        self
    }

    pub fn mono(mut self) -> Self {
        self.face = FontFace::MonoRegular;
        self
    }

    pub fn mono_medium(mut self) -> Self {
        self.face = FontFace::MonoMedium;
        self
    }

    pub fn color(mut self, color: Color) -> Self {
        self.color = color;
        self
    }

    /// Allow shrinking (`shrink = 1.0`) below intrinsic width and truncate overflow with `'…'`.
    pub fn ellipsis(mut self) -> Self {
        self.ellipsis = true;
        self
    }
}

/// Stack-allocated single-line text builder (copied into [`UiTree`]'s text arena on push).
pub struct Text<'a> {
    content: &'a str,
    style: TextStyle,
}

/// Start a single-line [`Text`] builder defaulting to `12.0` pt [`FontFace::UiRegular`].
#[allow(dead_code)]
pub fn text(content: &str) -> Text<'_> {
    Text {
        content,
        style: TextStyle::default(),
    }
}

#[allow(dead_code)]
impl Text<'_> {
    pub fn size(mut self, pt: f32) -> Self {
        self.style = self.style.size(pt);
        self
    }

    pub fn medium(mut self) -> Self {
        self.style = self.style.medium();
        self
    }

    pub fn mono(mut self) -> Self {
        self.style = self.style.mono();
        self
    }

    pub fn mono_medium(mut self) -> Self {
        self.style = self.style.mono_medium();
        self
    }

    pub fn color(mut self, color: Color) -> Self {
        self.style = self.style.color(color);
        self
    }

    /// Allow shrinking (`shrink = 1.0`) below intrinsic width and truncate overflow with `'…'`.
    pub fn ellipsis(mut self) -> Self {
        self.style = self.style.ellipsis();
        self
    }
}

type CanvasPrepaint<S> = Box<dyn FnMut(&S, Rect, &mut PrepaintCx<'_, S>)>;
type CanvasPaint<S> = Box<dyn Fn(&S, Rect, &mut PaintCx<'_>)>;

enum NodeKind<S> {
    Div(Div<S, Option<ElementId>>),
    Text {
        range: Range<usize>,
        style: TextStyle,
    },
    Canvas {
        style: LayoutStyle,
        prepaint: Option<CanvasPrepaint<S>>,
        paint: CanvasPaint<S>,
    },
}

struct Node<S> {
    kind: NodeKind<S>,
    first_child: Option<usize>,
    last_child: Option<usize>,
    next_sibling: Option<usize>,
    measured: Vec2,
    bounds: Rect,
}

impl<S> Node<S> {
    fn style(&self) -> LayoutStyle {
        match &self.kind {
            NodeKind::Div(d) => d.style,
            NodeKind::Text { style, .. } => LayoutStyle {
                width: Size::Auto,
                height: Size::Auto,
                // Ellipsis truncates horizontally only; never collapse line height in a column.
                shrink_x: if style.ellipsis { 1.0 } else { 0.0 },
                shrink_y: 0.0,
                ..Default::default()
            },
            NodeKind::Canvas { style, .. } => *style,
        }
    }
}

/// Persistent flat arena holding one frame's UI tree plus reusable text/layout/paint scratch buffers.
pub struct UiTree<S> {
    nodes: Vec<Node<S>>,
    text_buf: String,
    // Reusable scratch vectors for `arrange_children` (avoiding per-container Vec allocations).
    child_ids: Vec<usize>,
    child_styles: Vec<LayoutStyle>,
    child_measured: Vec<Vec2>,
    child_slots: Vec<FlexSlot>,
    child_rects: Vec<Rect>,
    clips: ClipStack,
}

impl<S> Default for UiTree<S> {
    fn default() -> Self {
        Self {
            nodes: Vec::with_capacity(64),
            text_buf: String::with_capacity(512),
            child_ids: Vec::with_capacity(16),
            child_styles: Vec::with_capacity(16),
            child_measured: Vec::with_capacity(16),
            child_slots: Vec::with_capacity(16),
            child_rects: Vec::with_capacity(16),
            clips: ClipStack::new(),
        }
    }
}

impl<S> UiTree<S> {
    /// Build a UI tree with `build`, run layout (`measure` + `arrange`), prepaint hitboxes/handlers
    /// into `interaction`, and paint clipped primitives into `scene`.
    pub fn render(
        &mut self,
        state: &S,
        viewport_size: Vec2,
        scale_factor: f32,
        interaction: &mut InteractionState<S>,
        scene: &mut Scene,
        build: impl FnOnce(&mut Ui<'_, S>),
    ) {
        self.nodes.clear();
        self.text_buf.clear();
        let root = {
            let mut ui = Ui {
                nodes: &mut self.nodes,
                text_buf: &mut self.text_buf,
                parent: None,
            };
            build(&mut ui);
            if ui.nodes.is_empty() {
                None
            } else {
                Some(0usize)
            }
        };

        let Some(root) = root else {
            let (_, saved) = interaction.begin_prepaint(&mut self.clips);
            interaction.finish_prepaint(saved);
            return;
        };

        // 1. Layout: bottom-up intrinsic measure, then top-down bounds assignment.
        self.measure_node(root, scale_factor, scene);
        let window_rect = Rect::new(0.0, 0.0, viewport_size.x, viewport_size.y);
        self.arrange_node(root, window_rect);

        // 2. Prepaint: collect hitboxes and local event handlers in paint order.
        let (mut pp, saved) = interaction.begin_prepaint(&mut self.clips);
        Self::prepaint_node(&mut self.nodes, root, state, &mut pp);
        interaction.finish_prepaint(saved);

        // 3. Paint: emit clipped painter's-order primitives into `scene`.
        let mut paint_cx = PaintCx::new(
            scene,
            &mut self.clips,
            interaction.hovered,
            interaction.active,
            scale_factor,
        );
        Self::paint_node(&self.nodes, &self.text_buf, root, state, &mut paint_cx);
    }

    fn measure_node(&mut self, idx: usize, scale: f32, scene: &Scene) -> Vec2 {
        if let NodeKind::Text { range, style } = &self.nodes[idx].kind {
            let measured = scene.text().measure_text(
                &self.text_buf[range.clone()],
                style.font_size,
                style.face,
                scale,
            );
            self.nodes[idx].measured = measured;
            return measured;
        }

        let style = self.nodes[idx].style();
        let mut main_sum = 0.0f32;
        let mut cross_max = 0.0f32;
        let mut child_count = 0usize;

        let mut child = self.nodes[idx].first_child;
        while let Some(c) = child {
            let next = self.nodes[c].next_sibling;
            let (c_main, c_cross) = style.axis.main_cross(self.measure_node(c, scale, scene));
            main_sum += c_main;
            cross_max = cross_max.max(c_cross);
            child_count += 1;
            child = next;
        }

        let gaps = style.gap * (child_count.saturating_sub(1) as f32);
        let (content_w, content_h) = match style.axis {
            Axis::Row => (main_sum + gaps, cross_max),
            Axis::Col => (cross_max, main_sum + gaps),
        };
        let w = match style.width {
            Size::Px(px) => px.max(0.0).max(style.min_width),
            Size::Auto => (content_w + style.padding.horizontal()).max(style.min_width),
            Size::Grow(_) => style.min_width,
        };
        let h = match style.height {
            Size::Px(px) => px.max(0.0),
            Size::Auto => content_h + style.padding.vertical(),
            Size::Grow(_) => 0.0,
        };
        let measured = Vec2::new(w, h);
        self.nodes[idx].measured = measured;
        measured
    }

    fn arrange_node(&mut self, idx: usize, bounds: Rect) {
        self.nodes[idx].bounds = bounds;
        if self.nodes[idx].first_child.is_none() {
            return;
        }
        let style = self.nodes[idx].style();

        // Populate flat scratch buffers, run `arrange_children`, and store each child's Rect
        // before recursing so recursion can safely reuse the same scratch vectors.
        self.child_ids.clear();
        self.child_styles.clear();
        self.child_measured.clear();
        let mut child = self.nodes[idx].first_child;
        while let Some(c) = child {
            self.child_ids.push(c);
            self.child_styles.push(self.nodes[c].style());
            self.child_measured.push(self.nodes[c].measured);
            child = self.nodes[c].next_sibling;
        }

        arrange_children(
            bounds,
            style,
            &self.child_styles,
            &self.child_measured,
            &mut self.child_slots,
            &mut self.child_rects,
        );

        for (&c, &rect) in self.child_ids.iter().zip(self.child_rects.iter()) {
            self.nodes[c].bounds = rect;
        }

        let mut child = self.nodes[idx].first_child;
        while let Some(c) = child {
            let next = self.nodes[c].next_sibling;
            let child_bounds = self.nodes[c].bounds;
            self.arrange_node(c, child_bounds);
            child = next;
        }
    }

    fn prepaint_node(nodes: &mut [Node<S>], idx: usize, state: &S, cx: &mut PrepaintCx<'_, S>) {
        let bounds = nodes[idx].bounds;
        let first_child = nodes[idx].first_child;
        let mut clip_children = false;

        match &mut nodes[idx].kind {
            NodeKind::Div(d) => {
                clip_children = d.clip_children;
                if let Some(id) = d.id {
                    cx.insert_hitbox(id, bounds);
                    if let Some(handlers) = d.handlers.take() {
                        cx.insert_handlers(id, *handlers);
                    }
                }
            }
            NodeKind::Text { .. } => {}
            NodeKind::Canvas { prepaint, .. } => {
                if let Some(cb) = prepaint.as_mut() {
                    cb(state, bounds, cx);
                }
            }
        }

        if clip_children {
            cx.push_clip(bounds);
        }
        let mut child = first_child;
        while let Some(c) = child {
            let next = nodes[c].next_sibling;
            Self::prepaint_node(nodes, c, state, cx);
            child = next;
        }
        if clip_children {
            cx.pop_clip();
        }
    }

    fn paint_node(
        nodes: &[Node<S>],
        text_buf: &str,
        idx: usize,
        state: &S,
        cx: &mut PaintCx<'_>,
    ) {
        let bounds = nodes[idx].bounds;
        let first_child = nodes[idx].first_child;
        let mut clip_children = false;

        match &nodes[idx].kind {
            NodeKind::Div(d) => {
                clip_children = d.clip_children;
                let fill = match d.id {
                    Some(id) if cx.is_active(id) => d.active_bg.or(d.hover_bg).or(d.bg),
                    Some(id) if cx.is_hovered(id) => d.hover_bg.or(d.bg),
                    _ => d.bg,
                };
                if fill.is_some() || d.border_width > 0.0 {
                    cx.rounded_rect(
                        bounds.x,
                        bounds.y,
                        bounds.w,
                        bounds.h,
                        d.corner_radius,
                        fill.unwrap_or(Color::TRANSPARENT),
                        d.border_width,
                        d.border_color,
                    );
                }
            }
            NodeKind::Text { range, style } => {
                let s = &text_buf[range.clone()];
                if style.ellipsis {
                    cx.text_ellipsis(
                        bounds.x,
                        bounds.y,
                        bounds.w,
                        s,
                        style.font_size,
                        style.face,
                        style.color,
                    );
                } else {
                    cx.text(bounds.x, bounds.y, s, style.font_size, style.face, style.color);
                }
            }
            NodeKind::Canvas { paint, .. } => {
                paint(state, bounds, cx);
            }
        }

        if clip_children {
            cx.push_clip(bounds);
        }
        let mut child = first_child;
        while let Some(c) = child {
            let next = nodes[c].next_sibling;
            Self::paint_node(nodes, text_buf, c, state, cx);
            child = next;
        }
        if clip_children {
            cx.pop_clip();
        }
    }
}

/// Scoped frame builder writing nodes directly into [`UiTree`]'s flat `Vec<Node<S>>`.
pub struct Ui<'a, S> {
    nodes: &'a mut Vec<Node<S>>,
    text_buf: &'a mut String,
    parent: Option<usize>,
}

#[allow(dead_code)]
impl<S> Ui<'_, S> {
    fn push_node(&mut self, kind: NodeKind<S>) -> usize {
        assert!(
            self.parent.is_some() || self.nodes.is_empty(),
            "UiTree expects a single root node"
        );
        let idx = self.nodes.len();
        self.nodes.push(Node {
            kind,
            first_child: None,
            last_child: None,
            next_sibling: None,
            measured: Vec2::ZERO,
            bounds: Rect::default(),
        });
        if let Some(p) = self.parent {
            if let Some(last) = self.nodes[p].last_child {
                self.nodes[last].next_sibling = Some(idx);
            } else {
                self.nodes[p].first_child = Some(idx);
            }
            self.nodes[p].last_child = Some(idx);
        }
        idx
    }

    /// Add a [`Div`] container and populate its children inside `children`.
    pub fn div<I: DivId>(&mut self, config: Div<S, I>, children: impl FnOnce(&mut Ui<'_, S>)) {
        let idx = self.push_node(NodeKind::Div(config.into_stored()));
        let prev = self.parent;
        self.parent = Some(idx);
        children(self);
        self.parent = prev;
    }

    /// Add a childless [`Div`] leaf (e.g. a spacer, divider, or simple button).
    pub fn leaf<I: DivId>(&mut self, config: Div<S, I>) {
        self.push_node(NodeKind::Div(config.into_stored()));
    }

    /// Add a single-line [`Text`] leaf copied into [`UiTree`]'s reusable text arena.
    pub fn text(&mut self, config: Text<'_>) {
        let start = self.text_buf.len();
        self.text_buf.push_str(config.content);
        let end = self.text_buf.len();
        self.push_node(NodeKind::Text {
            range: start..end,
            style: config.style,
        });
    }

    /// Format a single-line text leaf directly into [`UiTree`]'s text arena with zero allocations.
    pub fn text_fmt(&mut self, args: fmt::Arguments<'_>, style: TextStyle) {
        let start = self.text_buf.len();
        let _ = self.text_buf.write_fmt(args);
        let end = self.text_buf.len();
        self.push_node(NodeKind::Text {
            range: start..end,
            style,
        });
    }

    /// Add a fill-sized procedural canvas with both `prepaint` and `paint` callbacks.
    pub fn canvas(
        &mut self,
        prepaint: impl FnMut(&S, Rect, &mut PrepaintCx<'_, S>) + 'static,
        paint: impl Fn(&S, Rect, &mut PaintCx<'_>) + 'static,
    ) {
        self.push_node(NodeKind::Canvas {
            style: LayoutStyle {
                width: Size::FILL,
                height: Size::FILL,
                ..Default::default()
            },
            prepaint: Some(Box::new(prepaint)),
            paint: Box::new(paint),
        });
    }

    /// Add a fill-sized paint-only procedural canvas (no hitboxes or handlers).
    pub fn paint_canvas(&mut self, paint: impl Fn(&S, Rect, &mut PaintCx<'_>) + 'static) {
        self.push_node(NodeKind::Canvas {
            style: LayoutStyle {
                width: Size::FILL,
                height: Size::FILL,
                ..Default::default()
            },
            prepaint: None,
            paint: Box::new(paint),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Srgb;
    use crate::platform::Modifiers;

    #[test]
    fn ui_tree_layouts_clips_dispatches_clicks_and_reuses_capacity() {
        let mut tree = UiTree::<i32>::default();
        let mut inter = InteractionState::<i32>::default();
        let mut scene = Scene::new_headless();
        let mut clicks = 0i32;

        let build = |ui: &mut Ui<'_, i32>| {
            ui.div(div().row().size(200.0, 40.0).p_xy(10.0, 5.0).clip(), |ui| {
                ui.leaf(
                    div()
                        .size(60.0, 30.0)
                        .bg(Srgb::from_hex(0xFFFFFF).opaque())
                        .id("btn")
                        .on_click(|count: &mut i32| *count += 1),
                );
            });
        };

        tree.render(
            &clicks,
            Vec2::new(200.0, 40.0),
            2.0,
            &mut inter,
            &mut scene,
            build,
        );
        let quads = scene.quads().instances();
        assert_eq!(quads.len(), 1);
        assert_eq!(quads[0].bounds, [10.0, 5.0, 60.0, 30.0]);
        assert_eq!(quads[0].clip_rect, [0.0, 0.0, 200.0, 40.0]);

        let cap_after_first = tree.nodes.capacity();
        assert!(inter.on_left_press(Vec2::new(25.0, 15.0), Modifiers::default(), &mut clicks));
        assert_eq!(inter.cursor_hint(), CursorHint::Pointer);
        assert!(inter.on_left_release(Vec2::new(25.0, 15.0), &mut clicks));
        assert_eq!(clicks, 1);

        scene.clear();
        tree.render(
            &clicks,
            Vec2::new(200.0, 40.0),
            2.0,
            &mut inter,
            &mut scene,
            build,
        );
        assert_eq!(tree.nodes.capacity(), cap_after_first);
        assert_eq!(scene.quads().instances().len(), 1);
    }

    #[test]
    fn ui_tree_text_arena_measures_truncates_and_reuses_capacity() {
        let mut tree = UiTree::<f32>::default();
        let mut inter = InteractionState::<f32>::default();
        let mut scene = Scene::new_headless();

        let build = |ui: &mut Ui<'_, f32>, bpm: f32| {
            ui.div(div().row().size(120.0, 28.0).gap(6.0), |ui| {
                ui.text(text("BPM").medium().size(11.0));
                ui.text_fmt(
                    format_args!("{bpm:.1}"),
                    text_style().mono_medium().size(12.0),
                );
                ui.text(text("VeryLongClipTitleThatShouldTruncate").ellipsis());
            });
        };

        tree.render(
            &120.0,
            Vec2::new(120.0, 28.0),
            2.0,
            &mut inter,
            &mut scene,
            |ui| build(ui, 120.0),
        );
        let text_cap = tree.text_buf.capacity();
        assert!(!scene.text().instances().is_empty());

        scene.clear();
        tree.render(
            &128.5,
            Vec2::new(120.0, 28.0),
            2.0,
            &mut inter,
            &mut scene,
            |ui| build(ui, 128.5),
        );
        assert_eq!(tree.text_buf.capacity(), text_cap);
        assert!(!scene.text().instances().is_empty());
    }

    #[test]
    fn ellipsis_text_does_not_shrink_vertically_in_tight_column() {
        let mut tree = UiTree::<()>::default();
        let mut inter = InteractionState::<()>::default();
        let mut scene = Scene::new_headless();

        tree.render(
            &(),
            Vec2::new(120.0, 20.0),
            2.0,
            &mut inter,
            &mut scene,
            |ui| {
                ui.div(div().col().size(120.0, 20.0), |ui| {
                    ui.text(text("Track 1").size(12.0).ellipsis());
                    ui.leaf(div().size(120.0, 20.0));
                });
            },
        );
        // Node 1 = ellipsized Text, Node 2 = rigid 20pt sibling; label keeps full line height.
        assert!(tree.nodes[1].bounds.h > 8.0);
        assert!((tree.nodes[2].bounds.y - tree.nodes[1].bounds.h).abs() < 1e-3);
    }

    #[test]
    #[should_panic(expected = "UiTree expects a single root node")]
    fn ui_tree_rejects_multiple_root_nodes() {
        let mut tree = UiTree::<()>::default();
        let mut inter = InteractionState::<()>::default();
        let mut scene = Scene::new_headless();
        tree.render(
            &(),
            Vec2::new(100.0, 100.0),
            1.0,
            &mut inter,
            &mut scene,
            |ui| {
                ui.leaf(div());
                ui.leaf(div());
            },
        );
    }
}

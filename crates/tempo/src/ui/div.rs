use std::hash::Hash;
use std::marker::PhantomData;

use crate::quad::Color;
use crate::ui::element::{
    AnyElement, Element, ElementId, MeasureCx, PaintCx, PointerEvent, PrepaintCx, ScrollEvent,
};
use crate::ui::layout::{Align, Axis, Edges, Justify, LayoutStyle, Rect, Size, arrange_children};

/// Flex container and styled rounded-rectangle element.
pub struct Div<'a, S> {
    style: LayoutStyle,
    bg: Option<Color>,
    hover_bg: Option<Color>,
    active_bg: Option<Color>,
    border_width: f32,
    border_color: Color,
    corner_radius: f32,
    clip_children: bool,
    id: Option<ElementId>,
    on_click: Option<Box<dyn FnMut(&mut S)>>,
    on_scroll: Option<Box<dyn FnMut(ScrollEvent, &mut S)>>,
    on_middle_drag: Option<Box<dyn FnMut(PointerEvent, &mut S)>>,
    children: Vec<AnyElement<'a, S>>,

    // Populated during the layout phase.
    child_measured: Vec<(f32, f32)>,
    bounds: Rect,
}

pub fn div<'a, S>() -> Div<'a, S> {
    Div {
        style: LayoutStyle::default(),
        bg: None,
        hover_bg: None,
        active_bg: None,
        border_width: 0.0,
        border_color: Color::TRANSPARENT,
        corner_radius: 0.0,
        clip_children: false,
        id: None,
        on_click: None,
        on_scroll: None,
        on_middle_drag: None,
        children: Vec::new(),
        child_measured: Vec::new(),
        bounds: Rect::default(),
    }
}

impl<'a, S> Div<'a, S> {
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

    #[allow(dead_code)]
    pub fn justify(mut self, justify: Justify) -> Self {
        self.style.justify = justify;
        self
    }

    pub fn center(mut self) -> Self {
        self.style.align = Align::Center;
        self.style.justify = Justify::Center;
        self
    }

    pub fn w(mut self, px: f32) -> Self {
        self.style.width = Size::Px(px);
        self
    }

    pub fn h(mut self, px: f32) -> Self {
        self.style.height = Size::Px(px);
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

    pub fn grow(mut self) -> Self {
        self.style.width = Size::FILL;
        self.style.height = Size::FILL;
        self
    }

    #[allow(dead_code)]
    pub fn p(mut self, px: f32) -> Self {
        self.style.padding = Edges::all(px);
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

    pub fn gap(mut self, px: f32) -> Self {
        self.style.gap = px;
        self
    }

    pub fn clip(mut self) -> Self {
        self.clip_children = true;
        self
    }

    pub fn scroll_y(mut self, offset_px: f32) -> Self {
        self.style.scroll_y = offset_px;
        self
    }

    pub fn bg(mut self, color: Color) -> Self {
        self.bg = Some(color);
        self
    }

    pub fn hover_bg(mut self, color: Color) -> Self {
        self.hover_bg = Some(color);
        self
    }

    pub fn active_bg(mut self, color: Color) -> Self {
        self.active_bg = Some(color);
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

    pub fn id(mut self, key: impl Hash) -> Self {
        self.id = Some(ElementId::new(key));
        self
    }

    pub fn on_click(mut self, f: impl FnMut(&mut S) + 'static) -> Self {
        self.on_click = Some(Box::new(f));
        self
    }

    pub fn on_scroll(mut self, f: impl FnMut(ScrollEvent, &mut S) + 'static) -> Self {
        self.on_scroll = Some(Box::new(f));
        self
    }

    pub fn on_middle_drag(mut self, f: impl FnMut(PointerEvent, &mut S) + 'static) -> Self {
        self.on_middle_drag = Some(Box::new(f));
        self
    }

    pub fn child(mut self, child: impl Element<S> + 'a) -> Self {
        self.children.push(Box::new(child));
        self
    }

    pub fn children<I, E>(mut self, iter: I) -> Self
    where
        I: IntoIterator<Item = E>,
        E: Element<S> + 'a,
    {
        for child in iter {
            self.children.push(Box::new(child));
        }
        self
    }
}

impl<S> Element<S> for Div<'_, S> {
    fn layout_style(&self) -> LayoutStyle {
        self.style
    }

    fn measure(&mut self, cx: &MeasureCx) -> (f32, f32) {
        self.child_measured.clear();
        self.child_measured.reserve(self.children.len());

        let mut main_sum = 0.0f32;
        let mut cross_max = 0.0f32;

        for child in &mut self.children {
            let (cw, ch) = child.measure(cx);
            self.child_measured.push((cw, ch));
            match self.style.axis {
                Axis::Row => {
                    main_sum += cw;
                    cross_max = cross_max.max(ch);
                }
                Axis::Col => {
                    main_sum += ch;
                    cross_max = cross_max.max(cw);
                }
            }
        }

        let gaps = self.style.gap * (self.children.len().saturating_sub(1) as f32);
        let (content_w, content_h) = match self.style.axis {
            Axis::Row => (
                main_sum + gaps + self.style.padding.horizontal(),
                cross_max + self.style.padding.vertical(),
            ),
            Axis::Col => (
                cross_max + self.style.padding.horizontal(),
                main_sum + gaps + self.style.padding.vertical(),
            ),
        };

        let w = match self.style.width {
            Size::Px(px) => px,
            Size::Auto => content_w,
            Size::Grow(_) => 0.0,
        };
        let h = match self.style.height {
            Size::Px(px) => px,
            Size::Auto => content_h,
            Size::Grow(_) => 0.0,
        };
        (w, h)
    }

    fn arrange(&mut self, bounds: Rect) {
        self.bounds = bounds;
        if self.children.is_empty() {
            return;
        }
        let child_styles: Vec<LayoutStyle> =
            self.children.iter().map(|c| c.layout_style()).collect();
        let rects = arrange_children(bounds, self.style, &child_styles, &self.child_measured);
        for (child, rect) in self.children.iter_mut().zip(rects) {
            child.arrange(rect);
        }
    }

    fn prepaint(&mut self, cx: &mut PrepaintCx<S>) {
        debug_assert!(
            self.id.is_some()
                || (self.on_click.is_none()
                    && self.on_scroll.is_none()
                    && self.on_middle_drag.is_none()),
            "interactive Div requires .id(...) before attaching handlers"
        );
        if let Some(id) = self.id {
            cx.insert_hitbox(id, self.bounds);
            if let Some(cb) = self.on_click.take() {
                cx.insert_click_boxed(id, cb);
                cx.set_cursor(id, crate::ui::element::CursorHint::Pointer);
            }
            if let Some(cb) = self.on_scroll.take() {
                cx.insert_scroll_boxed(id, cb);
            }
            if let Some(cb) = self.on_middle_drag.take() {
                cx.insert_middle_drag_boxed(id, cb);
            }
        }
        if self.clip_children {
            cx.push_clip(self.bounds);
        }
        for child in &mut self.children {
            child.prepaint(cx);
        }
        if self.clip_children {
            cx.pop_clip();
        }
    }

    fn paint(&mut self, cx: &mut PaintCx) {
        let active = self.id.is_some_and(|id| cx.is_active(id));
        let hovered = self.id.is_some_and(|id| cx.is_hovered(id));

        let fill = if active && self.active_bg.is_some() {
            self.active_bg
        } else if hovered && self.hover_bg.is_some() {
            self.hover_bg
        } else {
            self.bg
        };

        if fill.is_some() || self.border_width > 0.0 {
            cx.rounded_rect(
                self.bounds.x,
                self.bounds.y,
                self.bounds.w,
                self.bounds.h,
                self.corner_radius,
                fill.unwrap_or(Color::TRANSPARENT),
                self.border_width,
                self.border_color,
            );
        }

        if self.clip_children {
            cx.push_clip(self.bounds);
        }
        for child in &mut self.children {
            child.paint(cx);
        }
        if self.clip_children {
            cx.pop_clip();
        }
    }
}

/// Layout-participating element with custom `prepaint` and `paint` callbacks.
pub struct Canvas<S, Prepaint, Paint> {
    style: LayoutStyle,
    clip: bool,
    bounds: Rect,
    prepaint_fn: Prepaint,
    paint_fn: Paint,
    _state: PhantomData<fn(&mut S)>,
}

pub fn canvas<S, Prepaint, Paint>(
    prepaint_fn: Prepaint,
    paint_fn: Paint,
) -> Canvas<S, Prepaint, Paint>
where
    Prepaint: FnMut(Rect, &mut PrepaintCx<S>),
    Paint: FnMut(Rect, &mut PaintCx),
{
    Canvas {
        style: LayoutStyle {
            width: Size::FILL,
            height: Size::FILL,
            ..Default::default()
        },
        clip: true,
        bounds: Rect::default(),
        prepaint_fn,
        paint_fn,
        _state: PhantomData,
    }
}

impl<S, Prepaint, Paint> Canvas<S, Prepaint, Paint> {
    #[allow(dead_code)]
    pub fn w(mut self, px: f32) -> Self {
        self.style.width = Size::Px(px);
        self
    }

    #[allow(dead_code)]
    pub fn h(mut self, px: f32) -> Self {
        self.style.height = Size::Px(px);
        self
    }
}

impl<S, Prepaint, Paint> Element<S> for Canvas<S, Prepaint, Paint>
where
    Prepaint: FnMut(Rect, &mut PrepaintCx<S>),
    Paint: FnMut(Rect, &mut PaintCx),
{
    fn layout_style(&self) -> LayoutStyle {
        self.style
    }

    fn measure(&mut self, _cx: &MeasureCx) -> (f32, f32) {
        let w = match self.style.width {
            Size::Px(px) => px,
            _ => 0.0,
        };
        let h = match self.style.height {
            Size::Px(px) => px,
            _ => 0.0,
        };
        (w, h)
    }

    fn arrange(&mut self, bounds: Rect) {
        self.bounds = bounds;
    }

    fn prepaint(&mut self, cx: &mut PrepaintCx<S>) {
        if self.clip {
            cx.push_clip(self.bounds);
        }
        (self.prepaint_fn)(self.bounds, cx);
        if self.clip {
            cx.pop_clip();
        }
    }

    fn paint(&mut self, cx: &mut PaintCx) {
        if self.clip {
            cx.push_clip(self.bounds);
        }
        (self.paint_fn)(self.bounds, cx);
        if self.clip {
            cx.pop_clip();
        }
    }
}

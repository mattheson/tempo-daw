use std::borrow::Cow;

use crate::quad::Color;
use crate::ui::element::{Element, MeasureCx, PaintCx, PrepaintCx};
use crate::ui::layout::{LayoutStyle, Rect, Size};

/// Single-line text element measured from font metrics and rendered through the glyph atlas.
pub struct Text<'a> {
    content: Cow<'a, str>,
    font_size: f32,
    color: Color,
    bounds: Rect,
}

pub fn text<'a>(content: impl Into<Cow<'a, str>>) -> Text<'a> {
    Text {
        content: content.into(),
        font_size: 12.0,
        color: Color::srgb(220, 226, 238, 1.0),
        bounds: Rect::default(),
    }
}

impl<'a> Text<'a> {
    pub fn size(mut self, px: f32) -> Self {
        self.font_size = px;
        self
    }

    pub fn color(mut self, color: Color) -> Self {
        self.color = color;
        self
    }
}

impl<S> Element<S> for Text<'_> {
    fn layout_style(&self) -> LayoutStyle {
        LayoutStyle {
            width: Size::Auto,
            height: Size::Auto,
            ..Default::default()
        }
    }

    fn measure(&mut self, cx: &MeasureCx) -> (f32, f32) {
        cx.fonts
            .measure_text(&self.content, self.font_size, cx.scale_factor)
    }

    fn arrange(&mut self, bounds: Rect) {
        self.bounds = bounds;
    }

    fn prepaint(&mut self, _cx: &mut PrepaintCx<S>) {}

    fn paint(&mut self, cx: &mut PaintCx) {
        cx.draw_text(
            self.bounds.x,
            self.bounds.y,
            &self.content,
            self.font_size,
            self.color,
        );
    }
}

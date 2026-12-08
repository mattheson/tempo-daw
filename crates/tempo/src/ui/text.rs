//! Single-line [`Text`] element measured via [`FontSystem`](crate::text::FontSystem) and rendered through the glyph atlas.

use std::borrow::Cow;

use crate::quad::Color;
use crate::text::FontFace;
use crate::ui::element::{Element, MeasureCx, PaintCx, PrepaintCx};
use crate::ui::layout::{LayoutStyle, Rect, Size};

/// Single-line text [`Element`] measured from font metrics and rendered through the glyph atlas.
pub struct Text<'a> {
    content: Cow<'a, str>,
    font_size: f32,
    face: FontFace,
    color: Color,
    ellipsis: bool,
    bounds: Rect,
}

/// Construct a [`Text`] element defaulting to `12.0` pt [`FontFace::UiRegular`].
pub fn text<'a>(content: impl Into<Cow<'a, str>>) -> Text<'a> {
    Text {
        content: content.into(),
        font_size: 12.0,
        face: FontFace::UiRegular,
        color: Color::srgb(236, 237, 239, 1.0),
        ellipsis: false,
        bounds: Rect::default(),
    }
}

impl<'a> Text<'a> {
    pub fn size(mut self, px: f32) -> Self {
        self.font_size = px;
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

impl<S> Element<S> for Text<'_> {
    fn layout_style(&self) -> LayoutStyle {
        LayoutStyle {
            width: Size::Auto,
            height: Size::Auto,
            shrink: if self.ellipsis { 1.0 } else { 0.0 },
            ..Default::default()
        }
    }

    fn measure(&mut self, cx: &MeasureCx) -> (f32, f32) {
        cx.fonts
            .measure_text(&self.content, self.font_size, self.face, cx.scale_factor)
    }

    fn arrange(&mut self, bounds: Rect) {
        self.bounds = bounds;
    }

    fn prepaint(&mut self, _cx: &mut PrepaintCx<S>) {}

    fn paint(&mut self, cx: &mut PaintCx) {
        if self.ellipsis {
            cx.draw_text_ellipsis(
                self.bounds.x,
                self.bounds.y,
                self.bounds.w,
                &self.content,
                self.font_size,
                self.face,
                self.color,
            );
        } else {
            cx.draw_text(
                self.bounds.x,
                self.bounds.y,
                &self.content,
                self.font_size,
                self.face,
                self.color,
            );
        }
    }
}

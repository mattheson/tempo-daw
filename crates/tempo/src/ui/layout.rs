//! Lightweight flexbox-style 2D layout engine in logical points (top-left origin).

use crate::scene::ClipRect;

/// Axis-aligned rectangle in logical points (top-left origin, half-open `[x, right) x [y, bottom)`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    /// Construct a rectangle with non-negative `w` and `h` (clamped `>= 0.0`).
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self {
            x,
            y,
            w: w.max(0.0),
            h: h.max(0.0),
        }
    }

    pub fn right(self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(self) -> f32 {
        self.y + self.h
    }

    /// Half-open point containment: `x in [self.x, right)` and `y in [self.y, bottom)`.
    pub fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }

    pub fn inset(self, edges: Edges) -> Self {
        Self::new(
            self.x + edges.left,
            self.y + edges.top,
            self.w - edges.left - edges.right,
            self.h - edges.top - edges.bottom,
        )
    }

    pub fn to_clip_rect(self) -> ClipRect {
        ClipRect::new(self.x, self.y, self.w, self.h)
    }
}

/// Padding insets in logical points.
#[derive(Clone, Copy, Debug, Default)]
pub struct Edges {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl Edges {
    pub fn xy(horizontal: f32, vertical: f32) -> Self {
        Self {
            top: vertical,
            right: horizontal,
            bottom: vertical,
            left: horizontal,
        }
    }

    pub fn horizontal(self) -> f32 {
        self.left + self.right
    }

    pub fn vertical(self) -> f32 {
        self.top + self.bottom
    }
}

/// Primary layout axis of a container.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Axis {
    #[default]
    Row,
    Col,
}

/// Cross-axis alignment of children inside a container.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Align {
    #[default]
    Stretch,
    Start,
    Center,
    End,
}

/// Main-axis distribution of children when there are no [`Size::Grow`] items.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Justify {
    #[default]
    Start,
    Center,
    End,
}

/// Sizing rule along a single axis in logical points.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Size {
    /// Size to fit intrinsic content.
    #[default]
    Auto,
    /// Fixed logical-point size.
    Px(f32),
    /// Proportional share of remaining main-axis space (or fill cross-axis).
    Grow(f32),
}

impl Size {
    pub const FILL: Self = Self::Grow(1.0);
}

/// Flex container and item layout parameters in logical points.
#[derive(Clone, Copy, Debug, Default)]
pub struct LayoutStyle {
    pub axis: Axis,
    pub align: Align,
    pub justify: Justify,
    pub width: Size,
    pub height: Size,
    /// Minimum main-axis width in logical points (clamped `>= 0.0`).
    pub min_width: f32,
    /// Flex-shrink weight when main-axis children overflow (`0.0` = rigid).
    pub shrink: f32,
    pub padding: Edges,
    pub gap: f32,
    /// Vertical scroll offset in logical points subtracted from each child's Y position.
    pub scroll_y: f32,
}

impl LayoutStyle {
    pub fn main_size(&self, axis: Axis) -> Size {
        match axis {
            Axis::Row => self.width,
            Axis::Col => self.height,
        }
    }

    pub fn cross_size(&self, axis: Axis) -> Size {
        match axis {
            Axis::Row => self.height,
            Axis::Col => self.width,
        }
    }
}

/// Compute logical-point child [`Rect`]s inside `container` according to `style`, writing results
/// into `out` (cleared first) to avoid per-container heap allocations.
pub fn arrange_children(
    container: Rect,
    style: LayoutStyle,
    child_styles: &[LayoutStyle],
    measured: &[(f32, f32)],
    out: &mut Vec<Rect>,
) {
    out.clear();
    let count = child_styles.len();
    if count == 0 {
        return;
    }

    let inner = container.inset(style.padding);
    let (avail_main, avail_cross) = match style.axis {
        Axis::Row => (inner.w, inner.h),
        Axis::Col => (inner.h, inner.w),
    };
    let total_gap = style.gap * (count.saturating_sub(1) as f32);

    let mut fixed_main = 0.0f32;
    let mut total_grow = 0.0f32;
    for (cs, &(mw, mh)) in child_styles.iter().zip(measured.iter()) {
        match cs.main_size(style.axis) {
            Size::Auto => {
                fixed_main += match style.axis {
                    Axis::Row => mw,
                    Axis::Col => mh,
                };
            }
            Size::Px(px) => fixed_main += px.max(0.0),
            Size::Grow(weight) if weight.is_finite() && weight > 0.0 => total_grow += weight,
            Size::Grow(_) => {}
        }
    }

    let mut remaining = (avail_main - fixed_main - total_gap).max(0.0);

    // Reserve main-axis `min_width` for growable items so narrow viewports shrink shrinkable
    // siblings before crushing a growable item below its floor.
    let mut grow_min_floor = 0.0f32;
    if style.axis == Axis::Row && total_grow > 0.0 {
        for cs in child_styles {
            if let Size::Grow(w) = cs.main_size(style.axis) {
                if w.is_finite() && w > 0.0 && cs.min_width > 0.0 {
                    grow_min_floor += cs.min_width;
                }
            }
        }
    }
    let overflow = (fixed_main + total_gap + grow_min_floor - avail_main).max(0.0);

    // Resolve main-axis sizes in `out[i].w` (`-1.0` = unfrozen positive `Grow`), reusing `out`
    // as zero-alloc scratch (`out[i].x = 1.0` marks a shrinkable item frozen at its floor).
    out.resize(count, Rect::default());
    for (i, (cs, &(mw, mh))) in child_styles.iter().zip(measured.iter()).enumerate() {
        out[i].x = 0.0;
        match cs.main_size(style.axis) {
            Size::Grow(weight) if total_grow > 0.0 && weight.is_finite() && weight > 0.0 => {
                out[i].w = -1.0;
            }
            Size::Grow(_) => out[i].w = 0.0,
            Size::Auto => {
                out[i].w = match style.axis {
                    Axis::Row => mw,
                    Axis::Col => mh,
                };
            }
            Size::Px(px) => out[i].w = px.max(0.0),
        }
    }

    // Iteratively shrink `Auto`/`Px` siblings while honoring `min_width` floors on `Axis::Row`,
    // redistributing remaining deficit to unfrozen shrinkable siblings.
    let mut total_shrunk = 0.0f32;
    if overflow > 0.0 {
        let mut deficit = overflow;
        loop {
            if deficit <= 1e-4 {
                break;
            }
            let mut active_weight = 0.0f32;
            for (i, cs) in child_styles.iter().enumerate() {
                if out[i].x != 0.0 || matches!(cs.main_size(style.axis), Size::Grow(_)) {
                    continue;
                }
                let sw = if cs.shrink.is_finite() {
                    cs.shrink.max(0.0)
                } else {
                    0.0
                };
                let floor = if style.axis == Axis::Row {
                    cs.min_width.min(out[i].w)
                } else {
                    0.0
                };
                if sw > 0.0 && out[i].w > floor + 1e-4 {
                    active_weight += out[i].w * sw;
                }
            }
            if active_weight <= 0.0 {
                break;
            }

            let mut froze_any = false;
            for (i, cs) in child_styles.iter().enumerate() {
                if out[i].x != 0.0 || matches!(cs.main_size(style.axis), Size::Grow(_)) {
                    continue;
                }
                let sw = if cs.shrink.is_finite() {
                    cs.shrink.max(0.0)
                } else {
                    0.0
                };
                let floor = if style.axis == Axis::Row {
                    cs.min_width.min(out[i].w)
                } else {
                    0.0
                };
                if sw > 0.0 && out[i].w > floor + 1e-4 {
                    let cut = deficit * (out[i].w * sw / active_weight);
                    if out[i].w - cut <= floor + 1e-4 {
                        let applied = (out[i].w - floor).max(0.0);
                        out[i].w = floor;
                        out[i].x = 1.0;
                        deficit = (deficit - applied).max(0.0);
                        total_shrunk += applied;
                        froze_any = true;
                    }
                }
            }
            if !froze_any {
                for (i, cs) in child_styles.iter().enumerate() {
                    if out[i].x != 0.0 || matches!(cs.main_size(style.axis), Size::Grow(_)) {
                        continue;
                    }
                    let sw = if cs.shrink.is_finite() {
                        cs.shrink.max(0.0)
                    } else {
                        0.0
                    };
                    let floor = if style.axis == Axis::Row {
                        cs.min_width.min(out[i].w)
                    } else {
                        0.0
                    };
                    if sw > 0.0 && out[i].w > floor + 1e-4 {
                        let cut = deficit * (out[i].w * sw / active_weight);
                        let next = (out[i].w - cut).max(floor);
                        total_shrunk += out[i].w - next;
                        out[i].w = next;
                    }
                }
                break;
            }
        }
    }

    if total_shrunk > 0.0 {
        remaining = (avail_main - (fixed_main - total_shrunk) - total_gap).max(0.0);
    }

    let start_offset = if total_grow == 0.0 {
        let content_main = (fixed_main - total_shrunk) + total_gap;
        let extra = (avail_main - content_main).max(0.0);
        match style.justify {
            Justify::Start => 0.0,
            Justify::Center => extra * 0.5,
            Justify::End => extra,
        }
    } else {
        0.0
    };

    // Iteratively freeze any `Grow` item whose proportional share violates `min_width`,
    // redistributing the remaining space among unfrozen `Grow` siblings so rows never overflow.
    if total_grow > 0.0 {
        let mut free_main = remaining;
        let mut free_grow = total_grow;
        loop {
            let mut froze_any = false;
            for (i, cs) in child_styles.iter().enumerate() {
                if out[i].w >= 0.0 {
                    continue;
                }
                if let Size::Grow(weight) = cs.main_size(style.axis) {
                    let share = if free_grow > 0.0 {
                        free_main * (weight / free_grow)
                    } else {
                        0.0
                    };
                    let floor = if style.axis == Axis::Row {
                        cs.min_width
                    } else {
                        0.0
                    };
                    if floor > 0.0 && share < floor {
                        out[i].w = floor;
                        free_main = (free_main - floor).max(0.0);
                        free_grow -= weight;
                        froze_any = true;
                    }
                }
            }
            if !froze_any {
                break;
            }
        }
        for (i, cs) in child_styles.iter().enumerate() {
            if out[i].w < 0.0 {
                out[i].w = match cs.main_size(style.axis) {
                    Size::Grow(weight) if free_grow > 0.0 => free_main * (weight / free_grow),
                    _ => 0.0,
                };
            }
        }
    }

    let mut cursor_main = start_offset;
    for (i, (cs, &(mw, mh))) in child_styles.iter().zip(measured.iter()).enumerate() {
        let child_main = out[i].w;

        let child_cross = match cs.cross_size(style.axis) {
            Size::Px(px) => px.max(0.0),
            Size::Grow(_) => avail_cross,
            Size::Auto => match style.align {
                Align::Stretch => avail_cross,
                _ => match style.axis {
                    Axis::Row => mh,
                    Axis::Col => mw,
                },
            },
        };

        let cross_offset = match style.align {
            Align::Stretch | Align::Start => 0.0,
            Align::Center => (avail_cross - child_cross) * 0.5,
            Align::End => avail_cross - child_cross,
        };

        out[i] = match style.axis {
            Axis::Row => Rect::new(
                inner.x + cursor_main,
                inner.y + cross_offset - style.scroll_y,
                child_main,
                child_cross,
            ),
            Axis::Col => Rect::new(
                inner.x + cross_offset,
                inner.y + cursor_main - style.scroll_y,
                child_cross,
                child_main,
            ),
        };
        cursor_main += child_main + style.gap;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrange_children_ignores_nan_and_negative_flex_weights() {
        let style = LayoutStyle {
            axis: Axis::Row,
            ..Default::default()
        };
        let children = [
            LayoutStyle {
                width: Size::Grow(f32::NAN),
                ..Default::default()
            },
            LayoutStyle {
                width: Size::Grow(-2.0),
                ..Default::default()
            },
            LayoutStyle {
                width: Size::Grow(1.0),
                ..Default::default()
            },
        ];
        let mut rects = Vec::new();
        arrange_children(
            Rect::new(0.0, 0.0, 300.0, 40.0),
            style,
            &children,
            &[(0.0, 0.0); 3],
            &mut rects,
        );
        assert_eq!(rects[0].w, 0.0);
        assert_eq!(rects[1].w, 0.0);
        assert!((rects[2].w - 300.0).abs() < 1e-3);
    }

    #[test]
    fn arrange_children_shrinks_only_shrinkable_items_on_overflow() {
        let style = LayoutStyle {
            axis: Axis::Row,
            gap: 10.0,
            ..Default::default()
        };
        let children = [
            LayoutStyle {
                width: Size::Px(100.0),
                shrink: 0.0,
                ..Default::default()
            },
            LayoutStyle {
                width: Size::Px(150.0),
                shrink: 1.0,
                ..Default::default()
            },
        ];
        let mut rects = Vec::new();
        arrange_children(
            Rect::new(0.0, 0.0, 200.0, 30.0),
            style,
            &children,
            &[(100.0, 30.0), (150.0, 30.0)],
            &mut rects,
        );
        assert!((rects[0].w - 100.0).abs() < 1e-3);
        assert!((rects[1].w - 90.0).abs() < 1e-3);
    }

    #[test]
    fn arrange_children_shrinks_siblings_to_preserve_grow_min_width() {
        let style = LayoutStyle {
            axis: Axis::Row,
            ..Default::default()
        };
        let children = [
            LayoutStyle {
                width: Size::Px(120.0),
                shrink: 1.0,
                ..Default::default()
            },
            LayoutStyle {
                width: Size::FILL,
                min_width: 60.0,
                ..Default::default()
            },
        ];
        let mut rects = Vec::new();
        arrange_children(
            Rect::new(0.0, 0.0, 150.0, 30.0),
            style,
            &children,
            &[(120.0, 30.0), (0.0, 30.0)],
            &mut rects,
        );
        assert!((rects[0].w - 90.0).abs() < 1e-3);
        assert!((rects[1].w - 60.0).abs() < 1e-3);
    }

    #[test]
    fn arrange_children_redistributes_remaining_space_when_grow_hits_min_width() {
        let style = LayoutStyle {
            axis: Axis::Row,
            ..Default::default()
        };
        // Cascading floors: 60 + 30 + 10 = 100 (no overflow).
        let children = [
            LayoutStyle {
                width: Size::FILL,
                min_width: 60.0,
                ..Default::default()
            },
            LayoutStyle {
                width: Size::FILL,
                min_width: 30.0,
                ..Default::default()
            },
            LayoutStyle {
                width: Size::FILL,
                min_width: 0.0,
                ..Default::default()
            },
        ];
        let mut rects = Vec::new();
        arrange_children(
            Rect::new(0.0, 0.0, 100.0, 30.0),
            style,
            &children,
            &[(0.0, 30.0); 3],
            &mut rects,
        );
        assert!((rects[0].w - 60.0).abs() < 1e-3);
        assert!((rects[1].w - 30.0).abs() < 1e-3);
        assert!((rects[2].w - 10.0).abs() < 1e-3);
        assert!((rects[2].right() - 100.0).abs() < 1e-3);
    }

    #[test]
    fn arrange_children_honors_min_width_on_shrinkable_fixed_and_auto_children() {
        let style = LayoutStyle {
            axis: Axis::Row,
            ..Default::default()
        };
        let children = [
            LayoutStyle {
                width: Size::Px(100.0),
                min_width: 80.0,
                shrink: 1.0,
                ..Default::default()
            },
            LayoutStyle {
                width: Size::Auto,
                min_width: 0.0,
                shrink: 1.0,
                ..Default::default()
            },
        ];
        let mut rects = Vec::new();
        arrange_children(
            Rect::new(0.0, 0.0, 100.0, 30.0),
            style,
            &children,
            &[(100.0, 30.0), (40.0, 30.0)],
            &mut rects,
        );
        assert!((rects[0].w - 80.0).abs() < 1e-3);
        assert!((rects[1].w - 20.0).abs() < 1e-3);
        assert!((rects[1].right() - 100.0).abs() < 1e-3);
    }
}

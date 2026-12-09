//! Single-axis flex layout solver and logical-point geometry primitives ([`Rect`], [`Edges`], [`LayoutStyle`]).

use crate::quad::ClipRect;

/// Axis-aligned rectangle in logical points (top-left origin, half-open containment `[x, right) × [y, bottom)`).
#[derive(Clone, Copy, Debug, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    /// Construct a rectangle in logical points, clamping negative `w`/`h` to `0.0`.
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

    /// Half-open point test in logical points: `x <= px < right()` and `y <= py < bottom()`.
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

/// Edge insets (padding) in logical points.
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

/// Primary layout direction of a container.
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

/// Main-axis distribution of children when no child uses [`Size::Grow`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Justify {
    #[default]
    Start,
    Center,
    End,
}

/// Sizing rule along a single layout axis.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Size {
    /// Size to fit intrinsic content.
    #[default]
    Auto,
    /// Fixed size in logical points.
    Px(f32),
    /// Take a proportional share of remaining parent space (or fill the cross-axis).
    Grow(f32),
}

impl Size {
    pub const FILL: Self = Self::Grow(1.0);
}

/// Layout properties declared by every [`Element`](super::Element) (lengths in logical points).
#[derive(Clone, Copy, Debug, Default)]
pub struct LayoutStyle {
    pub axis: Axis,
    pub align: Align,
    pub justify: Justify,
    pub width: Size,
    pub height: Size,
    /// Minimum width along [`Axis::Row`] in logical points.
    pub min_width: f32,
    /// Relative flex-shrink weight along the parent's main axis on overflow (`0.0` disables shrinking).
    pub shrink: f32,
    pub padding: Edges,
    pub gap: f32,
    /// Vertical scroll offset in logical points subtracted from children's `y` positions.
    pub scroll_y: f32,
}

#[inline]
fn positive_finite(v: f32) -> f32 {
    if v.is_finite() && v > 0.0 { v } else { 0.0 }
}

/// Distribute `container_bounds` across children in logical points using each child's style and measured size.
///
/// Resolves fixed/auto bases, proportionally shrinks `shrink > 0` items on overflow down to
/// `min_width`, distributes remaining space across [`Size::Grow`] children, and places children
/// sequentially with `justify`, `align`, and `scroll_y`.
pub fn arrange_children(
    container_bounds: Rect,
    style: LayoutStyle,
    child_styles: &[LayoutStyle],
    child_measured: &[(f32, f32)],
) -> Vec<Rect> {
    let count = child_styles.len();
    if count == 0 {
        return Vec::new();
    }

    let inner = container_bounds.inset(style.padding);
    let gap = positive_finite(style.gap);
    let total_gaps = gap * (count.saturating_sub(1) as f32);

    let inner_main = match style.axis {
        Axis::Row => inner.w,
        Axis::Col => inner.h,
    };
    let inner_cross = match style.axis {
        Axis::Row => inner.h,
        Axis::Col => inner.w,
    };

    // 1. Collect per-child main-axis constraints in a unified model:
    //    - `Px`/`Auto` contribute their base size (and may shrink down to `min_main` on overflow).
    //    - `Grow` contributes `min_main` to overflow detection so shrinkable siblings yield space
    //      before a `Grow` item is compressed below its `min_width`, while sharing slack from
    //      flex-basis 0 when space is available (preserving equal centering).
    let mut main_sizes = vec![0.0f32; count];
    let mut non_grow_sum = 0.0f32;
    let mut grow_min_sum = 0.0f32;
    let mut grow_weight_sum = 0.0f32;
    let mut has_grow = false;
    let mut has_shrink = false;

    for (i, cs) in child_styles.iter().enumerate() {
        let main_spec = match style.axis {
            Axis::Row => cs.width,
            Axis::Col => cs.height,
        };
        let measured_main = match style.axis {
            Axis::Row => positive_finite(child_measured[i].0),
            Axis::Col => positive_finite(child_measured[i].1),
        };
        let min_main = match style.axis {
            Axis::Row => positive_finite(cs.min_width),
            Axis::Col => 0.0,
        };
        match main_spec {
            Size::Px(px) => {
                let base = positive_finite(px);
                main_sizes[i] = base;
                non_grow_sum += base;
                if positive_finite(cs.shrink) > 0.0 && base > min_main {
                    has_shrink = true;
                }
            }
            Size::Auto => {
                main_sizes[i] = measured_main;
                non_grow_sum += measured_main;
                if positive_finite(cs.shrink) > 0.0 && measured_main > min_main {
                    has_shrink = true;
                }
            }
            Size::Grow(w) => {
                has_grow = true;
                grow_min_sum += min_main;
                grow_weight_sum += positive_finite(w);
            }
        }
    }

    // 2. If fixed/auto bases plus `Grow` minimums exceed `inner_main`, shrink shrinkable siblings.
    let overflow = (non_grow_sum + grow_min_sum + total_gaps - inner_main).max(0.0);
    if overflow > 0.0 && has_shrink {
        let mut frozen = vec![false; count];
        let mut max_shrink = vec![0.0f32; count];
        let mut weights = vec![0.0f32; count];
        let mut active_weight = 0.0f32;

        for (i, cs) in child_styles.iter().enumerate() {
            let main_spec = match style.axis {
                Axis::Row => cs.width,
                Axis::Col => cs.height,
            };
            let weight = positive_finite(cs.shrink);
            if matches!(main_spec, Size::Grow(_)) || weight <= 0.0 {
                frozen[i] = true;
                continue;
            }
            let min_main = match style.axis {
                Axis::Row => positive_finite(cs.min_width),
                Axis::Col => 0.0,
            };
            let avail = (main_sizes[i] - min_main).max(0.0);
            if avail > 0.0 {
                max_shrink[i] = avail;
                weights[i] = weight;
                active_weight += weight;
            } else {
                frozen[i] = true;
            }
        }

        let mut rem_overflow = overflow;
        loop {
            if rem_overflow <= 0.0 || active_weight <= 0.0 {
                break;
            }
            let mut froze_any = false;
            for i in 0..count {
                if frozen[i] {
                    continue;
                }
                if rem_overflow <= 0.0 || active_weight <= 0.0 {
                    break;
                }
                let share = rem_overflow * (weights[i] / active_weight);
                if share >= max_shrink[i] {
                    let reduction = max_shrink[i];
                    main_sizes[i] = (main_sizes[i] - reduction).max(0.0);
                    non_grow_sum = (non_grow_sum - reduction).max(0.0);
                    frozen[i] = true;
                    rem_overflow = (rem_overflow - reduction).max(0.0);
                    active_weight = (active_weight - weights[i]).max(0.0);
                    froze_any = true;
                }
            }
            if !froze_any {
                if active_weight > 0.0 {
                    for i in 0..count {
                        if !frozen[i] {
                            let reduction =
                                (rem_overflow * (weights[i] / active_weight)).min(max_shrink[i]);
                            main_sizes[i] = (main_sizes[i] - reduction).max(0.0);
                            non_grow_sum = (non_grow_sum - reduction).max(0.0);
                        }
                    }
                }
                break;
            }
        }
    }

    // 3. Distribute remaining main-axis space across `Size::Grow` children, honoring `min_width`.
    let remaining = (inner_main - non_grow_sum - total_gaps).max(0.0);
    if has_grow {
        let mut frozen = vec![false; count];
        let mut avail = remaining;
        let mut active_weight = grow_weight_sum;

        loop {
            let mut froze_any = false;
            for (i, cs) in child_styles.iter().enumerate() {
                if frozen[i] {
                    continue;
                }
                let main_spec = match style.axis {
                    Axis::Row => cs.width,
                    Axis::Col => cs.height,
                };
                let Size::Grow(w) = main_spec else {
                    frozen[i] = true;
                    continue;
                };
                let min_main = match style.axis {
                    Axis::Row => positive_finite(cs.min_width),
                    Axis::Col => 0.0,
                };
                let weight = positive_finite(w);
                let share = if active_weight > 0.0 {
                    avail * (weight / active_weight)
                } else {
                    0.0
                };
                if min_main > 0.0 && share < min_main {
                    let clamped = min_main.min(avail);
                    main_sizes[i] = clamped;
                    frozen[i] = true;
                    avail = (avail - clamped).max(0.0);
                    active_weight = (active_weight - weight).max(0.0);
                    froze_any = true;
                }
            }
            if !froze_any {
                for (i, cs) in child_styles.iter().enumerate() {
                    if frozen[i] {
                        continue;
                    }
                    let main_spec = match style.axis {
                        Axis::Row => cs.width,
                        Axis::Col => cs.height,
                    };
                    if let Size::Grow(w) = main_spec {
                        let weight = positive_finite(w);
                        main_sizes[i] = if active_weight > 0.0 {
                            avail * (weight / active_weight)
                        } else {
                            0.0
                        };
                    }
                }
                break;
            }
        }
    }

    // 4. Place each child sequentially along the main axis.
    let mut out = Vec::with_capacity(count);
    let mut cursor = if !has_grow {
        match style.justify {
            Justify::Start => 0.0,
            Justify::Center => remaining * 0.5,
            Justify::End => remaining,
        }
    } else {
        0.0
    };

    for (i, cs) in child_styles.iter().enumerate() {
        let cross_spec = match style.axis {
            Axis::Row => cs.height,
            Axis::Col => cs.width,
        };
        let measured_cross = match style.axis {
            Axis::Row => positive_finite(child_measured[i].1),
            Axis::Col => positive_finite(child_measured[i].0),
        };
        let child_main = main_sizes[i];

        let child_cross = match cross_spec {
            Size::Px(px) => positive_finite(px),
            Size::Grow(_) => inner_cross,
            Size::Auto => match style.align {
                Align::Stretch => inner_cross,
                _ => measured_cross.min(inner_cross),
            },
        };

        let cross_offset = match style.align {
            Align::Start | Align::Stretch => 0.0,
            Align::Center => ((inner_cross - child_cross) * 0.5).max(0.0),
            Align::End => (inner_cross - child_cross).max(0.0),
        };

        let rect = match style.axis {
            Axis::Row => Rect::new(
                inner.x + cursor,
                inner.y + cross_offset - style.scroll_y,
                child_main,
                child_cross,
            ),
            Axis::Col => Rect::new(
                inner.x + cross_offset,
                inner.y + cursor - style.scroll_y,
                child_cross,
                child_main,
            ),
        };
        out.push(rect);
        cursor += child_main + gap;
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrange_children_shrinks_only_shrinkable_items_on_overflow() {
        let style = LayoutStyle {
            axis: Axis::Row,
            gap: 10.0,
            ..Default::default()
        };
        let child_styles = [
            LayoutStyle {
                width: Size::Auto,
                height: Size::Auto,
                ..Default::default()
            },
            LayoutStyle {
                width: Size::Auto,
                height: Size::Auto,
                shrink: 1.0,
                ..Default::default()
            },
            LayoutStyle {
                width: Size::Auto,
                height: Size::Auto,
                ..Default::default()
            },
        ];
        // Total intrinsic = 100 + 500 + 80 + 20 (gaps) = 700 > 400 -> shrink middle by 300 -> 200.
        let measured = [(100.0, 20.0), (500.0, 20.0), (80.0, 20.0)];
        let rects = arrange_children(
            Rect::new(0.0, 0.0, 400.0, 24.0),
            style,
            &child_styles,
            &measured,
        );
        assert!((rects[0].w - 100.0).abs() < 1e-3);
        assert!((rects[1].w - 200.0).abs() < 1e-3);
        assert!((rects[2].w - 80.0).abs() < 1e-3);
        assert!((rects[2].right() - 400.0).abs() < 1e-3);
    }

    #[test]
    fn arrange_children_shrinks_siblings_to_preserve_grow_min_width() {
        let style = LayoutStyle {
            axis: Axis::Row,
            ..Default::default()
        };
        let child_styles = [
            LayoutStyle {
                width: Size::Auto,
                height: Size::Auto,
                shrink: 1.0,
                min_width: 50.0,
                ..Default::default()
            },
            LayoutStyle {
                width: Size::Grow(1.0),
                height: Size::Auto,
                min_width: 160.0,
                ..Default::default()
            },
            LayoutStyle {
                width: Size::Grow(1.0),
                height: Size::Auto,
                min_width: 140.0,
                ..Default::default()
            },
        ];
        let measured = [(300.0, 20.0), (0.0, 20.0), (0.0, 20.0)];

        // Narrow (500 px): Auto (300) + Grow mins (160 + 140) = 600 -> Auto shrinks to 200.
        let narrow = arrange_children(
            Rect::new(0.0, 0.0, 500.0, 24.0),
            style,
            &child_styles,
            &measured,
        );
        assert!((narrow[0].w - 200.0).abs() < 1e-3);
        assert!((narrow[1].w - 160.0).abs() < 1e-3);
        assert!((narrow[2].w - 140.0).abs() < 1e-3);
        assert!((narrow[2].right() - 500.0).abs() < 1e-3);

        // Wide (800 px): Auto stays 300; Grow items split 500 equally (250 each).
        let wide = arrange_children(
            Rect::new(0.0, 0.0, 800.0, 24.0),
            style,
            &child_styles,
            &measured,
        );
        assert!((wide[0].w - 300.0).abs() < 1e-3);
        assert!((wide[1].w - 250.0).abs() < 1e-3);
        assert!((wide[2].w - 250.0).abs() < 1e-3);
    }

    #[test]
    fn arrange_children_ignores_nan_and_negative_flex_weights() {
        let style = LayoutStyle {
            axis: Axis::Row,
            ..Default::default()
        };
        let child_styles = [
            LayoutStyle {
                width: Size::Auto,
                height: Size::Auto,
                shrink: f32::NAN,
                min_width: f32::NAN,
                ..Default::default()
            },
            LayoutStyle {
                width: Size::Auto,
                height: Size::Auto,
                shrink: 1.0,
                ..Default::default()
            },
            LayoutStyle {
                width: Size::Grow(f32::NAN),
                height: Size::Auto,
                min_width: 40.0,
                ..Default::default()
            },
        ];
        let measured = [(100.0, 20.0), (200.0, 20.0), (0.0, 20.0)];
        let rects = arrange_children(
            Rect::new(0.0, 0.0, 240.0, 24.0),
            style,
            &child_styles,
            &measured,
        );
        for r in &rects {
            assert!(r.x.is_finite() && r.y.is_finite() && r.w.is_finite() && r.h.is_finite());
        }
        assert!((rects[0].w - 100.0).abs() < 1e-3);
        assert!((rects[1].w - 100.0).abs() < 1e-3);
        assert!((rects[2].w - 40.0).abs() < 1e-3);
    }
}

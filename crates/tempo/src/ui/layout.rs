use crate::quad::ClipRect;

/// Axis-aligned rectangle in logical pixels (top-left origin).
#[derive(Clone, Copy, Debug, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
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

/// Padding or margin insets in logical pixels.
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

/// Main-axis distribution of children when there are no `Grow` items.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Justify {
    #[default]
    Start,
    Center,
    End,
}

/// Sizing rule along a single axis.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Size {
    /// Size to fit children (intrinsic size).
    #[default]
    Auto,
    /// Fixed logical pixel size.
    Px(f32),
    /// Take a proportional share of remaining parent space (or fill cross-axis).
    Grow(f32),
}

impl Size {
    pub const FILL: Self = Self::Grow(1.0);
}

/// Layout properties declared by every `Element`.
#[derive(Clone, Copy, Debug, Default)]
pub struct LayoutStyle {
    pub axis: Axis,
    pub align: Align,
    pub justify: Justify,
    pub width: Size,
    pub height: Size,
    pub min_width: f32,
    pub padding: Edges,
    pub gap: f32,
    pub scroll_y: f32,
}

/// Distribute `container_bounds` across children using each child's style and measured intrinsic size.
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
    let total_gaps = style.gap * (count.saturating_sub(1) as f32);

    let inner_main = match style.axis {
        Axis::Row => inner.w,
        Axis::Col => inner.h,
    };
    let inner_cross = match style.axis {
        Axis::Row => inner.h,
        Axis::Col => inner.w,
    };

    // 1. Sum fixed/auto sizes and grow weights along the main axis.
    let mut fixed_sum = 0.0f32;
    let mut grow_sum = 0.0f32;
    for (i, cs) in child_styles.iter().enumerate() {
        let main_size = match style.axis {
            Axis::Row => cs.width,
            Axis::Col => cs.height,
        };
        let measured_main = match style.axis {
            Axis::Row => child_measured[i].0,
            Axis::Col => child_measured[i].1,
        };
        match main_size {
            Size::Px(px) => fixed_sum += px,
            Size::Auto => fixed_sum += measured_main,
            Size::Grow(w) => grow_sum += w.max(0.0),
        }
    }

    let remaining = (inner_main - fixed_sum - total_gaps).max(0.0);

    // Resolve `Size::Grow` shares, freezing any child whose share falls below its `min_width`.
    let grow_sizes = if grow_sum > 0.0
        && style.axis == Axis::Row
        && child_styles.iter().any(|cs| cs.min_width > 0.0)
    {
        let mut sizes = vec![0.0f32; count];
        let mut frozen = vec![false; count];
        let mut avail = remaining;
        let mut active_weight = grow_sum;
        loop {
            let mut froze_any = false;
            for (i, cs) in child_styles.iter().enumerate() {
                if frozen[i] {
                    continue;
                }
                if let Size::Grow(w) = cs.width {
                    let weight = w.max(0.0);
                    let share = if active_weight > 0.0 {
                        avail * (weight / active_weight)
                    } else {
                        0.0
                    };
                    if cs.min_width > 0.0 && share < cs.min_width {
                        let clamped = cs.min_width.min(avail);
                        sizes[i] = clamped;
                        frozen[i] = true;
                        avail = (avail - clamped).max(0.0);
                        active_weight -= weight;
                        froze_any = true;
                    }
                }
            }
            if !froze_any {
                for (i, cs) in child_styles.iter().enumerate() {
                    if frozen[i] {
                        continue;
                    }
                    if let Size::Grow(w) = cs.width {
                        sizes[i] = if active_weight > 0.0 {
                            avail * (w.max(0.0) / active_weight)
                        } else {
                            0.0
                        };
                    }
                }
                break;
            }
        }
        Some(sizes)
    } else {
        None
    };

    // 2. Place each child sequentially along the main axis.
    let mut out = Vec::with_capacity(count);
    let mut cursor = if grow_sum == 0.0 {
        match style.justify {
            Justify::Start => 0.0,
            Justify::Center => remaining * 0.5,
            Justify::End => remaining,
        }
    } else {
        0.0
    };

    for (i, cs) in child_styles.iter().enumerate() {
        let (main_spec, cross_spec) = match style.axis {
            Axis::Row => (cs.width, cs.height),
            Axis::Col => (cs.height, cs.width),
        };
        let (measured_main, measured_cross) = match style.axis {
            Axis::Row => child_measured[i],
            Axis::Col => (child_measured[i].1, child_measured[i].0),
        };

        let child_main = match main_spec {
            Size::Px(px) => px,
            Size::Auto => measured_main,
            Size::Grow(w) => {
                if let Some(sizes) = &grow_sizes {
                    sizes[i]
                } else if grow_sum > 0.0 {
                    remaining * (w.max(0.0) / grow_sum)
                } else {
                    0.0
                }
            }
        };

        let child_cross = match cross_spec {
            Size::Px(px) => px,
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
        cursor += child_main + style.gap;
    }

    out
}

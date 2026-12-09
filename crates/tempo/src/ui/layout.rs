//! Lightweight flexbox-style 2D layout engine in logical points (top-left origin).

use crate::geom::{Edges, Rect, Vec2};

/// Primary layout axis of a container.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Axis {
    #[default]
    Row,
    Col,
}

impl Axis {
    /// Split a 2D logical-point vector into `(main, cross)` components along `self`.
    pub fn main_cross(self, v: Vec2) -> (f32, f32) {
        match self {
            Self::Row => (v.x, v.y),
            Self::Col => (v.y, v.x),
        }
    }

    /// Reconstruct a positioned [`Rect`] from container `origin`, `(main_pos, cross_pos)`,
    /// `(main_size, cross_size)`, and vertical `scroll_y`.
    fn rect(
        self,
        origin: Vec2,
        main_pos: f32,
        cross_pos: f32,
        main_size: f32,
        cross_size: f32,
        scroll_y: f32,
    ) -> Rect {
        match self {
            Self::Row => Rect::new(
                origin.x + main_pos,
                origin.y + cross_pos - scroll_y,
                main_size,
                cross_size,
            ),
            Self::Col => Rect::new(
                origin.x + cross_pos,
                origin.y + main_pos - scroll_y,
                cross_size,
                main_size,
            ),
        }
    }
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
    /// Horizontal flex-shrink weight when row children overflow (`0.0` = rigid).
    pub shrink_x: f32,
    /// Vertical flex-shrink weight when column children overflow (`0.0` = rigid).
    pub shrink_y: f32,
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

    pub fn main_shrink(&self, axis: Axis) -> f32 {
        match axis {
            Axis::Row => self.shrink_x,
            Axis::Col => self.shrink_y,
        }
    }
}

/// Sanitized per-child main-axis flex state reused as scratch across containers.
#[derive(Clone, Copy, Debug)]
pub(crate) enum FlexSlot {
    Rigid(f32),
    Shrinkable {
        size: f32,
        floor: f32,
        weight: f32,
        frozen: bool,
    },
    Grow {
        weight: f32,
        floor: f32,
        resolved: Option<f32>,
    },
}

impl FlexSlot {
    fn from_child(axis: Axis, cs: LayoutStyle, measured: Vec2) -> Self {
        let floor = if axis == Axis::Row {
            cs.min_width.max(0.0)
        } else {
            0.0
        };
        match cs.main_size(axis) {
            Size::Grow(w) if w.is_finite() && w > 0.0 => Self::Grow {
                weight: w,
                floor,
                resolved: None,
            },
            Size::Grow(_) => Self::Rigid(0.0),
            Size::Auto | Size::Px(_) => {
                let raw = match cs.main_size(axis) {
                    Size::Auto => axis.main_cross(measured).0.max(0.0),
                    Size::Px(px) => px.max(0.0),
                    Size::Grow(_) => 0.0,
                }
                .max(floor);
                let shrink = cs.main_shrink(axis);
                let sw = if shrink.is_finite() {
                    shrink.max(0.0)
                } else {
                    0.0
                };
                if sw > 0.0 && raw > floor + 1e-4 {
                    Self::Shrinkable {
                        size: raw,
                        floor,
                        weight: sw,
                        frozen: false,
                    }
                } else {
                    Self::Rigid(raw)
                }
            }
        }
    }

    fn resolved_size(self) -> f32 {
        match self {
            Self::Rigid(s) => s,
            Self::Shrinkable { size, .. } => size,
            Self::Grow { resolved, .. } => resolved.unwrap_or(0.0),
        }
    }
}

/// Compute logical-point child [`Rect`]s inside `container` according to `style`, reusing `slots`
/// and `out` to avoid per-container heap allocations.
pub(crate) fn arrange_children(
    container: Rect,
    style: LayoutStyle,
    child_styles: &[LayoutStyle],
    measured: &[Vec2],
    slots: &mut Vec<FlexSlot>,
    out: &mut Vec<Rect>,
) {
    out.clear();
    slots.clear();
    let count = child_styles.len();
    if count == 0 {
        return;
    }

    let inner = container.inset(style.padding);
    let (avail_main, avail_cross) = style.axis.main_cross(inner.size());
    let total_gap = style.gap * (count.saturating_sub(1) as f32);

    // 1. Classify children once with sanitized weights and floors.
    let mut fixed_main = 0.0f32;
    let mut total_grow = 0.0f32;
    let mut grow_min_floor = 0.0f32;
    for (&cs, &m) in child_styles.iter().zip(measured.iter()) {
        let slot = FlexSlot::from_child(style.axis, cs, m);
        match slot {
            FlexSlot::Rigid(s) | FlexSlot::Shrinkable { size: s, .. } => fixed_main += s,
            FlexSlot::Grow { weight, floor, .. } => {
                total_grow += weight;
                grow_min_floor += floor;
            }
        }
        slots.push(slot);
    }

    // 2. Iteratively shrink `Shrinkable` items on overflow while honoring `min_width` floors,
    //    reserving `grow_min_floor` so growable siblings are not crushed before shrinkables yield.
    let overflow = (fixed_main + total_gap + grow_min_floor - avail_main).max(0.0);
    let total_shrunk = resolve_shrink(slots, overflow);

    // 3. Iteratively resolve `Grow` items against remaining space while honoring `min_width`.
    let remaining = (avail_main - (fixed_main - total_shrunk) - total_gap).max(0.0);
    if total_grow > 0.0 {
        resolve_grow(slots, remaining, total_grow);
    }

    // 4. Position each resolved child along main and cross axes.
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

    let mut cursor_main = start_offset;
    for ((&slot, &cs), &m) in slots.iter().zip(child_styles.iter()).zip(measured.iter()) {
        let child_main = slot.resolved_size();
        let child_cross = match cs.cross_size(style.axis) {
            Size::Px(px) => px.max(0.0),
            Size::Grow(_) => avail_cross,
            Size::Auto => match style.align {
                Align::Stretch => avail_cross,
                _ => style.axis.main_cross(m).1,
            },
        };
        let cross_offset = match style.align {
            Align::Stretch | Align::Start => 0.0,
            Align::Center => (avail_cross - child_cross) * 0.5,
            Align::End => avail_cross - child_cross,
        };

        out.push(style.axis.rect(
            inner.origin(),
            cursor_main,
            cross_offset,
            child_main,
            child_cross,
            style.scroll_y,
        ));
        cursor_main += child_main + style.gap;
    }
}

fn resolve_shrink(slots: &mut [FlexSlot], overflow: f32) -> f32 {
    if overflow <= 0.0 {
        return 0.0;
    }
    let mut deficit = overflow;
    let mut total_shrunk = 0.0f32;
    loop {
        if deficit <= 1e-4 {
            break;
        }
        let active_weight: f32 = slots
            .iter()
            .filter_map(|slot| match *slot {
                FlexSlot::Shrinkable {
                    size,
                    floor,
                    weight,
                    frozen: false,
                } if size > floor + 1e-4 => Some(size * weight),
                _ => None,
            })
            .sum();
        if active_weight <= 0.0 {
            break;
        }

        let mut froze_any = false;
        for slot in slots.iter_mut() {
            if let FlexSlot::Shrinkable {
                size,
                floor,
                weight,
                frozen,
            } = slot
            {
                if !*frozen && *size > *floor + 1e-4 {
                    let cut = deficit * (*size * *weight / active_weight);
                    if *size - cut <= *floor + 1e-4 {
                        let applied = (*size - *floor).max(0.0);
                        *size = *floor;
                        *frozen = true;
                        deficit = (deficit - applied).max(0.0);
                        total_shrunk += applied;
                        froze_any = true;
                    }
                }
            }
        }
        if !froze_any {
            for slot in slots.iter_mut() {
                if let FlexSlot::Shrinkable {
                    size,
                    floor,
                    weight,
                    frozen: false,
                } = slot
                {
                    if *size > *floor + 1e-4 {
                        let cut = deficit * (*size * *weight / active_weight);
                        let next = (*size - cut).max(*floor);
                        total_shrunk += *size - next;
                        *size = next;
                    }
                }
            }
            break;
        }
    }
    total_shrunk
}

fn resolve_grow(slots: &mut [FlexSlot], remaining: f32, total_grow: f32) {
    let mut free_main = remaining;
    let mut free_grow = total_grow;
    loop {
        let mut froze_any = false;
        for slot in slots.iter_mut() {
            if let FlexSlot::Grow {
                weight,
                floor,
                resolved,
            } = slot
            {
                if resolved.is_some() {
                    continue;
                }
                let share = if free_grow > 0.0 {
                    free_main * (*weight / free_grow)
                } else {
                    0.0
                };
                if *floor > 0.0 && share < *floor {
                    *resolved = Some(*floor);
                    free_main = (free_main - *floor).max(0.0);
                    free_grow -= *weight;
                    froze_any = true;
                }
            }
        }
        if !froze_any {
            break;
        }
    }
    for slot in slots.iter_mut() {
        if let FlexSlot::Grow {
            weight,
            resolved,
            ..
        } = slot
        {
            if resolved.is_none() {
                *resolved = Some(if free_grow > 0.0 {
                    free_main * (*weight / free_grow)
                } else {
                    0.0
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_arrange(
        container: Rect,
        style: LayoutStyle,
        children: &[LayoutStyle],
        measured: &[Vec2],
    ) -> Vec<Rect> {
        let mut slots = Vec::new();
        let mut rects = Vec::new();
        arrange_children(container, style, children, measured, &mut slots, &mut rects);
        rects
    }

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
        let rects = run_arrange(
            Rect::new(0.0, 0.0, 300.0, 40.0),
            style,
            &children,
            &[Vec2::ZERO; 3],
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
                shrink_x: 0.0,
                ..Default::default()
            },
            LayoutStyle {
                width: Size::Px(150.0),
                shrink_x: 1.0,
                ..Default::default()
            },
        ];
        let rects = run_arrange(
            Rect::new(0.0, 0.0, 200.0, 30.0),
            style,
            &children,
            &[Vec2::new(100.0, 30.0), Vec2::new(150.0, 30.0)],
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
                shrink_x: 1.0,
                ..Default::default()
            },
            LayoutStyle {
                width: Size::FILL,
                min_width: 60.0,
                ..Default::default()
            },
        ];
        let rects = run_arrange(
            Rect::new(0.0, 0.0, 150.0, 30.0),
            style,
            &children,
            &[Vec2::new(120.0, 30.0), Vec2::new(0.0, 30.0)],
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
        let rects = run_arrange(
            Rect::new(0.0, 0.0, 100.0, 30.0),
            style,
            &children,
            &[Vec2::new(0.0, 30.0); 3],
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
                shrink_x: 1.0,
                ..Default::default()
            },
            LayoutStyle {
                width: Size::Auto,
                min_width: 0.0,
                shrink_x: 1.0,
                ..Default::default()
            },
        ];
        let rects = run_arrange(
            Rect::new(0.0, 0.0, 100.0, 30.0),
            style,
            &children,
            &[Vec2::new(100.0, 30.0), Vec2::new(40.0, 30.0)],
        );
        assert!((rects[0].w - 80.0).abs() < 1e-3);
        assert!((rects[1].w - 20.0).abs() < 1e-3);
        assert!((rects[1].right() - 100.0).abs() < 1e-3);
    }

    #[test]
    fn arrange_children_honors_min_width_exceeding_basis_for_px_and_auto() {
        let style = LayoutStyle {
            axis: Axis::Row,
            ..Default::default()
        };
        for width in [Size::Px(24.0), Size::Auto] {
            let children = [
                LayoutStyle {
                    width,
                    min_width: 80.0,
                    shrink_x: 1.0,
                    ..Default::default()
                },
                LayoutStyle {
                    width: Size::FILL,
                    ..Default::default()
                },
            ];
            let rects = run_arrange(
                Rect::new(0.0, 0.0, 100.0, 30.0),
                style,
                &children,
                &[Vec2::new(24.0, 30.0), Vec2::new(0.0, 30.0)],
            );
            assert!((rects[0].w - 80.0).abs() < 1e-3);
            assert!((rects[1].w - 20.0).abs() < 1e-3);
        }
    }
}

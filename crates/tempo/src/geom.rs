//! Core 2D geometry value types in top-left Y-down logical points (`f32`).
//!
//! # Responsibilities & Boundaries
//! Shared across windowing, GPU rendering, layout, and hit-testing with zero subsystem
//! dependencies. Containment and clipping use half-open [`Range<f32>`] intervals (`[min, max)`).

use std::ops::{Add, Div, Mul, Range, Sub};

/// 2D point, vector, or size in logical points (`f32`, top-left origin, Y-down).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

#[allow(dead_code)]
impl Vec2 {
    pub const ZERO: Self = Self { x: 0.0, y: 0.0 };

    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    pub fn len_sq(self) -> f32 {
        self.x * self.x + self.y * self.y
    }

    pub fn to_array(self) -> [f32; 2] {
        [self.x, self.y]
    }
}

impl From<(f32, f32)> for Vec2 {
    fn from((x, y): (f32, f32)) -> Self {
        Self { x, y }
    }
}

impl Add for Vec2 {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        Self::new(self.x + rhs.x, self.y + rhs.y)
    }
}

impl Sub for Vec2 {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self {
        Self::new(self.x - rhs.x, self.y - rhs.y)
    }
}

impl Mul<f32> for Vec2 {
    type Output = Self;
    fn mul(self, rhs: f32) -> Self {
        Self::new(self.x * rhs, self.y * rhs)
    }
}

impl Div<f32> for Vec2 {
    type Output = Self;
    fn div(self, rhs: f32) -> Self {
        Self::new(self.x / rhs, self.y / rhs)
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

/// Axis-aligned rectangle in logical points (top-left origin, half-open `[x, right) x [y, bottom)`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[allow(dead_code)]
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

    pub fn origin(self) -> Vec2 {
        Vec2::new(self.x, self.y)
    }

    pub fn size(self) -> Vec2 {
        Vec2::new(self.w, self.h)
    }

    pub fn right(self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(self) -> f32 {
        self.y + self.h
    }

    pub fn x_range(self) -> Range<f32> {
        self.x..self.right()
    }

    pub fn y_range(self) -> Range<f32> {
        self.y..self.bottom()
    }

    /// Half-open point containment: `p.x in [x, right)` and `p.y in [y, bottom)`.
    pub fn contains(self, p: Vec2) -> bool {
        self.x_range().contains(&p.x) && self.y_range().contains(&p.y)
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

/// Axis-aligned clip rectangle in logical points (`[min_x, max_x) x [min_y, max_y)`, top-left origin).
#[derive(Clone, Copy, Debug)]
pub struct ClipRect {
    pub min_x: f32,
    pub min_y: f32,
    pub max_x: f32,
    pub max_y: f32,
}

impl ClipRect {
    /// Unbounded clip rect covering all finite logical coordinates.
    pub const UNCLIPPED: Self = Self {
        min_x: -1.0e9,
        min_y: -1.0e9,
        max_x: 1.0e9,
        max_y: 1.0e9,
    };

    /// Build a clip rect from top-left `(x, y)` and non-negative size `(w, h)` in logical points.
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self {
            min_x: x,
            min_y: y,
            max_x: x + w.max(0.0),
            max_y: y + h.max(0.0),
        }
    }

    pub fn x_range(self) -> Range<f32> {
        self.min_x..self.max_x
    }

    pub fn y_range(self) -> Range<f32> {
        self.min_y..self.max_y
    }

    /// Half-open point containment: `p.x in [min_x, max_x)` and `p.y in [min_y, max_y)`.
    pub fn contains(self, p: Vec2) -> bool {
        self.x_range().contains(&p.x) && self.y_range().contains(&p.y)
    }

    /// Intersect two clip rects (producing an empty range when disjoint).
    pub fn intersect(self, other: Self) -> Self {
        Self {
            min_x: self.min_x.max(other.min_x),
            min_y: self.min_y.max(other.min_y),
            max_x: self.max_x.min(other.max_x),
            max_y: self.max_y.min(other.max_y),
        }
    }

    pub fn to_array(self) -> [f32; 4] {
        [self.min_x, self.min_y, self.max_x, self.max_y]
    }
}

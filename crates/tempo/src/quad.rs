//! Instanced SDF quad renderer (`shaders/quad.wgsl`) plus shared linear-RGBA [`Color`]
//! (with OKLab perceptual mixing) and logical-point [`ClipRect`] primitives.

use std::ops::Range;

use bytemuck::{Pod, Zeroable};

use crate::gpu::{InstanceBuffer, create_ui_pipeline};

const QUAD_SHADER_SRC: &str = include_str!("shaders/quad.wgsl");

/// RGBA color stored in linear light space (nominal `[0.0, 1.0]`, ready for `*Srgb` render targets).
#[derive(Clone, Copy, Debug)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const TRANSPARENT: Self = Self {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.0,
    };

    pub const WHITE: Self = Self {
        r: 1.0,
        g: 1.0,
        b: 1.0,
        a: 1.0,
    };

    pub const BLACK: Self = Self {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 1.0,
    };

    /// Convert an 8-bit sRGB color (`0..=255`) and linear alpha (`0.0..=1.0`) into linear RGBA.
    pub fn srgb(r: u8, g: u8, b: u8, a: f32) -> Self {
        Self {
            r: srgb_to_linear(r as f32 / 255.0),
            g: srgb_to_linear(g as f32 / 255.0),
            b: srgb_to_linear(b as f32 / 255.0),
            a,
        }
    }

    pub fn with_alpha(self, a: f32) -> Self {
        Self { a, ..self }
    }

    /// Perceptually uniform mix between `self` (`t = 0.0`) and `other` (`t = 1.0`) in OKLab,
    /// with linear alpha interpolation (`t` clamped to `[0.0, 1.0]`).
    pub fn mix_oklab(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        let (l0, a0, b0) = linear_srgb_to_oklab(self.r, self.g, self.b);
        let (l1, a1, b1) = linear_srgb_to_oklab(other.r, other.g, other.b);
        let l = l0 + (l1 - l0) * t;
        let a = a0 + (a1 - a0) * t;
        let b = b0 + (b1 - b0) * t;
        let (r, g, b_rgb) = oklab_to_linear_srgb(l, a, b);
        Self {
            r,
            g,
            b: b_rgb,
            a: self.a + (other.a - self.a) * t,
        }
    }

    pub fn to_array(self) -> [f32; 4] {
        [self.r, self.g, self.b, self.a]
    }
}

// IEC 61966-2-1 sRGB EOTF (sRGB -> linear light).
fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

// Ottosson OKLab forward transform; clamp LMS cone responses >= 0 before cube root.
fn linear_srgb_to_oklab(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).max(0.0).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).max(0.0).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_84 * g + 0.629_978_7 * b).max(0.0).cbrt();
    (
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    )
}

// Inverse OKLab transform, clamping out-of-gamut excursions back into linear sRGB `[0.0, 1.0]`.
fn oklab_to_linear_srgb(l_in: f32, a: f32, b: f32) -> (f32, f32, f32) {
    let l_ = l_in + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = l_in - 0.105_561_346 * a - 0.063_854_17 * b;
    let s_ = l_in - 0.089_484_18 * a - 1.291_485_5 * b;
    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;
    (
        (4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s).clamp(0.0, 1.0),
        (-1.268_438 * l + 2.609_757_4 * m - 0.341_319_38 * s).clamp(0.0, 1.0),
        (-0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s).clamp(0.0, 1.0),
    )
}

/// Axis-aligned clip rectangle in logical points (top-left origin, Y-down):
/// `(min_x, min_y, max_x, max_y)`.
#[derive(Clone, Copy, Debug)]
pub struct ClipRect {
    pub min_x: f32,
    pub min_y: f32,
    pub max_x: f32,
    pub max_y: f32,
}

impl ClipRect {
    /// Sentinel bounds (`±1e9` logical points) representing an unclipped region.
    pub const UNCLIPPED: Self = Self {
        min_x: -1.0e9,
        min_y: -1.0e9,
        max_x: 1.0e9,
        max_y: 1.0e9,
    };

    /// Construct a clip rectangle from top-left `(x, y)` and size `(w, h)` in logical points.
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self {
            min_x: x,
            min_y: y,
            max_x: x + w,
            max_y: y + h,
        }
    }

    pub fn intersect(self, other: Self) -> Self {
        Self {
            min_x: self.min_x.max(other.min_x),
            min_y: self.min_y.max(other.min_y),
            max_x: self.max_x.min(other.max_x),
            max_y: self.max_y.min(other.max_y),
        }
    }

    pub fn is_empty(self) -> bool {
        self.max_x <= self.min_x || self.max_y <= self.min_y
    }

    pub fn to_array(self) -> [f32; 4] {
        [self.min_x, self.min_y, self.max_x, self.max_y]
    }
}

/// Orientation for directional triangle SDF primitives (`style.z = 1.0`, encoded in `style.w`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Right = 0,
    Down = 1,
    Left = 2,
    Up = 3,
}

/// GPU quad instance matching `QuadInstance` in `shaders/quad.wgsl` (80 bytes, 16-byte aligned).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct QuadInstance {
    /// `[x, y, width, height]` in logical points, top-left origin.
    pub bounds: [f32; 4],
    /// Linear RGBA fill color.
    pub fill_color: [f32; 4],
    /// Linear RGBA inner border color.
    pub border_color: [f32; 4],
    /// `[min_x, min_y, max_x, max_y]` clip rectangle in logical points.
    pub clip_rect: [f32; 4],
    /// `[corner_radius, border_width, shape_kind, shape_param]` (`corner_radius` and
    /// `border_width` in logical points; `shape_kind = 0.0` rect, `1.0` triangle with
    /// [`Direction`] discriminant in `shape_param`).
    pub style: [f32; 4],
}

/// Instanced SDF quad render pipeline bound to `@group(0)` ([`crate::gpu::FrameUniforms`] +
/// [`QuadInstance`] storage buffer).
pub struct QuadPipeline {
    pipeline: wgpu::RenderPipeline,
    instances: InstanceBuffer<QuadInstance>,
}

impl QuadPipeline {
    const INITIAL_CAPACITY: usize = 2048;

    pub fn new(
        device: &wgpu::Device,
        target_format: wgpu::TextureFormat,
        group0_bgl: &wgpu::BindGroupLayout,
        uniform_buf: &wgpu::Buffer,
    ) -> Self {
        let instances = InstanceBuffer::new(
            device,
            "quad_instances",
            Self::INITIAL_CAPACITY,
            group0_bgl,
            uniform_buf,
        );
        let pipeline = create_ui_pipeline(
            device,
            "quad_pipeline",
            QUAD_SHADER_SRC,
            &[Some(group0_bgl)],
            target_format,
        );
        Self {
            pipeline,
            instances,
        }
    }

    pub fn upload_batch(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        group0_bgl: &wgpu::BindGroupLayout,
        uniform_buf: &wgpu::Buffer,
        quads: &[QuadInstance],
    ) {
        self.instances
            .upload(device, queue, group0_bgl, uniform_buf, quads);
    }

    pub fn draw_range<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>, range: Range<u32>) {
        if range.is_empty() {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, self.instances.bind_group(), &[]);
        pass.draw(0..6, range);
    }
}

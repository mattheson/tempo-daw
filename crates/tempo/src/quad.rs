use std::borrow::Cow;
use std::ops::Range;

use bytemuck::{Pod, Zeroable};

const QUAD_SHADER_SRC: &str = include_str!("shaders/quad.wgsl");

/// RGBA color stored in linear light space (ready for `*Srgb` render targets).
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

    /// Convert standard 8-bit sRGB color + linear alpha into linear RGBA.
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

    /// Perceptually uniform mix between `self` (`t = 0.0`) and `other` (`t = 1.0`) in OKLab.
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

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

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

/// Axis-aligned clip rectangle in logical pixels: `(min_x, min_y, max_x, max_y)`.
#[derive(Clone, Copy, Debug)]
pub struct ClipRect {
    pub min_x: f32,
    pub min_y: f32,
    pub max_x: f32,
    pub max_y: f32,
}

impl ClipRect {
    pub const UNCLIPPED: Self = Self {
        min_x: -1.0e9,
        min_y: -1.0e9,
        max_x: 1.0e9,
        max_y: 1.0e9,
    };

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

/// Orientation for directional triangle SDF primitives (`shape_kind = 1`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Direction {
    Right = 0,
    Down = 1,
    Left = 2,
    Up = 3,
}

/// Right-angle corner for right-triangle wedge SDF primitives (`shape_kind = 2`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Corner {
    TopLeft = 0,
    TopRight = 1,
    BottomLeft = 2,
    BottomRight = 3,
}

/// GPU quad instance matching `QuadInstance` in `shaders/quad.wgsl` (80 bytes, 16-byte aligned).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct QuadInstance {
    pub bounds: [f32; 4],
    pub fill_color: [f32; 4],
    pub border_color: [f32; 4],
    pub clip_rect: [f32; 4],
    pub style: [f32; 4],
}

/// CPU-side batch of quads accumulated per frame and uploaded in one `write_buffer`.
#[derive(Default)]
pub struct QuadBatch {
    quads: Vec<QuadInstance>,
}

impl QuadBatch {
    pub fn clear(&mut self) {
        self.quads.clear();
    }

    pub fn len(&self) -> usize {
        self.quads.len()
    }

    pub fn push(&mut self, quad: QuadInstance) -> u32 {
        let idx = self.quads.len() as u32;
        self.quads.push(quad);
        idx
    }

    pub fn as_slice(&self) -> &[QuadInstance] {
        &self.quads
    }
}

pub struct QuadPipeline {
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    instance_buf: wgpu::Buffer,
    instance_capacity: usize,
    bind_group: wgpu::BindGroup,
}

impl QuadPipeline {
    const INITIAL_CAPACITY: usize = 2048;

    pub fn new(
        device: &wgpu::Device,
        target_format: wgpu::TextureFormat,
        uniform_buf: &wgpu::Buffer,
    ) -> Self {
        let instance_capacity = Self::INITIAL_CAPACITY;
        let instance_buf = Self::create_instance_buffer(device, instance_capacity);

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("quad_bind_group_layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let bind_group =
            Self::create_bind_group(device, &bind_group_layout, uniform_buf, &instance_buf);

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("quad_sdf_shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(QUAD_SHADER_SRC)),
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("quad_pipeline_layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("quad_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        Self {
            pipeline,
            bind_group_layout,
            instance_buf,
            instance_capacity,
            bind_group,
        }
    }

    fn create_instance_buffer(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("quad_instances"),
            size: (capacity * std::mem::size_of::<QuadInstance>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    fn create_bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        uniform_buf: &wgpu::Buffer,
        instance_buf: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("quad_bind_group"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: instance_buf.as_entire_binding(),
                },
            ],
        })
    }

    pub fn upload_batch(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        uniform_buf: &wgpu::Buffer,
        batch: &QuadBatch,
    ) {
        let count = batch.len();
        if count == 0 {
            return;
        }

        if count > self.instance_capacity {
            while self.instance_capacity < count {
                self.instance_capacity *= 2;
            }
            self.instance_buf = Self::create_instance_buffer(device, self.instance_capacity);
            self.bind_group = Self::create_bind_group(
                device,
                &self.bind_group_layout,
                uniform_buf,
                &self.instance_buf,
            );
        }

        queue.write_buffer(&self.instance_buf, 0, bytemuck::cast_slice(batch.as_slice()));
    }

    pub fn draw_range<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>, range: Range<u32>) {
        if range.is_empty() {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.draw(0..6, range);
    }
}

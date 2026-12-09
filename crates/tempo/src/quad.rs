//! Instanced 2D SDF quad & directional-triangle [`GpuLayer`].

use std::any::Any;
use std::ops::Range;

use bytemuck::{Pod, Zeroable};

use crate::color::Color;
use crate::scene::{GpuInitCx, GpuLayer};

const QUAD_SHADER_SRC: &str = include_str!("shaders/quad.wgsl");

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

    pub fn to_array(self) -> [f32; 4] {
        [self.min_x, self.min_y, self.max_x, self.max_y]
    }
}

/// Cardinal orientation for directional triangle quads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Direction {
    Right,
    Down,
    Left,
    Up,
}

impl Direction {
    fn as_f32(self) -> f32 {
        match self {
            Self::Right => 0.0,
            Self::Down => 1.0,
            Self::Left => 2.0,
            Self::Up => 3.0,
        }
    }
}

/// GPU-packed quad instance matching `QuadInstance` in `shaders/quad.wgsl` (80 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct QuadInstance {
    /// `[x, y, width, height]` in logical points (top-left origin, Y-down).
    pub bounds: [f32; 4],
    /// Linear RGBA fill color.
    pub fill_color: [f32; 4],
    /// Linear RGBA inner border color.
    pub border_color: [f32; 4],
    /// `[min_x, min_y, max_x, max_y]` clip rect in logical points.
    pub clip_rect: [f32; 4],
    /// `[corner_radius, border_width, shape_kind, shape_param]`.
    pub style: [f32; 4],
}

impl QuadInstance {
    /// Sharp, borderless, unclipped rectangle at `(x, y, w, h)` in logical points.
    pub fn rect(x: f32, y: f32, w: f32, h: f32, fill: Color) -> Self {
        Self {
            bounds: [x, y, w, h],
            fill_color: fill.to_array(),
            border_color: Color::TRANSPARENT.to_array(),
            clip_rect: ClipRect::UNCLIPPED.to_array(),
            style: [0.0, 0.0, 0.0, 0.0],
        }
    }

    /// Anti-aliased directional triangle inscribed in `(x, y, w, h)` in logical points.
    pub fn triangle(x: f32, y: f32, w: f32, h: f32, dir: Direction, fill: Color) -> Self {
        Self {
            bounds: [x, y, w, h],
            fill_color: fill.to_array(),
            border_color: Color::TRANSPARENT.to_array(),
            clip_rect: ClipRect::UNCLIPPED.to_array(),
            style: [0.0, 0.0, 1.0, dir.as_f32()],
        }
    }

    pub fn with_radius(mut self, radius: f32) -> Self {
        self.style[0] = radius;
        self
    }

    pub fn with_border(mut self, width: f32, color: Color) -> Self {
        self.style[1] = width;
        self.border_color = color.to_array();
        self
    }

    pub fn with_clip(mut self, clip: ClipRect) -> Self {
        self.clip_rect = clip.to_array();
        self
    }
}

struct QuadGpu {
    pipeline: wgpu::RenderPipeline,
    bgl: wgpu::BindGroupLayout,
    instance_buf: wgpu::Buffer,
    instance_cap: usize,
    bind_group: wgpu::BindGroup,
}

/// Self-contained vertex-pulled SDF quad [`GpuLayer`].
pub struct QuadLayer {
    instances: Vec<QuadInstance>,
    gpu: Option<QuadGpu>,
}

impl QuadLayer {
    /// Compile `shaders/quad.wgsl` and allocate an initial GPU storage buffer.
    pub fn new(cx: &GpuInitCx<'_>) -> Self {
        let shader = cx
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("quad_shader"),
                source: wgpu::ShaderSource::Wgsl(QUAD_SHADER_SRC.into()),
            });

        let bgl = cx
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("quad_bgl"),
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

        let layout = cx
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("quad_pipeline_layout"),
                bind_group_layouts: &[Some(&bgl)],
                immediate_size: 0,
            });

        let pipeline = cx
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("quad_pipeline"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    // Vertex positions are pulled from the storage buffer using `vertex_index` + `instance_index`.
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_main"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: cx.surface_format,
                        blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });

        let instance_cap = 64;
        let instance_buf = create_instance_buffer(cx.device, instance_cap);
        let bind_group = create_bind_group(cx.device, &bgl, cx.uniform_buf, &instance_buf);

        Self {
            instances: Vec::with_capacity(64),
            gpu: Some(QuadGpu {
                pipeline,
                bgl,
                instance_buf,
                instance_cap,
                bind_group,
            }),
        }
    }

    /// Construct a CPU-only [`QuadLayer`] without GPU resources for headless unit tests.
    #[cfg(test)]
    pub fn new_headless() -> Self {
        Self {
            instances: Vec::new(),
            gpu: None,
        }
    }

    /// Stage one [`QuadInstance`] for the current frame.
    pub fn push(&mut self, quad: QuadInstance) {
        self.instances.push(quad);
    }

    #[cfg(test)]
    pub fn instances(&self) -> &[QuadInstance] {
        &self.instances
    }
}

impl GpuLayer for QuadLayer {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn clear(&mut self) {
        self.instances.clear();
    }

    fn len(&self) -> u32 {
        self.instances.len() as u32
    }

    fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        uniform_buf: &wgpu::Buffer,
    ) {
        let Some(gpu) = &mut self.gpu else {
            return;
        };
        if self.instances.is_empty() {
            return;
        }
        if self.instances.len() > gpu.instance_cap {
            gpu.instance_cap = self.instances.len().next_power_of_two();
            gpu.instance_buf = create_instance_buffer(device, gpu.instance_cap);
            gpu.bind_group = create_bind_group(device, &gpu.bgl, uniform_buf, &gpu.instance_buf);
        }
        queue.write_buffer(&gpu.instance_buf, 0, bytemuck::cast_slice(&self.instances));
    }

    fn draw_range(&self, pass: &mut wgpu::RenderPass<'_>, range: Range<u32>) {
        let Some(gpu) = &self.gpu else {
            return;
        };
        if range.is_empty() {
            return;
        }
        pass.set_pipeline(&gpu.pipeline);
        pass.set_bind_group(0, &gpu.bind_group, &[]);
        pass.draw(0..6, range);
    }
}

fn create_instance_buffer(device: &wgpu::Device, cap: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("quad_instances"),
        size: (cap * std::mem::size_of::<QuadInstance>()) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn create_bind_group(
    device: &wgpu::Device,
    bgl: &wgpu::BindGroupLayout,
    uniform_buf: &wgpu::Buffer,
    instance_buf: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("quad_bg"),
        layout: bgl,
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

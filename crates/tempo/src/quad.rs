//! Instanced 2D SDF quad & directional-triangle render layer (`shaders/quad.wgsl`).

use std::ops::Range;

use bytemuck::{Pod, Zeroable};

use crate::color::Color;
use crate::geom::ClipRect;
use crate::gpu::{GpuSlot, StorageBuffer, create_alpha_pipeline};
use crate::scene::GpuInitCx;

const QUAD_SHADER_SRC: &str = include_str!("shaders/quad.wgsl");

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
    instances: StorageBuffer<QuadInstance>,
    bind_group: wgpu::BindGroup,
}

/// Self-contained vertex-pulled SDF quad & directional-triangle render layer.
pub struct QuadLayer {
    instances: Vec<QuadInstance>,
    gpu: GpuSlot<QuadGpu>,
}

impl QuadLayer {
    /// Compile `shaders/quad.wgsl` and allocate an initial GPU storage buffer.
    pub fn new(cx: &GpuInitCx<'_>) -> Self {
        let bgl = cx
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("quad_bgl"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                }],
            });

        let pipeline = create_alpha_pipeline(cx, "quad_pipeline", QUAD_SHADER_SRC, &bgl);
        let instances = StorageBuffer::new(cx.device, "quad_instances", 64);
        let bind_group = create_bind_group(cx.device, &bgl, instances.buffer());

        Self {
            instances: Vec::with_capacity(64),
            gpu: GpuSlot::new(QuadGpu {
                pipeline,
                bgl,
                instances,
                bind_group,
            }),
        }
    }

    /// Construct a CPU-only [`QuadLayer`] without GPU resources for headless unit tests.
    #[cfg(test)]
    pub fn new_headless() -> Self {
        Self {
            instances: Vec::new(),
            gpu: GpuSlot::headless(),
        }
    }

    /// Stage one [`QuadInstance`] for the current frame, culling degenerate non-positive extents.
    pub fn push(&mut self, quad: QuadInstance) {
        let [_, _, w, h] = quad.bounds;
        if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
            return;
        }
        self.instances.push(quad);
    }

    #[cfg(test)]
    pub fn instances(&self) -> &[QuadInstance] {
        &self.instances
    }

    pub(crate) fn clear(&mut self) {
        self.instances.clear();
    }

    pub(crate) fn len(&self) -> u32 {
        self.instances.len() as u32
    }

    pub(crate) fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        let Some(gpu) = self.gpu.as_mut() else {
            return;
        };
        if gpu.instances.upload(device, queue, &self.instances) {
            gpu.bind_group = create_bind_group(device, &gpu.bgl, gpu.instances.buffer());
        }
    }

    pub(crate) fn draw_range(&self, pass: &mut wgpu::RenderPass<'_>, range: Range<u32>) {
        let Some(gpu) = self.gpu.as_ref() else {
            return;
        };
        if range.is_empty() {
            return;
        }
        pass.set_pipeline(&gpu.pipeline);
        pass.set_bind_group(1, &gpu.bind_group, &[]);
        pass.draw(0..6, range);
    }
}

fn create_bind_group(
    device: &wgpu::Device,
    bgl: &wgpu::BindGroupLayout,
    instance_buf: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("quad_bg"),
        layout: bgl,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: instance_buf.as_entire_binding(),
        }],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Srgb;

    #[test]
    fn quad_layer_culls_non_positive_and_non_finite_extents() {
        let mut layer = QuadLayer::new_headless();
        let white = Srgb::from_hex(0xFFFFFF).opaque();

        layer.push(QuadInstance::triangle(0.0, 0.0, 0.0, 10.0, Direction::Right, white));
        layer.push(QuadInstance::triangle(0.0, 0.0, 10.0, -2.0, Direction::Down, white));
        layer.push(QuadInstance::rect(0.0, 0.0, f32::NAN, 10.0, white));
        layer.push(QuadInstance::rect(0.0, 0.0, 10.0, f32::INFINITY, white));
        assert!(layer.instances().is_empty());

        layer.push(QuadInstance::triangle(0.0, 0.0, 10.0, 10.0, Direction::Right, white));
        assert_eq!(layer.instances().len(), 1);
    }
}

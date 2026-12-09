//! Instanced 2D quad primitive and `wgpu` quad render pipeline.

use bytemuck::{Pod, Zeroable};

use crate::color::Color;

const QUAD_SHADER_SRC: &str = include_str!("shaders/quad.wgsl");

/// GPU-packed quad instance matching `QuadInstance` in `shaders/quad.wgsl` (32 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct QuadInstance {
    /// `[x, y, width, height]` in logical points (top-left origin, Y-down).
    pub bounds: [f32; 4],
    /// Linear RGBA fill color.
    pub color: [f32; 4],
}

impl QuadInstance {
    pub fn new(x: f32, y: f32, w: f32, h: f32, color: Color) -> Self {
        Self {
            bounds: [x, y, w, h],
            color: color.to_array(),
        }
    }
}

/// Vertex-pulled instanced quad pipeline backed by a growable GPU storage buffer.
pub struct QuadPipeline {
    pipeline: wgpu::RenderPipeline,
    bgl: wgpu::BindGroupLayout,
    instance_buf: wgpu::Buffer,
    instance_cap: usize,
    bind_group: wgpu::BindGroup,
}

impl QuadPipeline {
    /// Compile `shaders/quad.wgsl` and allocate an initial GPU instance buffer bound to `uniform_buf`.
    pub fn new(
        device: &wgpu::Device,
        surface_format: wgpu::TextureFormat,
        uniform_buf: &wgpu::Buffer,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("quad_shader"),
            source: wgpu::ShaderSource::Wgsl(QUAD_SHADER_SRC.into()),
        });

        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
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
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("quad_pipeline_layout"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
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
                    format: surface_format,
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
        let instance_buf = create_instance_buffer(device, instance_cap);
        let bind_group = create_bind_group(device, &bgl, uniform_buf, &instance_buf);

        Self {
            pipeline,
            bgl,
            instance_buf,
            instance_cap,
            bind_group,
        }
    }

    /// Stream `quads` into the GPU storage buffer, reallocating and rebinding only when capacity grows.
    pub fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        uniform_buf: &wgpu::Buffer,
        quads: &[QuadInstance],
    ) {
        if quads.is_empty() {
            return;
        }
        if quads.len() > self.instance_cap {
            self.instance_cap = quads.len().next_power_of_two();
            self.instance_buf = create_instance_buffer(device, self.instance_cap);
            self.bind_group =
                create_bind_group(device, &self.bgl, uniform_buf, &self.instance_buf);
        }
        queue.write_buffer(&self.instance_buf, 0, bytemuck::cast_slice(quads));
    }

    /// Draw `count` previously uploaded quads in a single instanced draw call (`6` vertices per quad).
    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>, count: u32) {
        if count == 0 {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.draw(0..6, 0..count);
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

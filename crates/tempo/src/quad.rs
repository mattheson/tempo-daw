use std::borrow::Cow;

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

/// GPU quad instance matching `QuadInstance` in `shaders/quad.wgsl` (80 bytes, 16-byte aligned).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct QuadInstance {
    pub bounds: [f32; 4],
    pub fill_color: [f32; 4],
    pub border_color: [f32; 4],
    pub clip_rect: [f32; 4],
    pub style: [f32; 4],
}

impl QuadInstance {
    pub const SIZE_BYTES: usize = 80;

    fn write_bytes(&self, out: &mut Vec<u8>) {
        for lane in [
            self.bounds,
            self.fill_color,
            self.border_color,
            self.clip_rect,
            self.style,
        ] {
            for f in lane {
                out.extend_from_slice(&f.to_ne_bytes());
            }
        }
    }
}

/// CPU-side batch of quads accumulated per frame and uploaded in one `write_buffer`.
#[derive(Default)]
pub struct QuadBatch {
    quads: Vec<QuadInstance>,
    bytes: Vec<u8>,
}

impl QuadBatch {
    pub fn clear(&mut self) {
        self.quads.clear();
    }

    pub fn len(&self) -> usize {
        self.quads.len()
    }

    pub fn push(&mut self, quad: QuadInstance) {
        self.quads.push(quad);
    }

    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, fill: Color, clip: ClipRect) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        self.push(QuadInstance {
            bounds: [x, y, w, h],
            fill_color: fill.to_array(),
            border_color: Color::TRANSPARENT.to_array(),
            clip_rect: clip.to_array(),
            style: [0.0, 0.0, 0.0, 0.0],
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub fn rounded_rect(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        fill: Color,
        border_width: f32,
        border_color: Color,
        clip: ClipRect,
    ) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        self.push(QuadInstance {
            bounds: [x, y, w, h],
            fill_color: fill.to_array(),
            border_color: border_color.to_array(),
            clip_rect: clip.to_array(),
            style: [radius, border_width, 0.0, 0.0],
        });
    }

    fn serialize_bytes(&mut self) -> &[u8] {
        self.bytes.clear();
        self.bytes.reserve(self.quads.len() * QuadInstance::SIZE_BYTES);
        for q in &self.quads {
            q.write_bytes(&mut self.bytes);
        }
        &self.bytes
    }
}

#[repr(C)]
struct Uniforms {
    logical_size: [f32; 2],
    scale_factor: f32,
    _pad: f32,
}

impl Uniforms {
    fn to_bytes(&self) -> [u8; 16] {
        let mut out = [0u8; 16];
        out[0..4].copy_from_slice(&self.logical_size[0].to_ne_bytes());
        out[4..8].copy_from_slice(&self.logical_size[1].to_ne_bytes());
        out[8..12].copy_from_slice(&self.scale_factor.to_ne_bytes());
        out[12..16].copy_from_slice(&self._pad.to_ne_bytes());
        out
    }
}

pub struct QuadPipeline {
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    uniform_buf: wgpu::Buffer,
    instance_buf: wgpu::Buffer,
    instance_capacity: usize,
    bind_group: wgpu::BindGroup,
}

impl QuadPipeline {
    const INITIAL_CAPACITY: usize = 2048;

    pub fn new(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("quad_uniforms"),
            size: std::mem::size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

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
            Self::create_bind_group(device, &bind_group_layout, &uniform_buf, &instance_buf);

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
            uniform_buf,
            instance_buf,
            instance_capacity,
            bind_group,
        }
    }

    fn create_instance_buffer(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("quad_instances"),
            size: (capacity * QuadInstance::SIZE_BYTES) as u64,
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

    pub fn upload_uniforms(&self, queue: &wgpu::Queue, logical_w: f32, logical_h: f32, scale: f32) {
        let uniforms = Uniforms {
            logical_size: [logical_w.max(1.0), logical_h.max(1.0)],
            scale_factor: scale.max(1.0),
            _pad: 0.0,
        };
        queue.write_buffer(&self.uniform_buf, 0, &uniforms.to_bytes());
    }

    pub fn upload_batch(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        batch: &mut QuadBatch,
    ) -> u32 {
        let count = batch.len();
        if count == 0 {
            return 0;
        }

        if count > self.instance_capacity {
            while self.instance_capacity < count {
                self.instance_capacity *= 2;
            }
            self.instance_buf = Self::create_instance_buffer(device, self.instance_capacity);
            self.bind_group = Self::create_bind_group(
                device,
                &self.bind_group_layout,
                &self.uniform_buf,
                &self.instance_buf,
            );
        }

        let bytes = batch.serialize_bytes();
        queue.write_buffer(&self.instance_buf, 0, bytes);
        count as u32
    }

    pub fn draw<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>, quad_count: u32) {
        if quad_count == 0 {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.draw(0..6, 0..quad_count);
    }
}

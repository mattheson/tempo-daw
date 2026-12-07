use std::borrow::Cow;
use std::ffi::c_void;
use std::marker::PhantomData;
use std::ops::Range;
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use tempo_core::{AudioAssetId, AudioData};

use crate::quad::{ClipRect, Color, Direction, QuadInstance, QuadPipeline};
use crate::text::{FontSystem, GlyphInstance, TextPipeline};
use crate::ui::{Element, InteractionState, render_ui_frame};
use crate::waveform::{MipPyramid, WaveformBatch, WaveformPipeline};

const CLEAR_COLOR: wgpu::Color = wgpu::Color {
    r: 0.0056,
    g: 0.0060,
    b: 0.0070,
    a: 1.0,
};

/// Shared per-frame screen metrics uniform bound at `@group(0) @binding(0)` by all UI pipelines.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct FrameUniforms {
    pub logical_size: [f32; 2],
    pub scale_factor: f32,
    pub _pad: f32,
}

/// Shared `@group(0)` layout (`FrameUniforms` @ 0 + read-only instance storage array @ 1)
/// used by every UI render pipeline.
pub fn create_group0_bgl(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("ui_group0_bgl"),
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
    })
}

/// Shared render pipeline factory for instanced fullscreen-quad UI shaders (`vs_main`/`fs_main`,
/// alpha blending, no vertex buffers or depth attachment).
pub fn create_ui_pipeline(
    device: &wgpu::Device,
    label: &'static str,
    wgsl_src: &'static str,
    bind_group_layouts: &[Option<&wgpu::BindGroupLayout>],
    target_format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(wgsl_src)),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts,
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(&layout),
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
    })
}

/// Dynamically growing GPU storage buffer paired with its `@group(0)` bind group.
pub struct InstanceBuffer<T: Pod> {
    label: &'static str,
    buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    capacity: usize,
    _marker: PhantomData<T>,
}

impl<T: Pod> InstanceBuffer<T> {
    pub fn new(
        device: &wgpu::Device,
        label: &'static str,
        initial_capacity: usize,
        group0_bgl: &wgpu::BindGroupLayout,
        uniform_buf: &wgpu::Buffer,
    ) -> Self {
        let capacity = initial_capacity.max(1);
        let buffer = Self::allocate(device, label, capacity);
        let bind_group = Self::create_bind_group(device, label, group0_bgl, uniform_buf, &buffer);
        Self {
            label,
            buffer,
            bind_group,
            capacity,
            _marker: PhantomData,
        }
    }

    pub fn bind_group(&self) -> &wgpu::BindGroup {
        &self.bind_group
    }

    /// Upload `instances`, growing the storage buffer exponentially and rebuilding its `@group(0)`
    /// bind group automatically when reallocated.
    pub fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        group0_bgl: &wgpu::BindGroupLayout,
        uniform_buf: &wgpu::Buffer,
        instances: &[T],
    ) {
        if instances.is_empty() {
            return;
        }
        if instances.len() > self.capacity {
            while self.capacity < instances.len() {
                self.capacity *= 2;
            }
            self.buffer = Self::allocate(device, self.label, self.capacity);
            self.bind_group =
                Self::create_bind_group(device, self.label, group0_bgl, uniform_buf, &self.buffer);
        }
        queue.write_buffer(&self.buffer, 0, bytemuck::cast_slice(instances));
    }

    fn allocate(device: &wgpu::Device, label: &'static str, capacity: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: (capacity * std::mem::size_of::<T>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    fn create_bind_group(
        device: &wgpu::Device,
        label: &'static str,
        layout: &wgpu::BindGroupLayout,
        uniform_buf: &wgpu::Buffer,
        instance_buf: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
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
}

/// Painter's-order run of contiguous instances within one GPU pipeline.
#[derive(Clone, Debug)]
pub enum DrawRun {
    Quads(Range<u32>),
    Waveform {
        asset_id: AudioAssetId,
        range: Range<u32>,
    },
    Glyphs(Range<u32>),
}

/// Unified per-frame scene batch preserving exact painter's order across quads, waveforms, and text.
#[derive(Default)]
pub struct SceneBatch {
    pub quads: Vec<QuadInstance>,
    pub waveforms: WaveformBatch,
    pub glyphs: Vec<GlyphInstance>,
    pub runs: Vec<DrawRun>,
}

impl SceneBatch {
    pub fn clear(&mut self) {
        self.quads.clear();
        self.waveforms.clear();
        self.glyphs.clear();
        self.runs.clear();
    }

    fn push_quad(&mut self, quad: QuadInstance) {
        let idx = self.quads.len() as u32;
        self.quads.push(quad);
        self.record_quad(idx);
    }

    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, fill: Color, clip: ClipRect) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        self.push_quad(QuadInstance {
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
        self.push_quad(QuadInstance {
            bounds: [x, y, w, h],
            fill_color: fill.to_array(),
            border_color: border_color.to_array(),
            clip_rect: clip.to_array(),
            style: [radius, border_width, 0.0, 0.0],
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub fn triangle(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        dir: Direction,
        fill: Color,
        clip: ClipRect,
    ) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        self.push_quad(QuadInstance {
            bounds: [x, y, w, h],
            fill_color: fill.to_array(),
            border_color: Color::TRANSPARENT.to_array(),
            clip_rect: clip.to_array(),
            style: [0.0, 0.0, 1.0, (dir as u32) as f32],
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub fn waveform(
        &mut self,
        asset_id: AudioAssetId,
        asset: Arc<AudioData>,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        color: Color,
        clip: ClipRect,
        start_sample: f64,
        samples_per_logical_px: f32,
        gain: f32,
    ) {
        if let Some(idx) = self.waveforms.push(
            asset_id,
            asset,
            x,
            y,
            w,
            h,
            color,
            clip,
            start_sample,
            samples_per_logical_px,
            gain,
        ) {
            if let Some(DrawRun::Waveform {
                asset_id: prev_id,
                range,
            }) = self.runs.last_mut()
            {
                if *prev_id == asset_id && range.end == idx {
                    range.end = idx + 1;
                    return;
                }
            }
            self.runs.push(DrawRun::Waveform {
                asset_id,
                range: idx..idx + 1,
            });
        }
    }

    pub fn record_glyph_range(&mut self, range: Range<u32>) {
        if range.is_empty() {
            return;
        }
        if let Some(DrawRun::Glyphs(prev)) = self.runs.last_mut() {
            if prev.end == range.start {
                prev.end = range.end;
                return;
            }
        }
        self.runs.push(DrawRun::Glyphs(range));
    }

    fn record_quad(&mut self, idx: u32) {
        if let Some(DrawRun::Quads(prev)) = self.runs.last_mut() {
            if prev.end == idx {
                prev.end = idx + 1;
                return;
            }
        }
        self.runs.push(DrawRun::Quads(idx..idx + 1));
    }
}

/// Result of attempting to acquire and present a surface frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderOutcome {
    Presented,
    Occluded,
    Retry,
}

/// Shared UI rendering pipelines, glyph atlas, and scene batch used by both live and offscreen targets.
struct UiRenderer {
    uniform_buf: wgpu::Buffer,
    group0_bgl: wgpu::BindGroupLayout,
    quad_pipeline: QuadPipeline,
    waveform_pipeline: WaveformPipeline,
    text_pipeline: TextPipeline,
    fonts: FontSystem,
    scene: SceneBatch,
}

impl UiRenderer {
    fn new(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frame_uniforms"),
            size: std::mem::size_of::<FrameUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group0_bgl = create_group0_bgl(device);
        let quad_pipeline = QuadPipeline::new(device, target_format, &group0_bgl, &uniform_buf);
        let waveform_pipeline =
            WaveformPipeline::new(device, target_format, &group0_bgl, &uniform_buf);
        let text_pipeline = TextPipeline::new(device, target_format, &group0_bgl, &uniform_buf);
        Self {
            uniform_buf,
            group0_bgl,
            quad_pipeline,
            waveform_pipeline,
            text_pipeline,
            fonts: FontSystem::new(),
            scene: SceneBatch::default(),
        }
    }

    fn retain_waveform_assets(&mut self, keep: impl Fn(AudioAssetId) -> bool) {
        self.waveform_pipeline.retain_assets(keep);
    }

    fn stage_waveform_asset(
        &mut self,
        device: &wgpu::Device,
        asset_id: AudioAssetId,
        data: &Arc<AudioData>,
        peaks: &MipPyramid,
    ) {
        self.waveform_pipeline
            .upload_asset(device, asset_id, data, Some(peaks));
    }

    /// Lay out `root`, upload GPU batches, and encode the UI render pass targeting `view`.
    #[allow(clippy::too_many_arguments)]
    fn encode_frame<S>(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        logical_size: (f32, f32),
        scale: f32,
        root: &mut impl Element<S>,
        interaction: &mut InteractionState<S>,
    ) {
        let uniforms = FrameUniforms {
            logical_size: [logical_size.0.max(1.0), logical_size.1.max(1.0)],
            scale_factor: scale.max(1.0),
            _pad: 0.0,
        };
        queue.write_buffer(&self.uniform_buf, 0, bytemuck::bytes_of(&uniforms));

        render_ui_frame(
            root,
            logical_size,
            scale,
            interaction,
            &mut self.fonts,
            &mut self.scene,
        );

        self.quad_pipeline.upload_batch(
            device,
            queue,
            &self.group0_bgl,
            &self.uniform_buf,
            &self.scene.quads,
        );
        self.waveform_pipeline.upload_batch(
            device,
            queue,
            &self.group0_bgl,
            &self.uniform_buf,
            &self.scene.waveforms,
        );
        self.text_pipeline
            .upload_atlas_updates(queue, &mut self.fonts);
        self.text_pipeline.upload_batch(
            device,
            queue,
            &self.group0_bgl,
            &self.uniform_buf,
            &self.scene.glyphs,
        );

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("ui_pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(CLEAR_COLOR),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });

        for run in &self.scene.runs {
            match run {
                DrawRun::Quads(range) => self.quad_pipeline.draw_range(&mut pass, range.clone()),
                DrawRun::Waveform { asset_id, range } => {
                    self.waveform_pipeline
                        .draw_range(&mut pass, *asset_id, range.clone());
                }
                DrawRun::Glyphs(range) => self.text_pipeline.draw_range(&mut pass, range.clone()),
            }
        }
    }
}

fn request_adapter_and_device(
    instance: &wgpu::Instance,
    compatible_surface: Option<&wgpu::Surface<'_>>,
    device_label: &'static str,
) -> Result<(wgpu::Adapter, wgpu::Device, wgpu::Queue), String> {
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface,
        force_fallback_adapter: false,
        apply_limit_buckets: false,
    }))
    .map_err(|e| format!("no suitable GPU adapter: {e}"))?;

    // Request adapter's native storage buffer limits so long audio files upload without hitting 128 MiB defaults.
    let required_limits = adapter.limits();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some(device_label),
        required_limits,
        ..Default::default()
    }))
    .map_err(|e| format!("failed to request GPU device: {e}"))?;

    Ok((adapter, device, queue))
}

pub struct GpuState {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    scale_factor: f32,
    device: wgpu::Device,
    queue: wgpu::Queue,
    ui: UiRenderer,
}

impl GpuState {
    /// Create GPU state targeting an existing `CAMetalLayer`.
    ///
    /// # Safety
    /// `layer` must be a valid pointer to a `CAMetalLayer` that remains alive for the lifetime of `GpuState`.
    #[cfg(target_os = "macos")]
    pub unsafe fn from_metal_layer(
        layer: *mut c_void,
        phys_w: u32,
        phys_h: u32,
        scale_factor: f32,
    ) -> Self {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());

        let surface = unsafe {
            instance
                .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(layer))
                .expect("failed to create wgpu surface from CAMetalLayer")
        };

        let (adapter, device, queue) =
            request_adapter_and_device(&instance, Some(&surface), "tempo_device")
                .expect("failed to initialize GPU device");

        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(wgpu::TextureFormat::is_srgb)
            .unwrap_or(caps.formats[0]);

        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: phys_w.max(1),
            height: phys_h.max(1),
            present_mode: wgpu::PresentMode::AutoVsync,
            desired_maximum_frame_latency: 2,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(&device, &config);

        let ui = UiRenderer::new(&device, config.format);

        Self {
            surface,
            config,
            scale_factor: scale_factor.max(1.0),
            device,
            queue,
            ui,
        }
    }

    pub fn wait_idle(&self) {
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
    }

    pub fn scale_factor(&self) -> f32 {
        self.scale_factor
    }

    pub fn logical_size(&self) -> (f32, f32) {
        (
            self.config.width as f32 / self.scale_factor,
            self.config.height as f32 / self.scale_factor,
        )
    }

    /// Reconfigure the surface if physical dimensions changed; returns `true` when reconfigured.
    pub fn resize(&mut self, phys_w: u32, phys_h: u32, scale_factor: f32) -> bool {
        self.scale_factor = scale_factor.max(1.0);
        if phys_w == 0 || phys_h == 0 {
            return false;
        }
        if self.config.width == phys_w && self.config.height == phys_h {
            return false;
        }
        self.config.width = phys_w;
        self.config.height = phys_h;
        self.surface.configure(&self.device, &self.config);
        true
    }

    pub fn retain_waveform_assets(&mut self, keep: impl Fn(AudioAssetId) -> bool) {
        self.ui.retain_waveform_assets(keep);
    }

    pub fn stage_waveform_asset(
        &mut self,
        asset_id: AudioAssetId,
        data: &Arc<AudioData>,
        peaks: &MipPyramid,
    ) {
        self.ui
            .stage_waveform_asset(&self.device, asset_id, data, peaks);
    }

    /// Render one UI frame. When `sync_with_transaction` is true (during live resize on macOS),
    /// synchronizes Metal presentation with AppKit's active CoreAnimation transaction for this frame only.
    pub fn render<S>(
        &mut self,
        root: &mut impl Element<S>,
        interaction: &mut InteractionState<S>,
        sync_with_transaction: bool,
    ) -> RenderOutcome {
        if sync_with_transaction {
            set_macos_present_with_transaction(&self.surface, true);
        }

        let outcome = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame)
            | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => {
                let scale = self.scale_factor();
                // Derive logical viewport from the acquired drawable so uniforms always match the render target.
                let logical_size = (
                    frame.texture.width() as f32 / scale,
                    frame.texture.height() as f32 / scale,
                );
                let view = frame
                    .texture
                    .create_view(&wgpu::TextureViewDescriptor::default());

                let mut encoder =
                    self.device
                        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                            label: Some("frame_encoder"),
                        });
                self.ui.encode_frame(
                    &self.device,
                    &self.queue,
                    &mut encoder,
                    &view,
                    logical_size,
                    scale,
                    root,
                    interaction,
                );

                self.queue.submit([encoder.finish()]);
                self.queue.present(frame);
                RenderOutcome::Presented
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.device, &self.config);
                RenderOutcome::Retry
            }
            wgpu::CurrentSurfaceTexture::Occluded => RenderOutcome::Occluded,
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Validation => {
                RenderOutcome::Retry
            }
        };

        if sync_with_transaction {
            set_macos_present_with_transaction(&self.surface, false);
        }
        outcome
    }
}

/// Render a single UI frame headlessly to an offscreen `Rgba8UnormSrgb` texture and write a PNG file.
pub fn render_offscreen_png<S>(
    root: &mut impl Element<S>,
    logical_w: u32,
    logical_h: u32,
    scale: f32,
    out_path: &std::path::Path,
) -> Result<(), String> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let (_adapter, device, queue) =
        request_adapter_and_device(&instance, None, "tempo_offscreen_device")?;

    let scale = scale.max(1.0);
    let phys_w = ((logical_w as f32 * scale).round() as u32).max(1);
    let phys_h = ((logical_h as f32 * scale).round() as u32).max(1);
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;

    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("offscreen_target"),
        size: wgpu::Extent3d {
            width: phys_w,
            height: phys_h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });

    let mut ui = UiRenderer::new(&device, format);
    let mut interaction = InteractionState::default();

    let unpadded_bpr = phys_w * 4;
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let padded_bpr = unpadded_bpr.div_ceil(align) * align;
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("offscreen_readback"),
        size: (padded_bpr as u64) * (phys_h as u64),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("offscreen_encoder"),
    });
    ui.encode_frame(
        &device,
        &queue,
        &mut encoder,
        &view,
        (logical_w as f32, logical_h as f32),
        scale,
        root,
        &mut interaction,
    );
    encoder.copy_texture_to_buffer(
        target.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_bpr),
                rows_per_image: Some(phys_h),
            },
        },
        wgpu::Extent3d {
            width: phys_w,
            height: phys_h,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);

    let slice = readback.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    rx.recv()
        .map_err(|_| "GPU readback channel closed".to_string())?
        .map_err(|e| format!("GPU readback map failed: {e}"))?;

    let mapped = slice
        .get_mapped_range()
        .map_err(|e| format!("failed to map readback range: {e}"))?;
    let mut rgba = Vec::with_capacity((phys_w * phys_h * 4) as usize);
    for row in 0..phys_h as usize {
        let start = row * padded_bpr as usize;
        rgba.extend_from_slice(&mapped[start..start + unpadded_bpr as usize]);
    }
    drop(mapped);
    readback.unmap();

    crate::png::write_rgba_png(out_path, phys_w, phys_h, &rgba)
}

fn set_macos_present_with_transaction(surface: &wgpu::Surface<'_>, enabled: bool) {
    // SAFETY: Toggled strictly on the main thread around a single resize frame's acquire/present.
    if let Some(hal_surface) = unsafe { surface.as_hal::<wgpu::hal::api::Metal>() } {
        hal_surface
            .render_layer()
            .lock()
            .setPresentsWithTransaction(enabled);
    }
}

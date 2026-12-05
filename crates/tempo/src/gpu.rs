use std::ops::Range;
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use tempo_model::{AudioAssetId, AudioData};
use winit::{dpi::PhysicalSize, event_loop::ActiveEventLoop, window::Window};

use crate::quad::{ClipRect, Color, Corner, Direction, QuadBatch, QuadInstance, QuadPipeline};
use crate::text::{FontSystem, GlyphBatch, TextPipeline};
use crate::ui::{Element, InteractionState, render_ui_frame};
use crate::waveform::{WaveformBatch, WaveformPipeline};

/// Shared per-frame screen metrics uniform bound at `@group(0) @binding(0)` by all UI pipelines.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct FrameUniforms {
    pub logical_size: [f32; 2],
    pub scale_factor: f32,
    pub _pad: f32,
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
    pub quads: QuadBatch,
    pub waveforms: WaveformBatch,
    pub glyphs: GlyphBatch,
    pub runs: Vec<DrawRun>,
}

impl SceneBatch {
    pub fn clear(&mut self) {
        self.quads.clear();
        self.waveforms.clear();
        self.glyphs.clear();
        self.runs.clear();
    }

    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, fill: Color, clip: ClipRect) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let idx = self.quads.push(QuadInstance {
            bounds: [x, y, w, h],
            fill_color: fill.to_array(),
            border_color: Color::TRANSPARENT.to_array(),
            clip_rect: clip.to_array(),
            style: [0.0, 0.0, 0.0, 0.0],
        });
        self.record_quad(idx);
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
        let idx = self.quads.push(QuadInstance {
            bounds: [x, y, w, h],
            fill_color: fill.to_array(),
            border_color: border_color.to_array(),
            clip_rect: clip.to_array(),
            style: [radius, border_width, 0.0, 0.0],
        });
        self.record_quad(idx);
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
        border_width: f32,
        border_color: Color,
        clip: ClipRect,
    ) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let idx = self.quads.push(QuadInstance {
            bounds: [x, y, w, h],
            fill_color: fill.to_array(),
            border_color: border_color.to_array(),
            clip_rect: clip.to_array(),
            style: [0.0, border_width, 1.0, (dir as u32) as f32],
        });
        self.record_quad(idx);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn wedge(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        corner: Corner,
        fill: Color,
        border_width: f32,
        border_color: Color,
        clip: ClipRect,
    ) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let idx = self.quads.push(QuadInstance {
            bounds: [x, y, w, h],
            fill_color: fill.to_array(),
            border_color: border_color.to_array(),
            clip_rect: clip.to_array(),
            style: [0.0, border_width, 2.0, (corner as u32) as f32],
        });
        self.record_quad(idx);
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

pub struct GpuState {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    device: wgpu::Device,
    queue: wgpu::Queue,
    uniform_buf: wgpu::Buffer,
    quad_pipeline: QuadPipeline,
    waveform_pipeline: WaveformPipeline,
    text_pipeline: TextPipeline,
    fonts: FontSystem,
    scene: SceneBatch,
}

impl GpuState {
    pub fn new(window: Arc<Window>, event_loop: &ActiveEventLoop) -> Self {
        let instance = wgpu::Instance::new(
            wgpu::InstanceDescriptor::new_with_display_handle(Box::new(
                event_loop.owned_display_handle(),
            )),
        );

        let surface = instance.create_surface(window.clone()).unwrap();

        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .unwrap();

        // Request adapter's native storage buffer limits so long audio files upload without hitting 128 MiB defaults.
        let required_limits = adapter.limits();
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("tempo_device"),
            required_limits,
            ..Default::default()
        }))
        .unwrap();

        let size = window.inner_size();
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
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::AutoVsync,
            desired_maximum_frame_latency: 2,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(&device, &config);
        #[cfg(target_os = "macos")]
        configure_macos_metal_layer(&surface);

        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frame_uniforms"),
            size: std::mem::size_of::<FrameUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let quad_pipeline = QuadPipeline::new(&device, config.format, &uniform_buf);
        let waveform_pipeline = WaveformPipeline::new(&device, config.format, &uniform_buf);
        let text_pipeline = TextPipeline::new(&device, config.format, &uniform_buf);

        Self {
            window,
            surface,
            config,
            device,
            queue,
            uniform_buf,
            quad_pipeline,
            waveform_pipeline,
            text_pipeline,
            fonts: FontSystem::new(),
            scene: SceneBatch::default(),
        }
    }

    pub fn window(&self) -> &Window {
        &self.window
    }

    pub fn wait_idle(&self) {
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
    }

    pub fn scale_factor(&self) -> f32 {
        self.window.scale_factor() as f32
    }

    pub fn logical_size(&self) -> (f32, f32) {
        let scale = self.scale_factor();
        (
            self.config.width as f32 / scale,
            self.config.height as f32 / scale,
        )
    }

    pub fn resize(&mut self, new_size: PhysicalSize<u32>) {
        if new_size.width == 0 || new_size.height == 0 {
            return;
        }
        self.config.width = new_size.width;
        self.config.height = new_size.height;
        self.surface.configure(&self.device, &self.config);
        self.window.request_redraw();
    }

    pub fn retain_waveform_assets(&mut self, keep: impl Fn(AudioAssetId) -> bool) {
        self.waveform_pipeline.retain_assets(keep);
    }

    /// Render one UI frame. When `sync_with_transaction` is true (during live resize on macOS),
    /// synchronizes Metal presentation with AppKit's active CoreAnimation transaction for this frame only.
    /// Returns `false` if the surface is occluded or unavailable.
    pub fn render<S>(
        &mut self,
        root: &mut impl Element<S>,
        interaction: &mut InteractionState<S>,
        sync_with_transaction: bool,
    ) -> bool {
        if sync_with_transaction {
            set_macos_present_with_transaction(&self.surface, true);
        }

        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame)
            | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                if sync_with_transaction {
                    set_macos_present_with_transaction(&self.surface, false);
                }
                self.surface.configure(&self.device, &self.config);
                return false;
            }
            wgpu::CurrentSurfaceTexture::Timeout
            | wgpu::CurrentSurfaceTexture::Occluded
            | wgpu::CurrentSurfaceTexture::Validation => {
                if sync_with_transaction {
                    set_macos_present_with_transaction(&self.surface, false);
                }
                return false;
            }
        };

        let scale = self.scale_factor();
        // Derive logical viewport from the acquired drawable so uniforms always match the render target.
        let logical_w = frame.texture.width() as f32 / scale;
        let logical_h = frame.texture.height() as f32 / scale;

        let uniforms = FrameUniforms {
            logical_size: [logical_w.max(1.0), logical_h.max(1.0)],
            scale_factor: scale.max(1.0),
            _pad: 0.0,
        };
        self.queue
            .write_buffer(&self.uniform_buf, 0, bytemuck::bytes_of(&uniforms));

        render_ui_frame(
            root,
            (logical_w, logical_h),
            scale,
            interaction,
            &mut self.fonts,
            &mut self.scene,
        );

        self.quad_pipeline.upload_batch(
            &self.device,
            &self.queue,
            &self.uniform_buf,
            &self.scene.quads,
        );
        self.waveform_pipeline.upload_batch(
            &self.device,
            &self.queue,
            &self.uniform_buf,
            &self.scene.waveforms,
        );
        self.text_pipeline
            .upload_atlas_updates(&self.queue, &mut self.fonts);
        self.text_pipeline.upload_batch(
            &self.device,
            &self.queue,
            &self.uniform_buf,
            &self.scene.glyphs,
        );

        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame_encoder"),
            });

        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ui_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.0056,
                            g: 0.0060,
                            b: 0.0070,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });

            for run in &self.scene.runs {
                match run {
                    DrawRun::Quads(range) => {
                        self.quad_pipeline.draw_range(&mut pass, range.clone());
                    }
                    DrawRun::Waveform { asset_id, range } => {
                        self.waveform_pipeline
                            .draw_range(&mut pass, *asset_id, range.clone());
                    }
                    DrawRun::Glyphs(range) => {
                        self.text_pipeline.draw_range(&mut pass, range.clone());
                    }
                }
            }
        }

        self.queue.submit([encoder.finish()]);
        self.queue.present(frame);
        if sync_with_transaction {
            set_macos_present_with_transaction(&self.surface, false);
        }
        true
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
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
        apply_limit_buckets: false,
    }))
    .map_err(|e| format!("no suitable GPU adapter: {e}"))?;

    let required_limits = adapter.limits();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("tempo_offscreen_device"),
        required_limits,
        ..Default::default()
    }))
    .map_err(|e| format!("failed to request GPU device: {e}"))?;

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

    let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("offscreen_uniforms"),
        size: std::mem::size_of::<FrameUniforms>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let uniforms = FrameUniforms {
        logical_size: [logical_w as f32, logical_h as f32],
        scale_factor: scale,
        _pad: 0.0,
    };
    queue.write_buffer(&uniform_buf, 0, bytemuck::bytes_of(&uniforms));

    let mut quad_pipeline = QuadPipeline::new(&device, format, &uniform_buf);
    let mut waveform_pipeline = WaveformPipeline::new(&device, format, &uniform_buf);
    let mut text_pipeline = TextPipeline::new(&device, format, &uniform_buf);
    let mut fonts = FontSystem::new();
    let mut scene = SceneBatch::default();
    let mut interaction = InteractionState::default();

    render_ui_frame(
        root,
        (logical_w as f32, logical_h as f32),
        scale,
        &mut interaction,
        &mut fonts,
        &mut scene,
    );

    quad_pipeline.upload_batch(&device, &queue, &uniform_buf, &scene.quads);
    waveform_pipeline.upload_batch(&device, &queue, &uniform_buf, &scene.waveforms);
    text_pipeline.upload_atlas_updates(&queue, &mut fonts);
    text_pipeline.upload_batch(&device, &queue, &uniform_buf, &scene.glyphs);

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
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("offscreen_ui_pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: 0.0056,
                        g: 0.0060,
                        b: 0.0070,
                        a: 1.0,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });

        for run in &scene.runs {
            match run {
                DrawRun::Quads(range) => quad_pipeline.draw_range(&mut pass, range.clone()),
                DrawRun::Waveform { asset_id, range } => {
                    waveform_pipeline.draw_range(&mut pass, *asset_id, range.clone());
                }
                DrawRun::Glyphs(range) => text_pipeline.draw_range(&mut pass, range.clone()),
            }
        }
    }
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

#[cfg(target_os = "macos")]
fn configure_macos_metal_layer(surface: &wgpu::Surface<'_>) {
    use objc2_quartz_core::{kCAGravityBottomLeft, kCAGravityTopLeft};

    // SAFETY: Configure properties on the Metal surface's owning CAMetalLayer on the main thread.
    if let Some(hal_surface) = unsafe { surface.as_hal::<wgpu::hal::api::Metal>() } {
        let layer = hal_surface.render_layer().lock();
        // Anchor drawable contents to visual top-left instead of stretching when bounds change.
        let gravity = if layer.contentsAreFlipped() {
            unsafe { kCAGravityTopLeft }
        } else {
            unsafe { kCAGravityBottomLeft }
        };
        layer.setContentsGravity(gravity);
    }
}

fn set_macos_present_with_transaction(surface: &wgpu::Surface<'_>, enabled: bool) {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: Toggled strictly on the main thread around a single resize frame's acquire/present.
        if let Some(hal_surface) = unsafe { surface.as_hal::<wgpu::hal::api::Metal>() } {
            hal_surface
                .render_layer()
                .lock()
                .setPresentsWithTransaction(enabled);
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (surface, enabled);
}

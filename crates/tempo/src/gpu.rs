use std::sync::Arc;

use winit::{dpi::PhysicalSize, event_loop::ActiveEventLoop, window::Window};

use crate::quad::{QuadBatch, QuadPipeline};
use crate::text::{FontSystem, GlyphBatch, TextPipeline};
use crate::ui::{Element, InteractionState, render_ui_frame};
use crate::waveform::{WaveformBatch, WaveformPipeline};

pub struct GpuState {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    device: wgpu::Device,
    queue: wgpu::Queue,
    quad_pipeline: QuadPipeline,
    waveform_pipeline: WaveformPipeline,
    text_pipeline: TextPipeline,
    fonts: FontSystem,
    quad_batch: QuadBatch,
    waveform_batch: WaveformBatch,
    glyph_batch: GlyphBatch,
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

        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();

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

        let quad_pipeline = QuadPipeline::new(&device, config.format);
        let waveform_pipeline = WaveformPipeline::new(&device, config.format);
        let text_pipeline = TextPipeline::new(&device, config.format);

        Self {
            window,
            surface,
            config,
            device,
            queue,
            quad_pipeline,
            waveform_pipeline,
            text_pipeline,
            fonts: FontSystem::new(),
            quad_batch: QuadBatch::default(),
            waveform_batch: WaveformBatch::default(),
            glyph_batch: GlyphBatch::default(),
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

    pub fn render<S>(&mut self, root: &mut impl Element<S>, interaction: &mut InteractionState<S>) {
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame)
            | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.device, &self.config);
                return;
            }
            wgpu::CurrentSurfaceTexture::Timeout
            | wgpu::CurrentSurfaceTexture::Occluded
            | wgpu::CurrentSurfaceTexture::Validation => return,
        };

        let scale = self.scale_factor();
        let (logical_w, logical_h) = self.logical_size();

        self.quad_pipeline
            .upload_uniforms(&self.queue, logical_w, logical_h, scale);
        self.waveform_pipeline
            .upload_uniforms(&self.queue, logical_w, logical_h, scale);
        self.text_pipeline
            .upload_uniforms(&self.queue, logical_w, logical_h, scale);

        render_ui_frame(
            root,
            (logical_w, logical_h),
            scale,
            interaction,
            &mut self.fonts,
            &mut self.quad_batch,
            &mut self.waveform_batch,
            &mut self.glyph_batch,
        );

        let quad_count =
            self.quad_pipeline
                .upload_batch(&self.device, &self.queue, &mut self.quad_batch);
        let waveform_runs =
            self.waveform_pipeline
                .upload_batch(&self.device, &self.queue, &mut self.waveform_batch);
        self.text_pipeline
            .upload_atlas_updates(&self.queue, &mut self.fonts);
        let glyph_count =
            self.text_pipeline
                .upload_batch(&self.device, &self.queue, &mut self.glyph_batch);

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
                            r: 0.011,
                            g: 0.013,
                            b: 0.017,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });

            self.quad_pipeline.draw(&mut pass, quad_count);
            self.waveform_pipeline.draw(&mut pass, &waveform_runs);
            self.text_pipeline.draw(&mut pass, glyph_count);
        }

        self.queue.submit([encoder.finish()]);
        self.queue.present(frame);
    }
}

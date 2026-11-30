mod arrangement;
mod quad;
mod ui;
mod viewport;

use std::sync::Arc;

use winit::{
    application::ApplicationHandler,
    dpi::PhysicalSize,
    event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{Key, ModifiersState},
    window::{Window, WindowAttributes, WindowId},
};

use arrangement::{ArrangementState, build_arrangement_ui, ruler_id};
use quad::{QuadBatch, QuadPipeline};
use ui::{InteractionState, render_ui_frame};
use viewport::Viewport;

struct GpuState {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    device: wgpu::Device,
    queue: wgpu::Queue,
    quad_pipeline: QuadPipeline,
    batch: QuadBatch,
}

impl GpuState {
    fn new(window: Arc<Window>, event_loop: &ActiveEventLoop) -> Self {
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

        Self {
            window,
            surface,
            config,
            device,
            queue,
            quad_pipeline,
            batch: QuadBatch::default(),
        }
    }

    fn scale_factor(&self) -> f32 {
        self.window.scale_factor() as f32
    }

    fn logical_size(&self) -> (f32, f32) {
        let scale = self.scale_factor();
        (
            self.config.width as f32 / scale,
            self.config.height as f32 / scale,
        )
    }

    fn resize(&mut self, new_size: PhysicalSize<u32>) {
        if new_size.width == 0 || new_size.height == 0 {
            return;
        }
        self.config.width = new_size.width;
        self.config.height = new_size.height;
        self.surface.configure(&self.device, &self.config);
        self.window.request_redraw();
    }

    fn render(
        &mut self,
        state: &ArrangementState,
        viewport: &Viewport,
        interaction: &mut InteractionState,
    ) {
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

        let mut root = build_arrangement_ui(state, viewport, scale);
        render_ui_frame(
            &mut root,
            (logical_w, logical_h),
            scale,
            interaction,
            &mut self.batch,
        );

        let quad_count = self
            .quad_pipeline
            .upload_batch(&self.device, &self.queue, &mut self.batch);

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
                label: Some("arrangement_pass"),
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
        }

        self.queue.submit([encoder.finish()]);
        self.queue.present(frame);
    }
}

struct App {
    gpu: Option<GpuState>,
    arrangement: ArrangementState,
    viewport: Viewport,
    interaction: InteractionState,
    modifiers: ModifiersState,
    middle_pan_last: Option<(f32, f32)>,
}

impl App {
    fn new() -> Self {
        Self {
            gpu: None,
            arrangement: ArrangementState::demo(),
            viewport: Viewport::new(),
            interaction: InteractionState::default(),
            modifiers: ModifiersState::empty(),
            middle_pan_last: None,
        }
    }

    fn request_redraw(&self) {
        if let Some(gpu) = &self.gpu {
            gpu.window.request_redraw();
        }
    }

    fn timeline_origin_x(&self, scale: f32) -> f32 {
        self.viewport.header_width + 1.0 / scale
    }

    fn timeline_height(&self, logical_h: f32, scale: f32) -> f32 {
        (logical_h - self.viewport.ruler_height - 1.0 / scale).max(0.0)
    }

    fn set_playhead_from_x(&mut self, x: f32, scale: f32) {
        let origin_x = self.timeline_origin_x(scale);
        self.arrangement.playhead_beat = self.viewport.x_to_beat(x, origin_x).max(0.0);
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.gpu.is_none() {
            let attrs = WindowAttributes::default()
                .with_title("Tempo — Arrangement")
                .with_inner_size(winit::dpi::LogicalSize::new(1200.0, 720.0))
                .with_visible(false);
            let window = Arc::new(event_loop.create_window(attrs).unwrap());
            let mut gpu = GpuState::new(window, event_loop);
            gpu.render(&self.arrangement, &self.viewport, &mut self.interaction);
            let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
            gpu.window.set_visible(true);
            self.gpu = Some(gpu);
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let Some((scale, (logical_w, logical_h))) = self
            .gpu
            .as_ref()
            .map(|gpu| (gpu.scale_factor(), gpu.logical_size()))
        else {
            return;
        };
        let timeline_x = self.timeline_origin_x(scale);
        let timeline_h = self.timeline_height(logical_h, scale);

        match event {
            WindowEvent::CloseRequested => event_loop.exit(),

            WindowEvent::Resized(new_size) => {
                if let Some(gpu) = self.gpu.as_mut() {
                    gpu.resize(new_size);
                    let (_, new_logical_h) = gpu.logical_size();
                    let new_timeline_h = (new_logical_h - self.viewport.ruler_height - 1.0 / scale).max(0.0);
                    self.viewport
                        .clamp_scroll(self.arrangement.tracks.len(), new_timeline_h);
                }
            }

            WindowEvent::ScaleFactorChanged { .. } => {
                self.request_redraw();
            }

            WindowEvent::ModifiersChanged(mods) => {
                self.modifiers = mods.state();
            }

            WindowEvent::CursorMoved { position, .. } => {
                let pos = (position.x as f32 / scale, position.y as f32 / scale);
                self.interaction.on_cursor_moved(pos);

                if self.interaction.is_active(ruler_id()) {
                    self.set_playhead_from_x(pos.0, scale);
                } else if let Some((lx, ly)) = self.middle_pan_last {
                    self.viewport.pan(
                        pos.0 - lx,
                        pos.1 - ly,
                        self.arrangement.tracks.len(),
                        timeline_h,
                    );
                    self.middle_pan_last = Some(pos);
                }

                self.request_redraw();
            }

            WindowEvent::CursorLeft { .. } => {
                self.interaction.on_cursor_left();
                self.request_redraw();
            }

            WindowEvent::MouseInput { state, button, .. } => match (button, state) {
                (MouseButton::Left, ElementState::Pressed) => {
                    let captured = self.interaction.on_left_press();
                    if captured == Some(ruler_id()) {
                        if let Some((cx, _)) = self.interaction.cursor {
                            self.set_playhead_from_x(cx, scale);
                        }
                    }
                    self.request_redraw();
                }
                (MouseButton::Left, ElementState::Released) => {
                    if let Some(clicked_id) = self.interaction.on_left_release() {
                        self.arrangement.handle_click(clicked_id);
                    }
                    self.request_redraw();
                }
                (MouseButton::Middle, ElementState::Pressed) => {
                    self.middle_pan_last = self.interaction.cursor;
                }
                (MouseButton::Middle, ElementState::Released) => {
                    self.middle_pan_last = None;
                }
                _ => {}
            },

            WindowEvent::MouseWheel { delta, .. } => {
                let (dx, dy) = match delta {
                    MouseScrollDelta::PixelDelta(pos) => {
                        (pos.x as f32 / scale, pos.y as f32 / scale)
                    }
                    MouseScrollDelta::LineDelta(x, y) => (x * 40.0, y * 40.0),
                };

                let zoom_mod = self.modifiers.super_key()
                    || self.modifiers.control_key()
                    || self.modifiers.alt_key();

                if zoom_mod {
                    let cursor_x = self
                        .interaction
                        .cursor
                        .map(|(x, _)| x)
                        .unwrap_or(timeline_x + (logical_w - timeline_x) * 0.5);
                    let factor = (1.0 + dy * 0.004).clamp(0.75, 1.35);
                    self.viewport.zoom_at(cursor_x, timeline_x, factor);
                } else if self.modifiers.shift_key() && dx.abs() < 0.01 {
                    self.viewport
                        .pan(dy, 0.0, self.arrangement.tracks.len(), timeline_h);
                } else {
                    self.viewport
                        .pan(dx, dy, self.arrangement.tracks.len(), timeline_h);
                }

                self.request_redraw();
            }

            WindowEvent::PinchGesture { delta, .. } => {
                let cursor_x = self
                    .interaction
                    .cursor
                    .map(|(x, _)| x)
                    .unwrap_or(timeline_x + (logical_w - timeline_x) * 0.5);
                let factor = (1.0 + delta as f32 * 1.4).clamp(0.7, 1.4);
                self.viewport.zoom_at(cursor_x, timeline_x, factor);
                self.request_redraw();
            }

            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                let cursor_x = self
                    .interaction
                    .cursor
                    .map(|(x, _)| x)
                    .unwrap_or(timeline_x + (logical_w - timeline_x) * 0.5);

                if let Key::Character(ref ch) = event.logical_key {
                    match ch.as_str() {
                        "=" | "+" => {
                            self.viewport.zoom_at(cursor_x, timeline_x, 1.2);
                            self.request_redraw();
                        }
                        "-" => {
                            self.viewport.zoom_at(cursor_x, timeline_x, 1.0 / 1.2);
                            self.request_redraw();
                        }
                        "0" => {
                            self.viewport.reset();
                            self.request_redraw();
                        }
                        _ => {}
                    }
                }
            }

            WindowEvent::RedrawRequested => {
                if let Some(gpu) = self.gpu.as_mut() {
                    gpu.render(&self.arrangement, &self.viewport, &mut self.interaction);
                }
            }

            _ => {}
        }
    }
}

fn main() {
    let event_loop = EventLoop::new().unwrap();
    let mut app = App::new();
    event_loop.run_app(&mut app).unwrap();
}

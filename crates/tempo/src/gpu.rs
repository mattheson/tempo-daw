//! Cross-platform `wgpu` surface and frame rendering for Tempo.
//!
//! # Responsibilities & Boundaries
//! Owns the `wgpu` surface, device, queue, and swapchain configuration. Core rendering and
//! pipelines are 100% platform-agnostic; only the thin surface-creation wrapper (e.g.
//! [`GpuState::from_metal_layer`] on macOS) is OS-specific.
//!
//! # Thread Contract
//! **Main thread only.** Surface creation, configuration, acquisition, and presentation must run
//! on the platform UI main thread.

#[cfg(target_os = "macos")]
use std::ffi::c_void;

use bytemuck::{Pod, Zeroable};

use crate::quad::{QuadInstance, QuadPipeline};
use crate::theme::Theme;
use crate::util::block_on;

/// Per-frame viewport uniforms bound at `@group(0) @binding(0)` (16-byte aligned).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct FrameUniforms {
    logical_size: [f32; 2],
    scale_factor: f32,
    _pad: f32,
}

/// Result of attempting to acquire and present a surface frame in [`GpuState::render`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderOutcome {
    /// Frame was rendered and queued for presentation.
    Presented,
    /// Swapchain had no drawable because the window is occluded (pause redraws until visible).
    Occluded,
    /// Surface timed out or was reconfigured after going outdated/lost; schedule another redraw.
    Retry,
}

/// Live `wgpu` renderer targeting a native platform surface.
pub struct GpuState {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    scale_factor: f32,
    device: wgpu::Device,
    queue: wgpu::Queue,
    uniform_buf: wgpu::Buffer,
    quads: QuadPipeline,
}

impl GpuState {
    /// Initialize `wgpu` on an existing `CAMetalLayer` with physical size `(width, height)` in pixels
    /// and HiDPI `scale_factor` (`physical_px / logical_pt`, clamped `>= 1.0`).
    ///
    /// # Safety
    /// - `layer` must be a non-null pointer to an initialized `CAMetalLayer`.
    /// - That `CAMetalLayer` must outlive the returned [`GpuState`].
    /// - Must be called on the macOS main thread.
    #[cfg(target_os = "macos")]
    pub unsafe fn from_metal_layer(
        layer: *mut c_void,
        width: u32,
        height: u32,
        scale_factor: f32,
    ) -> Self {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());

        // SAFETY: Caller guarantees `layer` is a valid `CAMetalLayer` that outlives `Self` on the
        // main thread.
        let surface = unsafe {
            instance
                .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(layer))
                .expect("create wgpu surface")
        };

        Self::from_surface(instance, surface, width, height, scale_factor)
    }

    /// Initialize adapter, device, queue, and sRGB swapchain on an already-created `wgpu::Surface`.
    fn from_surface(
        instance: wgpu::Instance,
        surface: wgpu::Surface<'static>,
        width: u32,
        height: u32,
        scale_factor: f32,
    ) -> Self {
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            ..Default::default()
        }))
        .expect("find GPU adapter");

        let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("tempo"),
            required_limits: adapter.limits(),
            ..Default::default()
        }))
        .expect("create GPU device");

        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(wgpu::TextureFormat::is_srgb)
            .expect("surface supports an sRGB format");

        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: width.max(1),
            height: height.max(1),
            present_mode: wgpu::PresentMode::AutoVsync,
            desired_maximum_frame_latency: 2,
            alpha_mode: wgpu::CompositeAlphaMode::Opaque,
            view_formats: vec![],
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(&device, &config);

        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frame_uniforms"),
            size: std::mem::size_of::<FrameUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let quads = QuadPipeline::new(&device, format, &uniform_buf);

        Self {
            surface,
            config,
            scale_factor: scale_factor.max(1.0),
            device,
            queue,
            uniform_buf,
            quads,
        }
    }

    /// Acquire the next swapchain texture, clear it, draw `quads`, and queue presentation.
    pub fn render(&mut self, quads: &[QuadInstance]) -> RenderOutcome {
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame)
            | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.device, &self.config);
                return RenderOutcome::Retry;
            }
            wgpu::CurrentSurfaceTexture::Occluded => {
                return RenderOutcome::Occluded;
            }
            wgpu::CurrentSurfaceTexture::Timeout => {
                return RenderOutcome::Retry;
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                panic!("wgpu surface validation error");
            }
        };

        // Derive logical size from the acquired texture so uniforms always match the render target.
        let uniforms = FrameUniforms {
            logical_size: [
                (frame.texture.width() as f32 / self.scale_factor).max(1.0),
                (frame.texture.height() as f32 / self.scale_factor).max(1.0),
            ],
            scale_factor: self.scale_factor,
            _pad: 0.0,
        };
        self.queue
            .write_buffer(&self.uniform_buf, 0, bytemuck::bytes_of(&uniforms));
        self.quads
            .upload(&self.device, &self.queue, &self.uniform_buf, quads);

        let view = frame.texture.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("main_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(Theme::WELL.opaque().into()),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            self.quads.draw(&mut pass, quads.len() as u32);
        }
        self.queue.submit([encoder.finish()]);
        self.queue.present(frame);
        RenderOutcome::Presented
    }

    /// Update physical pixel dimensions and HiDPI `scale_factor`, reconfiguring the surface if changed.
    pub fn resize(&mut self, width: u32, height: u32, scale_factor: f32) -> bool {
        let width = width.max(1);
        let height = height.max(1);
        let scale_factor = scale_factor.max(1.0);

        if width == self.config.width
            && height == self.config.height
            && (scale_factor - self.scale_factor).abs() < f32::EPSILON
        {
            return false;
        }

        self.config.width = width;
        self.config.height = height;
        self.scale_factor = scale_factor;

        self.surface.configure(&self.device, &self.config);

        true
    }
}

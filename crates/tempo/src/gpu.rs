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

use crate::util::block_on;

// Linear-light clear color (dark blue for early visual verification).
const CLEAR_COLOR: wgpu::Color = wgpu::Color {
    r: 0.05,
    g: 0.12,
    b: 0.25,
    a: 1.0,
};

/// Live `wgpu` renderer targeting a native platform surface.
pub struct GpuState {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    device: wgpu::Device,
    queue: wgpu::Queue,
}

impl GpuState {
    /// Initialize `wgpu` on an existing `CAMetalLayer` with physical size `(width, height)` in pixels.
    ///
    /// # Safety
    /// - `layer` must be a non-null pointer to an initialized `CAMetalLayer`.
    /// - That `CAMetalLayer` must outlive the returned [`GpuState`].
    /// - Must be called on the macOS main thread.
    #[cfg(target_os = "macos")]
    pub unsafe fn from_metal_layer(layer: *mut c_void, width: u32, height: u32) -> Self {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());

        // SAFETY: Caller guarantees `layer` is a valid `CAMetalLayer` that outlives `Self` on the
        // main thread.
        let surface = unsafe {
            instance
                .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(layer))
                .expect("create wgpu surface")
        };

        Self::from_surface(instance, surface, width, height)
    }

    /// Initialize adapter, device, queue, and sRGB swapchain on an already-created `wgpu::Surface`.
    fn from_surface(
        instance: wgpu::Instance,
        surface: wgpu::Surface<'static>,
        width: u32,
        height: u32,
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

        Self {
            surface,
            config,
            device,
            queue,
        }
    }

    /// Acquire the next swapchain texture, clear it, and queue presentation.
    pub fn render(&mut self) {
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame)
            | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.device, &self.config);
                match self.surface.get_current_texture() {
                    wgpu::CurrentSurfaceTexture::Success(frame)
                    | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
                    wgpu::CurrentSurfaceTexture::Validation => {
                        panic!("wgpu surface validation error");
                    }
                    _ => return,
                }
            }
            wgpu::CurrentSurfaceTexture::Occluded | wgpu::CurrentSurfaceTexture::Timeout => return,
            wgpu::CurrentSurfaceTexture::Validation => {
                panic!("wgpu surface validation error");
            }
        };

        let view = frame.texture.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("clear_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(CLEAR_COLOR),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
        }
        self.queue.submit([encoder.finish()]);
        self.queue.present(frame);
    }

    pub fn resize(&mut self, width: u32, height: u32) -> bool {
        let width = width.max(1);
        let height = height.max(1);

        if width == self.config.width && height == self.config.height {
            return false;
        }

        self.config.width = width;
        self.config.height = height;

        self.surface.configure(&self.device, &self.config);

        true
    }
}

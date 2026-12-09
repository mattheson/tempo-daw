//! Cross-platform `wgpu` surface, uniform management, and [`Scene`] frame execution.
//!
//! # Responsibilities & Boundaries
//! Owns the `wgpu` surface, device, queue, shared [`FrameUniforms`] buffer (`@group(0)`), and
//! [`Scene`]. Provides [`GpuSlot`], [`StorageBuffer`], and [`create_alpha_pipeline`] helpers for
//! render layers without depending on UI or application state.
//!
//! # Thread Contract
//! **Main thread only.** Surface creation, configuration, acquisition, and presentation must run
//! on the platform UI main thread.

#[cfg(target_os = "macos")]
use std::ffi::c_void;
use std::marker::PhantomData;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use bytemuck::{Pod, Zeroable};

use crate::color::Color;
use crate::geom::Vec2;
use crate::scene::{GpuInitCx, Scene};
use crate::util::block_on;

/// Per-frame viewport uniforms bound at `@group(0) @binding(0)` (16-byte aligned).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct FrameUniforms {
    logical_size: [f32; 2],
    scale_factor: f32,
    _pad: f32,
}

/// Result of attempting to acquire and present a surface frame in [`GpuState::render_frame`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderOutcome {
    /// Frame was rendered and queued for presentation.
    Presented,
    /// Swapchain had no drawable because the window is occluded (pause redraws until visible).
    Occluded,
    /// Surface timed out or went outdated and was scheduled for reconfiguration; retry redraw.
    Retry,
    /// Surface or device was lost; the platform host must recreate [`GpuState`] from the native layer.
    Lost,
}

/// Live `wgpu` renderer targeting a native platform surface and executing a [`Scene`].
pub struct GpuState {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    needs_configure: bool,
    scale_factor: f32,
    device: wgpu::Device,
    device_lost: Arc<AtomicBool>,
    queue: wgpu::Queue,
    uniform_buf: wgpu::Buffer,
    frame_bg: wgpu::BindGroup,
    clear_color: wgpu::Color,
    scene: Scene,
}

impl GpuState {
    /// Initialize `wgpu` on an existing `CAMetalLayer` with physical size `(width, height)` in pixels,
    /// HiDPI `scale_factor` (`physical_px / logical_pt`, clamped `>= 1.0`), and linear `clear_color`.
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
        clear_color: Color,
    ) -> Self {
        // SAFETY: Same safety contract forwarded from caller.
        unsafe { Self::try_from_metal_layer(layer, width, height, scale_factor, clear_color) }
            .unwrap_or_else(|e| panic!("{e}"))
    }

    /// Fallible counterpart to [`GpuState::from_metal_layer`] for surface/device recovery.
    ///
    /// # Safety
    /// Same requirements as [`GpuState::from_metal_layer`].
    #[cfg(target_os = "macos")]
    pub unsafe fn try_from_metal_layer(
        layer: *mut c_void,
        width: u32,
        height: u32,
        scale_factor: f32,
        clear_color: Color,
    ) -> Result<Self, String> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());

        // SAFETY: Caller guarantees `layer` is a valid `CAMetalLayer` that outlives `Self` on the
        // main thread.
        let surface = unsafe {
            instance
                .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(layer))
                .map_err(|e| format!("create wgpu surface: {e}"))?
        };

        Self::from_surface(instance, surface, width, height, scale_factor, clear_color)
    }

    /// Initialize adapter, device, queue, sRGB swapchain, and shared uniform buffer on `surface`.
    fn from_surface(
        instance: wgpu::Instance,
        surface: wgpu::Surface<'static>,
        width: u32,
        height: u32,
        scale_factor: f32,
        clear_color: Color,
    ) -> Result<Self, String> {
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            ..Default::default()
        }))
        .map_err(|e| format!("find GPU adapter: {e}"))?;

        let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("tempo"),
            required_limits: adapter.limits(),
            ..Default::default()
        }))
        .map_err(|e| format!("create GPU device: {e}"))?;

        let device_lost = Arc::new(AtomicBool::new(false));
        {
            let flag = Arc::clone(&device_lost);
            device.set_device_lost_callback(move |reason, _msg| {
                if reason != wgpu::DeviceLostReason::Destroyed {
                    flag.store(true, Ordering::Release);
                }
            });
        }

        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(wgpu::TextureFormat::is_srgb)
            .ok_or_else(|| "surface does not support an sRGB format".to_string())?;

        let max_dim = device.limits().max_texture_dimension_2d.max(1);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: width.clamp(1, max_dim),
            height: height.clamp(1, max_dim),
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

        let frame_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("frame_bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let frame_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("frame_bg"),
            layout: &frame_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buf.as_entire_binding(),
            }],
        });

        let scene = {
            let cx = GpuInitCx {
                device: &device,
                surface_format: config.format,
                frame_bgl: &frame_bgl,
            };
            Scene::new(&cx)
        };

        Ok(Self {
            surface,
            config,
            needs_configure: false,
            scale_factor: scale_factor.max(1.0),
            device,
            device_lost,
            queue,
            uniform_buf,
            frame_bg,
            clear_color: clear_color.into(),
            scene,
        })
    }

    /// Maximum supported 2D swapchain dimension in physical pixels for the active GPU device.
    pub fn max_texture_dim(&self) -> u32 {
        self.device.limits().max_texture_dimension_2d.max(1)
    }

    /// Acquire the next swapchain texture, let `draw` populate [`Scene`], upload all layers,
    /// replay draw runs in painter's order, and queue presentation.
    pub fn render_frame(
        &mut self,
        draw: impl FnOnce(Vec2, f32, &mut Scene),
    ) -> RenderOutcome {
        if self.device_lost.load(Ordering::Acquire) {
            return RenderOutcome::Lost;
        }
        if self.needs_configure {
            self.surface.configure(&self.device, &self.config);
            self.needs_configure = false;
        }

        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame)
            | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            wgpu::CurrentSurfaceTexture::Outdated => {
                self.needs_configure = true;
                return RenderOutcome::Retry;
            }
            wgpu::CurrentSurfaceTexture::Lost => {
                return RenderOutcome::Lost;
            }
            wgpu::CurrentSurfaceTexture::Occluded => {
                return RenderOutcome::Occluded;
            }
            wgpu::CurrentSurfaceTexture::Timeout => {
                return RenderOutcome::Retry;
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                // Acquiring from an already-lost device in `wgpu` 30 reports `Validation` while
                // signaling loss through the device-lost callback.
                if self.device_lost.load(Ordering::Acquire) {
                    return RenderOutcome::Lost;
                }
                panic!("wgpu surface validation error");
            }
        };

        // Derive logical size from the acquired texture so uniforms and layout always match the target.
        let logical_size = Vec2::new(
            (frame.texture.width() as f32 / self.scale_factor).max(1.0),
            (frame.texture.height() as f32 / self.scale_factor).max(1.0),
        );
        self.scene.clear();
        draw(logical_size, self.scale_factor, &mut self.scene);

        let uniforms = FrameUniforms {
            logical_size: logical_size.to_array(),
            scale_factor: self.scale_factor,
            _pad: 0.0,
        };
        self.queue
            .write_buffer(&self.uniform_buf, 0, bytemuck::bytes_of(&uniforms));
        self.scene.upload_all(&self.device, &self.queue);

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
                        load: wgpu::LoadOp::Clear(self.clear_color),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &self.frame_bg, &[]);
            self.scene.replay(&mut pass);
        }
        self.queue.submit([encoder.finish()]);
        self.queue.present(frame);
        RenderOutcome::Presented
    }

    /// Record updated physical pixel dimensions (clamped to device limits) and HiDPI
    /// `scale_factor`, deferring `Surface::configure` until the next [`GpuState::render_frame`].
    pub fn resize(&mut self, width: u32, height: u32, scale_factor: f32) -> bool {
        let max_dim = self.device.limits().max_texture_dimension_2d.max(1);
        let width = width.clamp(1, max_dim);
        let height = height.clamp(1, max_dim);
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
        self.needs_configure = true;

        true
    }
}

/// Holds live GPU resources unconditionally in normal builds and as `Option<T>` only under
/// `#[cfg(test)]` so headless unit tests can instantiate render layers without a `wgpu::Device`.
pub struct GpuSlot<T> {
    #[cfg(not(test))]
    inner: T,
    #[cfg(test)]
    inner: Option<T>,
}

impl<T> GpuSlot<T> {
    pub fn new(inner: T) -> Self {
        Self {
            #[cfg(not(test))]
            inner,
            #[cfg(test)]
            inner: Some(inner),
        }
    }

    #[cfg(test)]
    pub fn headless() -> Self {
        Self { inner: None }
    }

    #[inline]
    pub fn as_ref(&self) -> Option<&T> {
        #[cfg(not(test))]
        {
            Some(&self.inner)
        }
        #[cfg(test)]
        {
            self.inner.as_ref()
        }
    }

    #[inline]
    pub fn as_mut(&mut self) -> Option<&mut T> {
        #[cfg(not(test))]
        {
            Some(&mut self.inner)
        }
        #[cfg(test)]
        {
            self.inner.as_mut()
        }
    }
}

/// Growable GPU read-only storage buffer for vertex-pulled instanced render layers.
pub struct StorageBuffer<T: Pod> {
    label: &'static str,
    buffer: wgpu::Buffer,
    cap: usize,
    _marker: PhantomData<T>,
}

impl<T: Pod> StorageBuffer<T> {
    /// Allocate an initial storage buffer with capacity for `initial_cap` elements (clamped `>= 1`).
    pub fn new(device: &wgpu::Device, label: &'static str, initial_cap: usize) -> Self {
        let cap = initial_cap.max(1);
        let buffer = create_storage_buffer::<T>(device, label, cap);
        Self {
            label,
            buffer,
            cap,
            _marker: PhantomData,
        }
    }

    pub fn buffer(&self) -> &wgpu::Buffer {
        &self.buffer
    }

    /// Upload `data` to the GPU, growing capacity to the next power of two if needed.
    ///
    /// Returns `true` if the underlying [`wgpu::Buffer`] was reallocated so callers know to rebuild
    /// any `@group(1)` bind group referencing it.
    pub fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, data: &[T]) -> bool {
        if data.is_empty() {
            return false;
        }
        let mut reallocated = false;
        if data.len() > self.cap {
            self.cap = data.len().next_power_of_two();
            self.buffer = create_storage_buffer::<T>(device, self.label, self.cap);
            reallocated = true;
        }
        queue.write_buffer(&self.buffer, 0, bytemuck::cast_slice(data));
        reallocated
    }
}

fn create_storage_buffer<T: Pod>(device: &wgpu::Device, label: &str, cap: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: (cap * std::mem::size_of::<T>()) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// Build a vertex-pulled alpha-blended 2D render pipeline using `@group(0)` frame uniforms and
/// `@group(1)` `layer_bgl`, with entry points `vs_main` and `fs_main`.
pub fn create_alpha_pipeline(
    cx: &GpuInitCx<'_>,
    label: &str,
    wgsl_src: &str,
    layer_bgl: &wgpu::BindGroupLayout,
) -> wgpu::RenderPipeline {
    let shader = cx
        .device
        .create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(label),
            source: wgpu::ShaderSource::Wgsl(wgsl_src.into()),
        });

    let layout = cx
        .device
        .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some(label),
            bind_group_layouts: &[Some(cx.frame_bgl), Some(layer_bgl)],
            immediate_size: 0,
        });

    cx.device
        .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                // Vertex positions are pulled from `@group(1)` storage buffers via `vertex_index` + `instance_index`.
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
        })
}

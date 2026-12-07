use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use tempo_model::{AudioAssetId, AudioData};

use crate::gpu::InstanceBuffer;
use crate::quad::{ClipRect, Color};

const MIP_SHADER_SRC: &str = include_str!("shaders/waveform_mip.wgsl");
const WAVEFORM_SHADER_SRC: &str = include_str!("shaders/waveform.wgsl");

const MIP_STRIDES: [u32; 5] = [16, 64, 256, 1024, 4096];
const MAX_WG_PER_DIM: u32 = 65_535;

/// GPU waveform instance matching `WaveformInstance` in `shaders/waveform.wgsl` (64 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct WaveformInstance {
    pub bounds: [f32; 4],
    pub color: [f32; 4],
    pub clip_rect: [f32; 4],
    pub start_sample_int: u32,
    pub start_sample_frac: f32,
    pub samples_per_logical_px: f32,
    pub gain: f32,
}

/// CPU-side list of waveform instances collected in painter's order.
#[derive(Default)]
pub struct WaveformBatch {
    instances: Vec<WaveformInstance>,
    assets: Vec<(AudioAssetId, Arc<AudioData>)>,
}

impl WaveformBatch {
    pub fn clear(&mut self) {
        self.instances.clear();
        self.assets.clear();
    }

    #[allow(clippy::too_many_arguments)]
    pub fn push(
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
    ) -> Option<u32> {
        if w <= 0.0 || h <= 0.0 {
            return None;
        }
        let clamped = start_sample.max(0.0);
        let start_sample_int = clamped.floor().min(u32::MAX as f64) as u32;
        let start_sample_frac = (clamped - start_sample_int as f64) as f32;

        let idx = self.instances.len() as u32;
        self.instances.push(WaveformInstance {
            bounds: [x, y, w, h],
            color: color.to_array(),
            clip_rect: clip.to_array(),
            start_sample_int,
            start_sample_frac,
            samples_per_logical_px,
            gain,
        });
        if !self.assets.iter().any(|(id, _)| *id == asset_id) {
            self.assets.push((asset_id, asset));
        }
        Some(idx)
    }

    pub fn instances(&self) -> &[WaveformInstance] {
        &self.instances
    }

    pub fn referenced_assets(&self) -> &[(AudioAssetId, Arc<AudioData>)] {
        &self.assets
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct MipParams {
    src_offset: u32,
    src_len: u32,
    dst_offset: u32,
    dst_len: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct AssetMeta {
    info: [u32; 4],
    levels: [[u32; 4]; 5],
}

/// Ready-to-bind GPU waveform buffers (PCM, 5-level mip pyramid, metadata, and bind group).
pub struct GpuWaveformAsset {
    data_ptr: usize,
    _pcm_buf: wgpu::Buffer,
    _mip_buf: wgpu::Buffer,
    _meta_buf: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

/// Thread-safe (`Clone + Send + Sync`) GPU handle that uploads mono PCM and dispatches the
/// 5-level mipmap compute pyramid, usable directly from background worker threads.
#[derive(Clone)]
pub struct WaveformBuilder {
    device: wgpu::Device,
    queue: wgpu::Queue,
    mip_bgl: wgpu::BindGroupLayout,
    mip0_pipeline: wgpu::ComputePipeline,
    mip_next_pipeline: wgpu::ComputePipeline,
    asset_bgl: wgpu::BindGroupLayout,
}

impl WaveformBuilder {
    fn create_initialized_buffer(
        device: &wgpu::Device,
        label: &'static str,
        usage: wgpu::BufferUsages,
        bytes: &[u8],
    ) -> wgpu::Buffer {
        debug_assert!(bytes.len() % 4 == 0 && !bytes.is_empty());
        let buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: bytes.len() as u64,
            usage,
            mapped_at_creation: true,
        });
        buf.slice(..)
            .get_mapped_range_mut()
            .expect("mapped_at_creation buffer is mapped")
            .copy_from_slice(bytes);
        buf.unmap();
        buf
    }

    /// Upload Level-0 mono PCM and build its 5-level `(min, max, mean_sq, count)` mipmap pyramid on the GPU.
    // TODO: Stream long stems through a reusable 64 MiB GPU staging buffer to build a persistent
    // mipmap pyramid without keeping full Level-0 PCM resident in VRAM (upload only the visible
    // raw-PCM window on demand when zoomed in below 32 spp).
    pub fn build(&self, data: &Arc<AudioData>) -> GpuWaveformAsset {
        let data_ptr = Arc::as_ptr(data) as usize;
        let limits = self.device.limits();
        let max_bytes =
            (limits.max_storage_buffer_binding_size as u64).min(limits.max_buffer_size) as usize;
        let max_pcm_samples = (max_bytes / 4).max(1);
        let fallback_zero = [0.0f32];
        let pcm_slice: &[f32] = if data.mono_mix.is_empty() {
            &fallback_zero
        } else {
            if data.mono_mix.len() > max_pcm_samples {
                eprintln!(
                    "waveform truncated at {} samples (GPU storage buffer limit); {} total samples",
                    max_pcm_samples,
                    data.mono_mix.len()
                );
            }
            &data.mono_mix[..data.mono_mix.len().min(max_pcm_samples)]
        };
        let pcm_len = pcm_slice.len() as u32;

        let pcm_buf = Self::create_initialized_buffer(
            &self.device,
            "waveform_pcm",
            wgpu::BufferUsages::STORAGE,
            bytemuck::cast_slice(pcm_slice),
        );

        let mut levels = [[0u32; 4]; 5];
        let mut total_mip_entries = 0u32;
        for (k, &stride) in MIP_STRIDES.iter().enumerate() {
            let len = pcm_len.div_ceil(stride).max(1);
            levels[k] = [total_mip_entries, len, stride, 0];
            total_mip_entries += len;
        }

        let mip_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("waveform_mip"),
            size: (total_mip_entries as u64) * 16,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });

        let meta = AssetMeta {
            info: [pcm_len, 0, 0, 0],
            levels,
        };
        let meta_buf = Self::create_initialized_buffer(
            &self.device,
            "waveform_asset_meta",
            wgpu::BufferUsages::UNIFORM,
            bytemuck::bytes_of(&meta),
        );

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("waveform_mip_encoder"),
            });

        for k in 0..5 {
            let (src_offset, src_len) = if k == 0 {
                (0, pcm_len)
            } else {
                (levels[k - 1][0], levels[k - 1][1])
            };
            let dst_offset = levels[k][0];
            let dst_len = levels[k][1];

            let params = MipParams {
                src_offset,
                src_len,
                dst_offset,
                dst_len,
            };
            let param_buf = Self::create_initialized_buffer(
                &self.device,
                "waveform_mip_params",
                wgpu::BufferUsages::UNIFORM,
                bytemuck::bytes_of(&params),
            );

            let bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("waveform_mip_bg"),
                layout: &self.mip_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: param_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: pcm_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: mip_buf.as_entire_binding(),
                    },
                ],
            });

            // 2D workgroup dispatch stays within the 65,535 per-dimension limit for long stems.
            let total_wg = dst_len.div_ceil(64);
            let wg_x = total_wg.min(MAX_WG_PER_DIM);
            let wg_y = total_wg.div_ceil(wg_x);

            {
                let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("waveform_mip_pass"),
                    timestamp_writes: None,
                });
                cpass.set_pipeline(if k == 0 {
                    &self.mip0_pipeline
                } else {
                    &self.mip_next_pipeline
                });
                cpass.set_bind_group(0, &bg, &[]);
                cpass.dispatch_workgroups(wg_x, wg_y, 1);
            }
        }

        self.queue.submit([encoder.finish()]);

        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("waveform_asset_bg"),
            layout: &self.asset_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: meta_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: pcm_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: mip_buf.as_entire_binding(),
                },
            ],
        });

        GpuWaveformAsset {
            data_ptr,
            _pcm_buf: pcm_buf,
            _mip_buf: mip_buf,
            _meta_buf: meta_buf,
            bind_group,
        }
    }
}

pub struct WaveformPipeline {
    builder: WaveformBuilder,
    render_pipeline: wgpu::RenderPipeline,
    global_bgl: wgpu::BindGroupLayout,
    instances: InstanceBuffer<WaveformInstance>,
    global_bg: wgpu::BindGroup,

    assets: HashMap<AudioAssetId, GpuWaveformAsset>,
}

impl WaveformPipeline {
    const INITIAL_CAPACITY: usize = 256;

    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target_format: wgpu::TextureFormat,
        uniform_buf: &wgpu::Buffer,
    ) -> Self {
        let mip_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("waveform_mip_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let mip_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("waveform_mip_shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(MIP_SHADER_SRC)),
        });
        let mip_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("waveform_mip_pl"),
            bind_group_layouts: &[Some(&mip_bgl)],
            immediate_size: 0,
        });
        let mip0_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("waveform_mip0_pipeline"),
            layout: Some(&mip_pl),
            module: &mip_shader,
            entry_point: Some("reduce_pcm_to_mip0"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });
        let mip_next_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("waveform_mip_next_pipeline"),
            layout: Some(&mip_pl),
            module: &mip_shader,
            entry_point: Some("reduce_mip_to_mip"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });

        let instances = InstanceBuffer::new(device, "waveform_instances", Self::INITIAL_CAPACITY);

        let global_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("waveform_global_bgl"),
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

        let asset_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("waveform_asset_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let global_bg =
            Self::create_global_bind_group(device, &global_bgl, uniform_buf, instances.buffer());

        let render_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("waveform_render_shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(WAVEFORM_SHADER_SRC)),
        });
        let render_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("waveform_render_pl"),
            bind_group_layouts: &[Some(&global_bgl), Some(&asset_bgl)],
            immediate_size: 0,
        });

        let render_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("waveform_render_pipeline"),
            layout: Some(&render_pl),
            vertex: wgpu::VertexState {
                module: &render_shader,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &render_shader,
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

        let builder = WaveformBuilder {
            device: device.clone(),
            queue: queue.clone(),
            mip_bgl,
            mip0_pipeline,
            mip_next_pipeline,
            asset_bgl,
        };

        Self {
            builder,
            render_pipeline,
            global_bgl,
            instances,
            global_bg,
            assets: HashMap::new(),
        }
    }

    pub fn builder(&self) -> WaveformBuilder {
        self.builder.clone()
    }

    /// Register a prebuilt GPU waveform asset produced on a background worker thread.
    pub fn insert_asset(&mut self, asset_id: AudioAssetId, asset: GpuWaveformAsset) {
        self.assets.insert(asset_id, asset);
    }

    fn create_global_bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        uniform_buf: &wgpu::Buffer,
        instance_buf: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("waveform_global_bg"),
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

    /// Evict GPU buffers for assets no longer present in the project.
    pub fn retain_assets(&mut self, keep: impl Fn(AudioAssetId) -> bool) {
        self.assets.retain(|&id, _| keep(id));
    }

    /// Ensure GPU buffers exist for `asset_id`, building lazily on first draw when not prebuilt.
    fn ensure_asset(&mut self, asset_id: AudioAssetId, data: &Arc<AudioData>) {
        let data_ptr = Arc::as_ptr(data) as usize;
        if self
            .assets
            .get(&asset_id)
            .is_some_and(|cached| cached.data_ptr == data_ptr)
        {
            return;
        }
        let asset = self.builder.build(data);
        self.assets.insert(asset_id, asset);
    }

    pub fn upload_batch(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        uniform_buf: &wgpu::Buffer,
        batch: &WaveformBatch,
    ) {
        if batch.instances().is_empty() {
            return;
        }

        for (id, data) in batch.referenced_assets() {
            self.ensure_asset(*id, data);
        }

        if self.instances.upload(device, queue, batch.instances()) {
            self.global_bg = Self::create_global_bind_group(
                device,
                &self.global_bgl,
                uniform_buf,
                self.instances.buffer(),
            );
        }
    }

    pub fn draw_range<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        asset_id: AudioAssetId,
        range: Range<u32>,
    ) {
        if range.is_empty() {
            return;
        }
        if let Some(asset) = self.assets.get(&asset_id) {
            pass.set_pipeline(&self.render_pipeline);
            pass.set_bind_group(0, &self.global_bg, &[]);
            pass.set_bind_group(1, &asset.bind_group, &[]);
            pass.draw(0..6, range);
        }
    }
}

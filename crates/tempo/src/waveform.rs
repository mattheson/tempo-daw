use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use tempo_model::{AudioAssetId, AudioData};

use crate::quad::{ClipRect, Color};

const MIP_SHADER_SRC: &str = include_str!("shaders/waveform_mip.wgsl");
const WAVEFORM_SHADER_SRC: &str = include_str!("shaders/waveform.wgsl");

const MIP_STRIDES: [u32; 5] = [16, 64, 256, 1024, 4096];

/// GPU waveform instance matching `WaveformInstance` in `shaders/waveform.wgsl` (64 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct WaveformInstance {
    pub bounds: [f32; 4],
    pub color: [f32; 4],
    pub clip_rect: [f32; 4],
    pub params: [f32; 4],
}

impl WaveformInstance {
    pub const SIZE_BYTES: usize = 64;

    fn write_bytes(&self, out: &mut Vec<u8>) {
        for lane in [self.bounds, self.color, self.clip_rect, self.params] {
            for f in lane {
                out.extend_from_slice(&f.to_ne_bytes());
            }
        }
    }
}

/// CPU-side list of waveform draws collected during paint, paired with their audio asset data.
#[derive(Default)]
pub struct WaveformBatch {
    entries: Vec<(AudioAssetId, Arc<AudioData>, WaveformInstance)>,
    bytes: Vec<u8>,
}

impl WaveformBatch {
    pub fn clear(&mut self) {
        self.entries.clear();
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
        start_sample: f32,
        samples_per_logical_px: f32,
        gain: f32,
    ) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        self.entries.push((
            asset_id,
            asset,
            WaveformInstance {
                bounds: [x, y, w, h],
                color: color.to_array(),
                clip_rect: clip.to_array(),
                params: [start_sample, samples_per_logical_px, gain, 0.0],
            },
        ));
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

struct MipParams {
    src_offset: u32,
    src_len: u32,
    dst_offset: u32,
    dst_len: u32,
}

impl MipParams {
    fn to_bytes(&self) -> [u8; 16] {
        let mut out = [0u8; 16];
        out[0..4].copy_from_slice(&self.src_offset.to_ne_bytes());
        out[4..8].copy_from_slice(&self.src_len.to_ne_bytes());
        out[8..12].copy_from_slice(&self.dst_offset.to_ne_bytes());
        out[12..16].copy_from_slice(&self.dst_len.to_ne_bytes());
        out
    }
}

struct GpuWaveformAsset {
    _pcm_buf: wgpu::Buffer,
    _mip_buf: wgpu::Buffer,
    _meta_buf: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

pub struct WaveformDrawRun {
    pub asset_id: AudioAssetId,
    pub range: Range<u32>,
}

pub struct WaveformPipeline {
    mip_bgl: wgpu::BindGroupLayout,
    mip0_pipeline: wgpu::ComputePipeline,
    mip_next_pipeline: wgpu::ComputePipeline,

    render_pipeline: wgpu::RenderPipeline,
    global_bgl: wgpu::BindGroupLayout,
    asset_bgl: wgpu::BindGroupLayout,
    uniform_buf: wgpu::Buffer,
    instance_buf: wgpu::Buffer,
    instance_capacity: usize,
    global_bg: wgpu::BindGroup,

    assets: HashMap<AudioAssetId, GpuWaveformAsset>,
}

impl WaveformPipeline {
    const INITIAL_CAPACITY: usize = 256;

    pub fn new(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        // Compute mipmap pipeline.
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

        // Render pipeline: group 0 = per-frame uniforms + instances, group 1 = per-asset buffers.
        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("waveform_uniforms"),
            size: std::mem::size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let instance_capacity = Self::INITIAL_CAPACITY;
        let instance_buf = Self::create_instance_buffer(device, instance_capacity);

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
            Self::create_global_bind_group(device, &global_bgl, &uniform_buf, &instance_buf);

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

        Self {
            mip_bgl,
            mip0_pipeline,
            mip_next_pipeline,
            render_pipeline,
            global_bgl,
            asset_bgl,
            uniform_buf,
            instance_buf,
            instance_capacity,
            global_bg,
            assets: HashMap::new(),
        }
    }

    fn create_instance_buffer(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("waveform_instances"),
            size: (capacity * WaveformInstance::SIZE_BYTES) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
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

    pub fn upload_uniforms(&self, queue: &wgpu::Queue, logical_w: f32, logical_h: f32, scale: f32) {
        let uniforms = Uniforms {
            logical_size: [logical_w.max(1.0), logical_h.max(1.0)],
            scale_factor: scale.max(1.0),
            _pad: 0.0,
        };
        queue.write_buffer(&self.uniform_buf, 0, &uniforms.to_bytes());
    }

    /// Upload Level-0 PCM and build its 5-level (min, max) mipmap pyramid on the GPU once per asset.
    fn ensure_asset(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        asset_id: AudioAssetId,
        data: &AudioData,
    ) {
        if self.assets.contains_key(&asset_id) {
            return;
        }

        let pcm_len = data.mono_mix.len().max(1) as u32;
        let mut pcm_bytes = Vec::with_capacity(pcm_len as usize * 4);
        if data.mono_mix.is_empty() {
            pcm_bytes.extend_from_slice(&0.0f32.to_ne_bytes());
        } else {
            for &s in &data.mono_mix {
                pcm_bytes.extend_from_slice(&s.to_ne_bytes());
            }
        }

        let pcm_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("waveform_pcm"),
            size: pcm_bytes.len() as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&pcm_buf, 0, &pcm_bytes);

        // Compute packed offsets and lengths for mip levels 0..5 (strides 16..4096).
        let mut levels = [[0u32; 4]; 5];
        let mut total_mip_entries = 0u32;
        for (k, &stride) in MIP_STRIDES.iter().enumerate() {
            let len = pcm_len.div_ceil(stride).max(1);
            levels[k] = [total_mip_entries, len, stride, 0];
            total_mip_entries += len;
        }

        let mip_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("waveform_mip"),
            size: (total_mip_entries as u64) * 8, // vec2<f32> = 8 bytes
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });

        // Pack AssetMeta uniform (96 bytes: info vec4<u32> + 5 level vec4<u32>s).
        let mut meta_bytes = Vec::with_capacity(96);
        for v in [pcm_len, 0, 0, 0] {
            meta_bytes.extend_from_slice(&v.to_ne_bytes());
        }
        for lv in &levels {
            for v in lv {
                meta_bytes.extend_from_slice(&v.to_ne_bytes());
            }
        }
        let meta_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("waveform_asset_meta"),
            size: 96,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&meta_buf, 0, &meta_bytes);

        // Dispatch 5 sequential compute passes in one encoder (automatic GPU barriers between passes).
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("waveform_mip_encoder"),
        });

        let mut param_bufs = Vec::with_capacity(5);
        for k in 0..5 {
            let (src_offset, src_len) = if k == 0 {
                (0, pcm_len)
            } else {
                (levels[k - 1][0], levels[k - 1][1])
            };
            let dst_offset = levels[k][0];
            let dst_len = levels[k][1];

            let param_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("waveform_mip_params"),
                size: 16,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(
                &param_buf,
                0,
                &MipParams {
                    src_offset,
                    src_len,
                    dst_offset,
                    dst_len,
                }
                .to_bytes(),
            );

            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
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
                cpass.dispatch_workgroups(dst_len.div_ceil(64), 1, 1);
            }

            param_bufs.push(param_buf);
        }

        queue.submit([encoder.finish()]);

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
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

        self.assets.insert(
            asset_id,
            GpuWaveformAsset {
                _pcm_buf: pcm_buf,
                _mip_buf: mip_buf,
                _meta_buf: meta_buf,
                bind_group,
            },
        );
    }

    /// Ensure all referenced assets are built on the GPU, group instances by asset, and upload.
    pub fn upload_batch(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        batch: &mut WaveformBatch,
    ) -> Vec<WaveformDrawRun> {
        let count = batch.entries.len();
        if count == 0 {
            return Vec::new();
        }

        // Group instances by asset so clips sharing an audio file render in one instanced call.
        batch.entries.sort_by_key(|(id, _, _)| id.0);

        for (id, data, _) in &batch.entries {
            self.ensure_asset(device, queue, *id, data);
        }

        if count > self.instance_capacity {
            while self.instance_capacity < count {
                self.instance_capacity *= 2;
            }
            self.instance_buf = Self::create_instance_buffer(device, self.instance_capacity);
            self.global_bg = Self::create_global_bind_group(
                device,
                &self.global_bgl,
                &self.uniform_buf,
                &self.instance_buf,
            );
        }

        batch.bytes.clear();
        batch
            .bytes
            .reserve(count * WaveformInstance::SIZE_BYTES);

        let mut runs = Vec::new();
        let mut run_start = 0u32;
        let mut current_asset = batch.entries[0].0;

        for (i, (id, _, inst)) in batch.entries.iter().enumerate() {
            inst.write_bytes(&mut batch.bytes);
            if *id != current_asset {
                runs.push(WaveformDrawRun {
                    asset_id: current_asset,
                    range: run_start..i as u32,
                });
                current_asset = *id;
                run_start = i as u32;
            }
        }
        runs.push(WaveformDrawRun {
            asset_id: current_asset,
            range: run_start..count as u32,
        });

        queue.write_buffer(&self.instance_buf, 0, &batch.bytes);
        runs
    }

    pub fn draw<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>, runs: &[WaveformDrawRun]) {
        if runs.is_empty() {
            return;
        }
        pass.set_pipeline(&self.render_pipeline);
        pass.set_bind_group(0, &self.global_bg, &[]);
        for run in runs {
            if let Some(asset) = self.assets.get(&run.asset_id) {
                pass.set_bind_group(1, &asset.bind_group, &[]);
                pass.draw(0..6, run.range.clone());
            }
        }
    }
}

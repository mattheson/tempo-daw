//! Instanced GPU waveform renderer (`shaders/waveform.wgsl`) combining raw mono PCM (zoomed in)
//! with a CPU-built 5-level `(min, max, mean_sq, count)` [`MipPyramid`] (zoomed out) for
//! alias-free Peak+RMS rendering across all zoom levels.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use tempo_core::{AudioAssetId, AudioData};

use crate::gpu::{InstanceBuffer, create_ui_pipeline};
use crate::quad::{ClipRect, Color};

const WAVEFORM_SHADER_SRC: &str = include_str!("shaders/waveform.wgsl");
// Samples per mip bucket for levels 0..5. The fragment shader picks a level with
// `stride <= spp_phys / 2` so every physical pixel column integrates at least two buckets.
const MIP_STRIDES: [u32; 5] = [16, 64, 256, 1024, 4096];

/// GPU waveform instance matching `WaveformInstance` in `shaders/waveform.wgsl` (64 bytes,
/// 16-byte aligned).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct WaveformInstance {
    /// `[x, y, width, height]` in logical points, top-left origin.
    pub bounds: [f32; 4],
    /// Linear RGBA waveform tint color.
    pub color: [f32; 4],
    /// `[min_x, min_y, max_x, max_y]` clip rectangle in logical points.
    pub clip_rect: [f32; 4],
    /// Integer part of the left-edge sample origin in asset-native samples (split from
    /// [`Self::start_sample_frac`] to avoid `f32` precision loss on long recordings).
    pub start_sample_int: u32,
    /// Sub-sample fractional offset in `[0.0, 1.0)` at the left edge.
    pub start_sample_frac: f32,
    /// Asset-native samples spanned by one logical point (divided by `scale_factor` in-shader).
    pub samples_per_logical_px: f32,
    /// Linear amplitude gain applied before clamping to `±0.95` of half-height.
    pub gain: f32,
}

/// CPU-side list of [`WaveformInstance`]s collected in painter's order alongside the deduplicated
/// [`AudioAssetId`]s referenced in the current frame.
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

    /// Append one waveform quad in logical points, returning its instance index or `None` if
    /// `w <= 0.0` or `h <= 0.0`.
    ///
    /// `start_sample` (asset-native samples, clamped `>= 0.0`) is split into integer and
    /// fractional parts to preserve sub-sample accuracy on long files.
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

/// Uniform metadata at `@group(1) @binding(0)` matching `AssetMeta` in `shaders/waveform.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct AssetMeta {
    /// `[pcm_len, 0, 0, 0]`.
    info: [u32; 4],
    /// Per-level `[offset, len, stride, 0]` descriptors for strides `[16, 64, 256, 1024, 4096]`.
    levels: [[u32; 4]; 5],
}

/// Ready-to-bind GPU waveform buffers (raw mono PCM, 5-level mip pyramid, metadata, and bind group).
struct GpuWaveformAsset {
    data_ptr: usize,
    _pcm_buf: wgpu::Buffer,
    _mip_buf: wgpu::Buffer,
    _meta_buf: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

/// Precomputed 5-level `(min, max, mean_sq, count)` CPU waveform mipmap pyramid.
///
/// Pure CPU data built off the main thread via [`build_mip_pyramid`] and staged onto the GPU
/// through [`WaveformPipeline::upload_asset`].
pub struct MipPyramid {
    /// Number of mono PCM samples covered (`>= 1`; empty inputs become a single `0.0` sample).
    pub pcm_len: usize,
    /// Flattened `(min_peak, max_peak, mean_sq, sample_count)` buckets across all 5 levels.
    pub entries: Vec<[f32; 4]>,
    /// Per-level `[offset, len, stride, 0]` table matching `AssetMeta.levels` in `waveform.wgsl`.
    pub levels: [[u32; 4]; 5],
}

/// Build the 5-level `(min, max, mean_sq, count)` waveform mipmap pyramid on the CPU at strides
/// `[16, 64, 256, 1024, 4096]`, matching the layout read by `shaders/waveform.wgsl`.
///
/// Empty slices substitute a single `0.0` sample so downstream GPU storage bindings remain non-empty.
pub fn build_mip_pyramid(pcm: &[f32]) -> MipPyramid {
    let fallback_zero = [0.0f32];
    let pcm = if pcm.is_empty() { &fallback_zero[..] } else { pcm };
    let pcm_len = pcm.len() as u32;

    let mut levels = [[0u32; 4]; 5];
    let mut total_entries = 0u32;
    for (k, &stride) in MIP_STRIDES.iter().enumerate() {
        let len = pcm_len.div_ceil(stride).max(1);
        levels[k] = [total_entries, len, stride, 0];
        total_entries += len;
    }

    let mut entries = Vec::with_capacity(total_entries as usize);

    // Level 0: reduce 16 raw mono PCM samples into one `(min, max, mean_sq, count)` bucket.
    for chunk in pcm.chunks(16) {
        let mut lo = chunk[0];
        let mut hi = lo;
        let mut sum_sq = lo * lo;
        for &s in &chunk[1..] {
            lo = lo.min(s);
            hi = hi.max(s);
            sum_sq += s * s;
        }
        let count = chunk.len() as f32;
        entries.push([lo, hi, sum_sq / count.max(1.0), count]);
    }

    // Levels 1..5: weight each child's `mean_sq` by its `count` so partial tail chunks keep exact RMS.
    for k in 1..5 {
        let prev_start = levels[k - 1][0] as usize;
        let prev_len = levels[k - 1][1] as usize;
        for offset in (0..prev_len).step_by(4) {
            let end = (offset + 4).min(prev_len);
            let first = entries[prev_start + offset];
            let mut lo = first[0];
            let mut hi = first[1];
            let mut sum_sq = first[2] * first[3];
            let mut count = first[3];
            for idx in (offset + 1)..end {
                let v = entries[prev_start + idx];
                lo = lo.min(v[0]);
                hi = hi.max(v[1]);
                sum_sq += v[2] * v[3];
                count += v[3];
            }
            entries.push([lo, hi, sum_sq / count.max(1.0), count]);
        }
    }

    debug_assert_eq!(entries.len(), total_entries as usize);
    MipPyramid {
        pcm_len: pcm.len(),
        entries,
        levels,
    }
}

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

/// Instanced waveform renderer caching per-asset GPU buffers (`pcm`, `mip`, `meta`) at
/// `@group(1)` keyed by [`AudioAssetId`].
pub struct WaveformPipeline {
    render_pipeline: wgpu::RenderPipeline,
    asset_bgl: wgpu::BindGroupLayout,
    instances: InstanceBuffer<WaveformInstance>,

    assets: HashMap<AudioAssetId, GpuWaveformAsset>,
}

impl WaveformPipeline {
    const INITIAL_CAPACITY: usize = 256;

    pub fn new(
        device: &wgpu::Device,
        target_format: wgpu::TextureFormat,
        group0_bgl: &wgpu::BindGroupLayout,
        uniform_buf: &wgpu::Buffer,
    ) -> Self {
        let instances = InstanceBuffer::new(
            device,
            "waveform_instances",
            Self::INITIAL_CAPACITY,
            group0_bgl,
            uniform_buf,
        );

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

        let render_pipeline = create_ui_pipeline(
            device,
            "waveform_render_pipeline",
            WAVEFORM_SHADER_SRC,
            &[Some(group0_bgl), Some(&asset_bgl)],
            target_format,
        );

        Self {
            render_pipeline,
            asset_bgl,
            instances,
            assets: HashMap::new(),
        }
    }

    /// Evict GPU buffers for assets no longer retained by `keep`.
    pub fn retain_assets(&mut self, keep: impl Fn(AudioAssetId) -> bool) {
        self.assets.retain(|&id, _| keep(id));
    }

    /// Upload Level-0 mono PCM and its 5-level [`MipPyramid`] for `asset_id`.
    ///
    /// Reuses `prebuilt` when its [`MipPyramid::pcm_len`] matches so decoded assets avoid
    /// main-thread CPU peak reduction, skips re-upload when the cached `Arc<AudioData>` address is
    /// unchanged, and clamps samples to the device's storage-buffer binding limit.
    // TODO: For multi-hour stems exceeding `max_storage_buffer_binding_size`, stream only the
    // visible raw-PCM window when zoomed in below 32 spp while keeping the compact mip pyramid resident.
    pub fn upload_asset(
        &mut self,
        device: &wgpu::Device,
        asset_id: AudioAssetId,
        data: &Arc<AudioData>,
        prebuilt: Option<&MipPyramid>,
    ) {
        let data_ptr = Arc::as_ptr(data) as usize;
        if self
            .assets
            .get(&asset_id)
            .is_some_and(|cached| cached.data_ptr == data_ptr)
        {
            return;
        }

        let limits = device.limits();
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

        let owned_pyramid;
        let pyramid = match prebuilt {
            Some(p) if p.pcm_len == pcm_slice.len() => p,
            _ => {
                owned_pyramid = build_mip_pyramid(pcm_slice);
                &owned_pyramid
            }
        };
        let pcm_buf = create_initialized_buffer(
            device,
            "waveform_pcm",
            wgpu::BufferUsages::STORAGE,
            bytemuck::cast_slice(pcm_slice),
        );
        let mip_buf = create_initialized_buffer(
            device,
            "waveform_mip",
            wgpu::BufferUsages::STORAGE,
            bytemuck::cast_slice(&pyramid.entries),
        );
        let meta = AssetMeta {
            info: [pcm_slice.len() as u32, 0, 0, 0],
            levels: pyramid.levels,
        };
        let meta_buf = create_initialized_buffer(
            device,
            "waveform_asset_meta",
            wgpu::BufferUsages::UNIFORM,
            bytemuck::bytes_of(&meta),
        );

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
                data_ptr,
                _pcm_buf: pcm_buf,
                _mip_buf: mip_buf,
                _meta_buf: meta_buf,
                bind_group,
            },
        );
    }

    fn ensure_asset(&mut self, device: &wgpu::Device, asset_id: AudioAssetId, data: &Arc<AudioData>) {
        self.upload_asset(device, asset_id, data, None);
    }

    pub fn upload_batch(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        group0_bgl: &wgpu::BindGroupLayout,
        uniform_buf: &wgpu::Buffer,
        batch: &WaveformBatch,
    ) {
        if batch.instances().is_empty() {
            return;
        }

        for (id, data) in batch.referenced_assets() {
            self.ensure_asset(device, *id, data);
        }

        self.instances
            .upload(device, queue, group0_bgl, uniform_buf, batch.instances());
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
            pass.set_bind_group(0, self.instances.bind_group(), &[]);
            pass.set_bind_group(1, &asset.bind_group, &[]);
            pass.draw(0..6, range);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_mip_pyramid_preserves_exact_min_max_rms_and_counts_across_all_levels() {
        // Odd length (4103 samples) exercises partial tail chunks at every level.
        let pcm: Vec<f32> = (0..4103)
            .map(|i| {
                if i == 17 {
                    -0.95
                } else if i == 4102 {
                    0.85
                } else {
                    0.25 * ((i as f32) * 0.03).sin()
                }
            })
            .collect();

        let pyramid = build_mip_pyramid(&pcm);
        let entries = &pyramid.entries;
        let levels = pyramid.levels;
        assert_eq!(levels[0][1], 4103u32.div_ceil(16));
        assert_eq!(levels[1][1], 4103u32.div_ceil(64));
        assert_eq!(levels[2][1], 4103u32.div_ceil(256));
        assert_eq!(levels[3][1], 4103u32.div_ceil(1024));
        assert_eq!(levels[4][1], 4103u32.div_ceil(4096)); // 2 entries: 4096 + 7

        // Verify top level (stride 4096): chunk 0 covers 0..4096, chunk 1 covers 4096..4103.
        let top0 = entries[levels[4][0] as usize];
        let top1 = entries[levels[4][0] as usize + 1];
        assert!((top0[0] - (-0.95)).abs() < 1e-6);
        assert_eq!(top0[3], 4096.0);
        assert!((top1[1] - 0.85).abs() < 1e-6);
        assert_eq!(top1[3], 7.0);

        // Verify weighted mean_sq at top level matches direct sum-of-squares over raw PCM.
        let expected_ms0: f32 = pcm[..4096].iter().map(|s| s * s).sum::<f32>() / 4096.0;
        let expected_ms1: f32 = pcm[4096..].iter().map(|s| s * s).sum::<f32>() / 7.0;
        assert!((top0[2] - expected_ms0).abs() < 1e-5);
        assert!((top1[2] - expected_ms1).abs() < 1e-5);

        // Single-sample and empty-slice fallbacks never panic and produce 1 entry per level.
        let single = build_mip_pyramid(&[0.5]);
        assert_eq!(single.entries.len(), 5);
        for k in 0..5 {
            assert_eq!(single.levels[k][1], 1);
            assert_eq!(single.entries[k], [0.5, 0.5, 0.25, 1.0]);
        }
        let empty = build_mip_pyramid(&[]);
        assert_eq!(empty.pcm_len, 1);
        assert_eq!(empty.entries.len(), 5);
        assert_eq!(empty.entries[0], [0.0, 0.0, 0.0, 1.0]);
    }
}

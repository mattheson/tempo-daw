use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;

use bytemuck::{Pod, Zeroable};
use fontdue::{Font, FontSettings};

use crate::gpu::InstanceBuffer;
use crate::quad::{ClipRect, Color};

const TEXT_SHADER_SRC: &str = include_str!("shaders/text.wgsl");
const GEIST_REGULAR_BYTES: &[u8] = include_bytes!("../assets/fonts/Geist-Regular.ttf");
const GEIST_MEDIUM_BYTES: &[u8] = include_bytes!("../assets/fonts/Geist-Medium.ttf");
const GEIST_MONO_REGULAR_BYTES: &[u8] = include_bytes!("../assets/fonts/GeistMono-Regular.ttf");
const GEIST_MONO_MEDIUM_BYTES: &[u8] = include_bytes!("../assets/fonts/GeistMono-Medium.ttf");

const ATLAS_SIZE: u32 = 1024;
const ATLAS_GUTTER: u32 = 1;

/// Embedded typeface/weight slot sharing the single `R8Unorm` glyph atlas.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FontFace {
    #[default]
    UiRegular = 0,
    UiMedium = 1,
    MonoRegular = 2,
    MonoMedium = 3,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct GlyphKey {
    face: FontFace,
    ch: char,
    size_phys: u16,
}

#[derive(Clone, Copy)]
struct CachedGlyph {
    uv_rect: [f32; 4],
    width: u32,
    height: u32,
    xmin: i32,
    ymin: i32,
    advance_width: f32,
}

pub struct PendingUpload {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub bitmap: Vec<u8>,
}

/// CPU glyph cache and shelf packer backed by `fontdue`.
/// Produces pending `R8Unorm` texture sub-uploads without holding GPU handles.
pub struct FontSystem {
    fonts: [Font; 4],
    cache: HashMap<GlyphKey, CachedGlyph>,
    shelf_x: u32,
    shelf_y: u32,
    shelf_h: u32,
    atlas_reset: bool,
    atlas_generation: u64,
    pending_uploads: Vec<PendingUpload>,
}

impl FontSystem {
    pub fn new() -> Self {
        let parse = |bytes: &[u8]| {
            Font::from_bytes(bytes, FontSettings::default())
                .expect("embedded font failed to parse")
        };
        Self {
            fonts: [
                parse(GEIST_REGULAR_BYTES),
                parse(GEIST_MEDIUM_BYTES),
                parse(GEIST_MONO_REGULAR_BYTES),
                parse(GEIST_MONO_MEDIUM_BYTES),
            ],
            cache: HashMap::with_capacity(512),
            shelf_x: ATLAS_GUTTER,
            shelf_y: ATLAS_GUTTER,
            shelf_h: 0,
            atlas_reset: false,
            atlas_generation: 0,
            pending_uploads: Vec::new(),
        }
    }

    /// Monotonic counter incremented whenever the glyph atlas clears and repacks from empty.
    pub fn atlas_generation(&self) -> u64 {
        self.atlas_generation
    }

    fn font(&self, face: FontFace) -> &Font {
        &self.fonts[face as usize]
    }

    /// Measure single-line `(width, height)` in logical pixels at the given font face, size, and DPI scale.
    pub fn measure_text(
        &self,
        text: &str,
        size_logical: f32,
        face: FontFace,
        scale: f32,
    ) -> (f32, f32) {
        let size_phys = (size_logical * scale).round().max(1.0);
        let font = self.font(face);
        let line_h = self.line_metrics_phys(face, size_phys).1 / scale;

        let mut width_phys = 0.0f32;
        let mut prev: Option<char> = None;
        for ch in text.chars() {
            if let Some(p) = prev {
                if let Some(kern) = font.horizontal_kern(p, ch, size_phys) {
                    width_phys += kern;
                }
            }
            width_phys += font.metrics(ch, size_phys).advance_width;
            prev = Some(ch);
        }

        (width_phys / scale, line_h)
    }

    /// Return `text` unchanged if it fits within `max_width_logical`, otherwise return the longest
    /// UTF-8 prefix followed by `'…'` that fits within `max_width_logical`.
    pub fn fit_text_with_ellipsis<'a>(
        &self,
        text: &'a str,
        max_width_logical: f32,
        size_logical: f32,
        face: FontFace,
        scale: f32,
    ) -> std::borrow::Cow<'a, str> {
        use std::borrow::Cow;

        if text.is_empty()
            || !max_width_logical.is_finite()
            || max_width_logical <= 0.0
            || !scale.is_finite()
            || scale <= 0.0
        {
            return Cow::Borrowed("");
        }
        let max_w_phys = max_width_logical * scale;
        let size_phys = (size_logical * scale).round().max(1.0);
        let font = self.font(face);

        let mut total_w = 0.0f32;
        let mut prev: Option<char> = None;
        for ch in text.chars() {
            if let Some(p) = prev {
                if let Some(kern) = font.horizontal_kern(p, ch, size_phys) {
                    total_w += kern;
                }
            }
            total_w += font.metrics(ch, size_phys).advance_width;
            prev = Some(ch);
        }
        if total_w <= max_w_phys + 0.5 {
            return Cow::Borrowed(text);
        }

        const ELLIPSIS: char = '\u{2026}';
        let ellipsis_w = font.metrics(ELLIPSIS, size_phys).advance_width;
        if max_w_phys < ellipsis_w {
            return Cow::Borrowed("");
        }

        let mut acc_w = 0.0f32;
        let mut prev: Option<char> = None;
        let mut fit_end = 0usize;
        for (idx, ch) in text.char_indices() {
            let kern_prev = prev
                .and_then(|p| font.horizontal_kern(p, ch, size_phys))
                .unwrap_or(0.0);
            let adv = font.metrics(ch, size_phys).advance_width;
            let next_w = acc_w + kern_prev + adv;
            let kern_ell = font.horizontal_kern(ch, ELLIPSIS, size_phys).unwrap_or(0.0);
            if next_w + kern_ell + ellipsis_w <= max_w_phys + 0.5 {
                acc_w = next_w;
                fit_end = idx + ch.len_utf8();
                prev = Some(ch);
            } else {
                break;
            }
        }

        let mut out = String::with_capacity(fit_end + ELLIPSIS.len_utf8());
        out.push_str(&text[..fit_end]);
        out.push(ELLIPSIS);
        Cow::Owned(out)
    }

    /// Rasterize missing glyphs into the shelf atlas and emit `GlyphInstance`s into `batch`.
    /// Returns the index range of newly pushed glyphs.
    #[allow(clippy::too_many_arguments)]
    pub fn push_text(
        &mut self,
        x: f32,
        y: f32,
        text: &str,
        size_logical: f32,
        face: FontFace,
        scale: f32,
        color: Color,
        clip: ClipRect,
        batch: &mut GlyphBatch,
    ) -> Range<u32> {
        let start = batch.len() as u32;
        let size_phys_f = (size_logical * scale).round().max(1.0);
        let size_phys = size_phys_f.min(u16::MAX as f32) as u16;
        let (ascent_phys, _) = self.line_metrics_phys(face, size_phys_f);
        let baseline_y_phys = (y * scale + ascent_phys).round();

        let mut pen_x_phys = (x * scale).round();
        let mut prev: Option<char> = None;

        for ch in text.chars() {
            if let Some(p) = prev {
                if let Some(kern) = self.font(face).horizontal_kern(p, ch, size_phys_f) {
                    pen_x_phys += kern;
                }
            }

            let glyph = self.get_or_rasterize(face, ch, size_phys);
            if glyph.width > 0 && glyph.height > 0 {
                let gx_phys = (pen_x_phys + glyph.xmin as f32).round();
                let gy_phys = baseline_y_phys - (glyph.ymin as f32 + glyph.height as f32);

                batch.push(GlyphInstance {
                    bounds: [
                        gx_phys / scale,
                        gy_phys / scale,
                        glyph.width as f32 / scale,
                        glyph.height as f32 / scale,
                    ],
                    uv_rect: glyph.uv_rect,
                    color: color.to_array(),
                    clip_rect: clip.to_array(),
                });
            }

            pen_x_phys += glyph.advance_width;
            prev = Some(ch);
        }

        start..batch.len() as u32
    }

    pub fn take_atlas_reset(&mut self) -> bool {
        std::mem::replace(&mut self.atlas_reset, false)
    }

    pub fn take_pending_uploads(&mut self) -> Vec<PendingUpload> {
        std::mem::take(&mut self.pending_uploads)
    }

    fn line_metrics_phys(&self, face: FontFace, size_phys: f32) -> (f32, f32) {
        if let Some(lm) = self.font(face).horizontal_line_metrics(size_phys) {
            (lm.ascent, (lm.ascent - lm.descent).max(size_phys))
        } else {
            (size_phys * 0.8, size_phys)
        }
    }

    fn reset_atlas(&mut self) {
        self.cache.clear();
        self.pending_uploads.clear();
        self.shelf_x = ATLAS_GUTTER;
        self.shelf_y = ATLAS_GUTTER;
        self.shelf_h = 0;
        self.atlas_reset = true;
        self.atlas_generation = self.atlas_generation.wrapping_add(1);
    }

    fn get_or_rasterize(&mut self, face: FontFace, ch: char, size_phys: u16) -> CachedGlyph {
        let key = GlyphKey {
            face,
            ch,
            size_phys,
        };
        if let Some(&cached) = self.cache.get(&key) {
            return cached;
        }

        let (metrics, bitmap) = self.fonts[face as usize].rasterize(ch, size_phys as f32);
        let w = metrics.width as u32;
        let h = metrics.height as u32;

        let max_glyph_dim = ATLAS_SIZE - 2 * ATLAS_GUTTER;
        let uv_rect = if w > 0 && h > 0 && w <= max_glyph_dim && h <= max_glyph_dim {
            let pos = self.alloc_atlas_rect(w, h).or_else(|| {
                // Recover from a full atlas by clearing the shelf cache and repacking cleanly.
                self.reset_atlas();
                self.alloc_atlas_rect(w, h)
            });
            if let Some((ax, ay)) = pos {
                self.pending_uploads.push(PendingUpload {
                    x: ax,
                    y: ay,
                    width: w,
                    height: h,
                    bitmap,
                });
                let inv = 1.0 / ATLAS_SIZE as f32;
                [
                    ax as f32 * inv,
                    ay as f32 * inv,
                    (ax + w) as f32 * inv,
                    (ay + h) as f32 * inv,
                ]
            } else {
                [0.0; 4]
            }
        } else {
            [0.0; 4]
        };

        let cached = CachedGlyph {
            uv_rect,
            width: w,
            height: h,
            xmin: metrics.xmin,
            ymin: metrics.ymin,
            advance_width: metrics.advance_width,
        };
        if w == 0 || h == 0 || uv_rect != [0.0; 4] {
            self.cache.insert(key, cached);
        }
        cached
    }

    fn alloc_atlas_rect(&mut self, w: u32, h: u32) -> Option<(u32, u32)> {
        if self.shelf_x + w + ATLAS_GUTTER > ATLAS_SIZE {
            self.shelf_x = ATLAS_GUTTER;
            self.shelf_y += self.shelf_h + ATLAS_GUTTER;
            self.shelf_h = 0;
        }
        if self.shelf_y + h + ATLAS_GUTTER > ATLAS_SIZE {
            return None;
        }
        let pos = (self.shelf_x, self.shelf_y);
        self.shelf_x += w + ATLAS_GUTTER;
        self.shelf_h = self.shelf_h.max(h);
        Some(pos)
    }
}

/// GPU glyph instance matching `GlyphInstance` in `shaders/text.wgsl` (64 bytes, 16-byte aligned).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct GlyphInstance {
    pub bounds: [f32; 4],
    pub uv_rect: [f32; 4],
    pub color: [f32; 4],
    pub clip_rect: [f32; 4],
}

#[derive(Default)]
pub struct GlyphBatch {
    glyphs: Vec<GlyphInstance>,
}

impl GlyphBatch {
    pub fn clear(&mut self) {
        self.glyphs.clear();
    }

    pub fn len(&self) -> usize {
        self.glyphs.len()
    }

    pub fn push(&mut self, glyph: GlyphInstance) {
        self.glyphs.push(glyph);
    }

    pub fn as_slice(&self) -> &[GlyphInstance] {
        &self.glyphs
    }
}

pub struct TextPipeline {
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    instances: InstanceBuffer<GlyphInstance>,
    atlas_tex: wgpu::Texture,
    atlas_view: wgpu::TextureView,
    atlas_sampler: wgpu::Sampler,
    bind_group: wgpu::BindGroup,
}

impl TextPipeline {
    const INITIAL_CAPACITY: usize = 2048;

    pub fn new(
        device: &wgpu::Device,
        target_format: wgpu::TextureFormat,
        uniform_buf: &wgpu::Buffer,
    ) -> Self {
        let instances = InstanceBuffer::new(device, "glyph_instances", Self::INITIAL_CAPACITY);

        let atlas_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("glyph_atlas"),
            size: wgpu::Extent3d {
                width: ATLAS_SIZE,
                height: ATLAS_SIZE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let atlas_view = atlas_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let atlas_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("glyph_atlas_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("text_bind_group_layout"),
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
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let bind_group = Self::create_bind_group(
            device,
            &bind_group_layout,
            uniform_buf,
            instances.buffer(),
            &atlas_view,
            &atlas_sampler,
        );

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("text_shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(TEXT_SHADER_SRC)),
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("text_pipeline_layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("text_pipeline"),
            layout: Some(&pipeline_layout),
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
        });

        Self {
            pipeline,
            bind_group_layout,
            instances,
            atlas_tex,
            atlas_view,
            atlas_sampler,
            bind_group,
        }
    }

    fn create_bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        uniform_buf: &wgpu::Buffer,
        instance_buf: &wgpu::Buffer,
        atlas_view: &wgpu::TextureView,
        atlas_sampler: &wgpu::Sampler,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("text_bind_group"),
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
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(atlas_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(atlas_sampler),
                },
            ],
        })
    }

    pub fn upload_atlas_updates(&self, queue: &wgpu::Queue, fonts: &mut FontSystem) {
        if fonts.take_atlas_reset() {
            let zeros = vec![0u8; (ATLAS_SIZE * ATLAS_SIZE) as usize];
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.atlas_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &zeros,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(ATLAS_SIZE),
                    rows_per_image: Some(ATLAS_SIZE),
                },
                wgpu::Extent3d {
                    width: ATLAS_SIZE,
                    height: ATLAS_SIZE,
                    depth_or_array_layers: 1,
                },
            );
        }

        for upload in fonts.take_pending_uploads() {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.atlas_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: upload.x,
                        y: upload.y,
                        z: 0,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                &upload.bitmap,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(upload.width),
                    rows_per_image: Some(upload.height),
                },
                wgpu::Extent3d {
                    width: upload.width,
                    height: upload.height,
                    depth_or_array_layers: 1,
                },
            );
        }
    }

    pub fn upload_batch(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        uniform_buf: &wgpu::Buffer,
        batch: &GlyphBatch,
    ) {
        if self.instances.upload(device, queue, batch.as_slice()) {
            self.bind_group = Self::create_bind_group(
                device,
                &self.bind_group_layout,
                uniform_buf,
                self.instances.buffer(),
                &self.atlas_view,
                &self.atlas_sampler,
            );
        }
    }

    pub fn draw_range<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>, range: Range<u32>) {
        if range.is_empty() {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.draw(0..6, range);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_geist_faces_parse_and_mono_digits_are_tabular() {
        let fonts = FontSystem::new();
        for face in [
            FontFace::UiRegular,
            FontFace::UiMedium,
            FontFace::MonoRegular,
            FontFace::MonoMedium,
        ] {
            let (w, h) = fonts.measure_text("Tempo 120.0", 12.0, face, 2.0);
            assert!(w > 20.0 && h > 8.0);
        }

        for mono in [FontFace::MonoRegular, FontFace::MonoMedium] {
            let (w_zero, _) = fonts.measure_text("000.0", 14.0, mono, 2.0);
            let (w_one, _) = fonts.measure_text("111.1", 14.0, mono, 2.0);
            assert!((w_zero - w_one).abs() < 1e-4);
            assert_ne!(fonts.font(mono).lookup_glyph_index('\u{2212}'), 0);
            assert_ne!(fonts.font(mono).lookup_glyph_index('\u{221E}'), 0);
        }
    }

    #[test]
    fn oversized_glyph_does_not_reset_atlas_and_rollover_bumps_generation() {
        let mut fonts = FontSystem::new();
        let mut batch = GlyphBatch::default();
        let clip = ClipRect::new(0.0, 0.0, 1000.0, 1000.0);
        fonts.push_text(
            0.0,
            0.0,
            "Tempo",
            14.0,
            FontFace::UiRegular,
            2.0,
            Color::WHITE,
            clip,
            &mut batch,
        );
        let gen0 = fonts.atlas_generation();

        // Requesting an unrepresentably huge glyph (> 1022 px) must not wipe the atlas.
        fonts.push_text(
            0.0,
            0.0,
            "W",
            1600.0,
            FontFace::UiRegular,
            1.0,
            Color::WHITE,
            clip,
            &mut batch,
        );
        assert_eq!(fonts.atlas_generation(), gen0);
        assert!(!fonts.take_atlas_reset());

        // Filling the atlas with large glyphs triggers a clean rollover and bumps generation.
        for size in (120..300).step_by(4) {
            fonts.push_text(
                0.0,
                0.0,
                "ABCDEFGHIJKLMNOPQRSTUVWXYZ",
                size as f32,
                FontFace::UiRegular,
                1.0,
                Color::WHITE,
                clip,
                &mut batch,
            );
            if fonts.atlas_generation() > gen0 {
                break;
            }
        }
        assert!(fonts.atlas_generation() > gen0);
        assert!(fonts.take_atlas_reset());
    }

    #[test]
    fn fit_text_with_ellipsis_guards_non_finite_and_non_positive_inputs() {
        let fonts = FontSystem::new();
        assert_eq!(
            fonts.fit_text_with_ellipsis("Clip", f32::NAN, 12.0, FontFace::UiRegular, 2.0),
            ""
        );
        assert_eq!(
            fonts.fit_text_with_ellipsis("Clip", f32::INFINITY, 12.0, FontFace::UiRegular, 2.0),
            ""
        );
        assert_eq!(
            fonts.fit_text_with_ellipsis("Clip", 100.0, 12.0, FontFace::UiRegular, f32::NAN),
            ""
        );
        assert_eq!(
            fonts.fit_text_with_ellipsis("Clip", 0.0, 12.0, FontFace::UiRegular, 2.0),
            ""
        );
    }
}

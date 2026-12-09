//! Instanced multi-page glyph-atlas text render layer backed by embedded Geist / Geist Mono fonts.
//!
//! # Responsibilities & Boundaries
//! Owns CPU font rasterization (`fontdue`), a multi-page shelf-packed `1024×1024` `R8Unorm` glyph
//! atlas, per-frame [`GlyphInstance`] staging, and the `@group(1)` GPU text pipeline
//! (`shaders/text.wgsl`). Pages allocated mid-frame stay alive through submission so staged glyph
//! UVs are never invalidated mid-frame; excess pages are reclaimed cleanly at frame start (`clear`).
//!
//! # Thread Contract
//! **Main thread only.**

use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;

use bytemuck::{Pod, Zeroable};
use fontdue::{Font, FontSettings};

use crate::color::Color;
use crate::geom::{ClipRect, Vec2};
use crate::gpu::{GpuSlot, StorageBuffer, create_alpha_pipeline};
use crate::scene::GpuInitCx;

const TEXT_SHADER_SRC: &str = include_str!("shaders/text.wgsl");
const GEIST_REGULAR_BYTES: &[u8] = include_bytes!("../assets/fonts/Geist-Regular.ttf");
const GEIST_MEDIUM_BYTES: &[u8] = include_bytes!("../assets/fonts/Geist-Medium.ttf");
const GEIST_MONO_REGULAR_BYTES: &[u8] = include_bytes!("../assets/fonts/GeistMono-Regular.ttf");
const GEIST_MONO_MEDIUM_BYTES: &[u8] = include_bytes!("../assets/fonts/GeistMono-Medium.ttf");

const ATLAS_SIZE: u32 = 1024;
// 1-texel border around every packed glyph prevents bilinear filter bleed from adjacent slots.
const ATLAS_GUTTER: u32 = 1;
// Reclaim excess atlas pages at frame start once the cache grows past 4 pages (4 MB VRAM).
const MAX_CACHED_PAGES: usize = 4;
const INITIAL_INSTANCE_CAP: usize = 512;

/// Embedded typeface/weight slot sharing the multi-page `R8Unorm` glyph atlas.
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
    page: u16,
    uv_rect: [f32; 4],
    width: u32,
    height: u32,
    xmin: i32,
    ymin: i32,
    advance_width: f32,
}

struct PendingUpload {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    bitmap: Vec<u8>,
}

struct AtlasPage {
    id: u64,
    shelf_x: u32,
    shelf_y: u32,
    shelf_h: u32,
    used_this_frame: bool,
    needs_clear: bool,
    pending_uploads: Vec<PendingUpload>,
}

impl AtlasPage {
    fn new(id: u64) -> Self {
        Self {
            id,
            shelf_x: ATLAS_GUTTER,
            shelf_y: ATLAS_GUTTER,
            shelf_h: 0,
            used_this_frame: false,
            needs_clear: false,
            pending_uploads: Vec::new(),
        }
    }

    fn reset_for_reuse(&mut self, id: u64) {
        self.id = id;
        self.shelf_x = ATLAS_GUTTER;
        self.shelf_y = ATLAS_GUTTER;
        self.shelf_h = 0;
        self.used_this_frame = false;
        self.needs_clear = true;
        self.pending_uploads.clear();
    }

    fn alloc_rect(&mut self, w: u32, h: u32) -> Option<(u32, u32)> {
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

/// GPU-packed glyph instance matching `GlyphInstance` in `shaders/text.wgsl` (64 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct GlyphInstance {
    /// `[x, y, width, height]` in logical points (top-left origin, Y-down).
    pub bounds: [f32; 4],
    /// `[u0, v0, u1, v1]` normalized atlas UV coordinates (`0.0..=1.0`).
    pub uv_rect: [f32; 4],
    /// Linear RGBA tint color.
    pub color: [f32; 4],
    /// `[min_x, min_y, max_x, max_y]` clip rectangle in logical points.
    pub clip_rect: [f32; 4],
}

struct TextGpuPage {
    id: u64,
    tex: wgpu::Texture,
    view: wgpu::TextureView,
    bind_group: wgpu::BindGroup,
}

struct TextGpu {
    pipeline: wgpu::RenderPipeline,
    bgl: wgpu::BindGroupLayout,
    instances: StorageBuffer<GlyphInstance>,
    atlas_sampler: wgpu::Sampler,
    pages: Vec<TextGpuPage>,
}

/// Self-contained glyph-atlas text render layer owning CPU rasterization and GPU upload/draw state.
pub struct TextLayer {
    fonts: [Font; 4],
    cache: HashMap<GlyphKey, CachedGlyph>,
    pages: Vec<AtlasPage>,
    next_page_id: u64,
    instances: Vec<GlyphInstance>,
    // Parallel to `instances`: atlas page index for each staged glyph.
    instance_pages: Vec<u16>,
    gpu: GpuSlot<TextGpu>,
}

impl TextLayer {
    /// Parse embedded Geist fonts, compile `shaders/text.wgsl`, and allocate the first `R8Unorm`
    /// glyph atlas page.
    pub fn new(cx: &GpuInitCx<'_>) -> Self {
        let bgl = cx
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("text_bgl"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: true },
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });

        let pipeline = create_alpha_pipeline(cx, "text_pipeline", TEXT_SHADER_SRC, &bgl);
        let instances = StorageBuffer::new(cx.device, "glyph_instances", INITIAL_INSTANCE_CAP);
        let atlas_sampler = cx.device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("glyph_atlas_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let first_page =
            create_gpu_page(cx.device, &bgl, instances.buffer(), &atlas_sampler, 0);

        Self::with_gpu(GpuSlot::new(TextGpu {
            pipeline,
            bgl,
            instances,
            atlas_sampler,
            pages: vec![first_page],
        }))
    }

    /// Construct a CPU-only [`TextLayer`] without GPU resources for headless unit tests.
    #[cfg(test)]
    pub fn new_headless() -> Self {
        Self::with_gpu(GpuSlot::headless())
    }

    fn with_gpu(gpu: GpuSlot<TextGpu>) -> Self {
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
            pages: vec![AtlasPage::new(0)],
            next_page_id: 1,
            instances: Vec::with_capacity(INITIAL_INSTANCE_CAP),
            instance_pages: Vec::with_capacity(INITIAL_INSTANCE_CAP),
            gpu,
        }
    }

    #[cfg(test)]
    pub fn instances(&self) -> &[GlyphInstance] {
        &self.instances
    }

    fn font(&self, face: FontFace) -> &Font {
        &self.fonts[face as usize]
    }

    /// Measure single-line `(width, height)` in logical points for `face` at `size_logical` and
    /// HiDPI `scale`.
    pub fn measure_text(
        &self,
        text: &str,
        size_logical: f32,
        face: FontFace,
        scale: f32,
    ) -> Vec2 {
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

        Vec2::new(width_phys / scale, line_h)
    }

    /// Return `text` unchanged if it fits within `max_width_logical` logical points (with a `0.5`
    /// physical-pixel tolerance), otherwise return the longest UTF-8 prefix plus `'…'` that fits.
    ///
    /// Returns `""` when `max_width_logical` or `scale` is non-finite or non-positive, or when
    /// even `'…'` cannot fit.
    pub fn fit_text_with_ellipsis<'a>(
        &self,
        text: &'a str,
        max_width_logical: f32,
        size_logical: f32,
        face: FontFace,
        scale: f32,
    ) -> Cow<'a, str> {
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

    /// Rasterize missing glyphs into the shelf atlas and stage [`GlyphInstance`]s for `text`.
    ///
    /// `(x, y)` is the top-left origin of the text box in logical points; glyph origins snap to
    /// physical pixels internally (`scale`) before converting back to logical points.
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
    ) {
        if !size_logical.is_finite() || size_logical <= 0.0 || !scale.is_finite() || scale <= 0.0 {
            return;
        }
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

                self.instances.push(GlyphInstance {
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
                self.instance_pages.push(glyph.page);
                self.pages[glyph.page as usize].used_this_frame = true;
            }

            pen_x_phys += glyph.advance_width;
            prev = Some(ch);
        }
    }

    /// Truncate `text` with `'…'` to fit within `max_width_logical` logical points and stage glyphs.
    #[allow(clippy::too_many_arguments)]
    pub fn push_text_ellipsis(
        &mut self,
        x: f32,
        y: f32,
        max_width_logical: f32,
        text: &str,
        size_logical: f32,
        face: FontFace,
        scale: f32,
        color: Color,
        clip: ClipRect,
    ) {
        let fitted =
            self.fit_text_with_ellipsis(text, max_width_logical, size_logical, face, scale);
        if !fitted.is_empty() {
            self.push_text(x, y, &fitted, size_logical, face, scale, color, clip);
        }
    }

    pub(crate) fn clear(&mut self) {
        self.instances.clear();
        self.instance_pages.clear();
        // Reclaim excess atlas pages only between frames when at least one page went unused in the
        // previous frame, so a steady multi-page scene does not thrash-rasterize every redraw.
        if self.pages.len() > MAX_CACHED_PAGES
            && self.pages.iter().any(|p| !p.used_this_frame)
        {
            self.cache.clear();
            self.pages.truncate(1);
            let id = self.alloc_page_id();
            self.pages[0].reset_for_reuse(id);
        } else {
            for page in &mut self.pages {
                page.used_this_frame = false;
            }
        }
    }

    pub(crate) fn len(&self) -> u32 {
        self.instances.len() as u32
    }

    pub(crate) fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        let Some(gpu) = self.gpu.as_mut() else {
            return;
        };

        let buf_reallocated = gpu.instances.upload(device, queue, &self.instances);

        if gpu.pages.len() > self.pages.len() {
            gpu.pages.truncate(self.pages.len());
        }
        let existing_pages = gpu.pages.len();
        for cpu_page in &self.pages[existing_pages..] {
            gpu.pages.push(create_gpu_page(
                device,
                &gpu.bgl,
                gpu.instances.buffer(),
                &gpu.atlas_sampler,
                cpu_page.id,
            ));
        }
        if buf_reallocated {
            for page in &mut gpu.pages[..existing_pages] {
                page.bind_group = create_bind_group(
                    device,
                    &gpu.bgl,
                    gpu.instances.buffer(),
                    &page.view,
                    &gpu.atlas_sampler,
                );
            }
        }

        for (cpu_page, gpu_page) in self.pages.iter_mut().zip(gpu.pages.iter_mut()) {
            // If a slot was reclaimed and regrown before `upload`, clear its reused GPU texture so
            // 1-texel glyph gutters never retain stale coverage from an older page generation.
            let id_changed = gpu_page.id != cpu_page.id;
            if id_changed {
                gpu_page.id = cpu_page.id;
            }
            if std::mem::replace(&mut cpu_page.needs_clear, false) || id_changed {
                let zeros = vec![0u8; (ATLAS_SIZE * ATLAS_SIZE) as usize];
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &gpu_page.tex,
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

            for upload in cpu_page.pending_uploads.drain(..) {
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &gpu_page.tex,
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
    }

    pub(crate) fn draw_range(&self, pass: &mut wgpu::RenderPass<'_>, range: Range<u32>) {
        let Some(gpu) = self.gpu.as_ref() else {
            return;
        };
        if range.is_empty() {
            return;
        }
        pass.set_pipeline(&gpu.pipeline);

        let mut cursor = range.start;
        while cursor < range.end {
            let page = self.instance_pages[cursor as usize];
            let mut run_end = cursor + 1;
            while run_end < range.end && self.instance_pages[run_end as usize] == page {
                run_end += 1;
            }
            pass.set_bind_group(1, &gpu.pages[page as usize].bind_group, &[]);
            pass.draw(0..6, cursor..run_end);
            cursor = run_end;
        }
    }

    fn line_metrics_phys(&self, face: FontFace, size_phys: f32) -> (f32, f32) {
        if let Some(lm) = self.font(face).horizontal_line_metrics(size_phys) {
            (lm.ascent, (lm.ascent - lm.descent).max(size_phys))
        } else {
            (size_phys * 0.8, size_phys)
        }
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

        // Check dimensions via `metrics` before rasterizing so oversized glyphs (> ATLAS_SIZE - 2*gutter)
        // never allocate a huge bitmap, never emit invisible instances, and stay cached.
        let metrics = self.fonts[face as usize].metrics(ch, size_phys as f32);
        let w = metrics.width as u32;
        let h = metrics.height as u32;
        let max_glyph_dim = ATLAS_SIZE - 2 * ATLAS_GUTTER;

        if w == 0 || h == 0 || w > max_glyph_dim || h > max_glyph_dim {
            let cached = CachedGlyph {
                page: 0,
                uv_rect: [0.0; 4],
                width: 0,
                height: 0,
                xmin: metrics.xmin,
                ymin: metrics.ymin,
                advance_width: metrics.advance_width,
            };
            self.cache.insert(key, cached);
            return cached;
        }

        let (metrics, bitmap) = self.fonts[face as usize].rasterize(ch, size_phys as f32);
        let w = metrics.width as u32;
        let h = metrics.height as u32;
        let (page_idx, ax, ay) = self.alloc_atlas_rect(w, h);
        self.pages[page_idx].pending_uploads.push(PendingUpload {
            x: ax,
            y: ay,
            width: w,
            height: h,
            bitmap,
        });
        let inv = 1.0 / ATLAS_SIZE as f32;
        let uv_rect = [
            ax as f32 * inv,
            ay as f32 * inv,
            (ax + w) as f32 * inv,
            (ay + h) as f32 * inv,
        ];

        let cached = CachedGlyph {
            page: page_idx as u16,
            uv_rect,
            width: w,
            height: h,
            xmin: metrics.xmin,
            ymin: metrics.ymin,
            advance_width: metrics.advance_width,
        };
        self.cache.insert(key, cached);
        cached
    }

    fn alloc_page_id(&mut self) -> u64 {
        let id = self.next_page_id;
        self.next_page_id = self.next_page_id.wrapping_add(1);
        id
    }

    fn alloc_atlas_rect(&mut self, w: u32, h: u32) -> (usize, u32, u32) {
        let last_idx = self.pages.len() - 1;
        if let Some((x, y)) = self.pages[last_idx].alloc_rect(w, h) {
            return (last_idx, x, y);
        }
        let id = self.alloc_page_id();
        let mut page = AtlasPage::new(id);
        let (x, y) = page
            .alloc_rect(w, h)
            .expect("glyph <= max_glyph_dim always fits in fresh atlas page");
        self.pages.push(page);
        (self.pages.len() - 1, x, y)
    }
}

fn create_gpu_page(
    device: &wgpu::Device,
    bgl: &wgpu::BindGroupLayout,
    instance_buf: &wgpu::Buffer,
    atlas_sampler: &wgpu::Sampler,
    id: u64,
) -> TextGpuPage {
    let tex = device.create_texture(&wgpu::TextureDescriptor {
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
    let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
    let bind_group = create_bind_group(device, bgl, instance_buf, &view, atlas_sampler);
    TextGpuPage {
        id,
        tex,
        view,
        bind_group,
    }
}

fn create_bind_group(
    device: &wgpu::Device,
    bgl: &wgpu::BindGroupLayout,
    instance_buf: &wgpu::Buffer,
    atlas_view: &wgpu::TextureView,
    atlas_sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("text_bg"),
        layout: bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: instance_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(atlas_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(atlas_sampler),
            },
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Srgb;

    #[test]
    fn embedded_geist_faces_parse_and_mono_digits_are_tabular() {
        let layer = TextLayer::new_headless();
        for face in [
            FontFace::UiRegular,
            FontFace::UiMedium,
            FontFace::MonoRegular,
            FontFace::MonoMedium,
        ] {
            let m = layer.measure_text("Tempo 120.0", 12.0, face, 2.0);
            assert!(m.x > 20.0 && m.y > 8.0);
        }

        for mono in [FontFace::MonoRegular, FontFace::MonoMedium] {
            let w_zero = layer.measure_text("000.0", 14.0, mono, 2.0).x;
            let w_one = layer.measure_text("111.1", 14.0, mono, 2.0).x;
            assert!((w_zero - w_one).abs() < 1e-4);
            assert_ne!(layer.font(mono).lookup_glyph_index('\u{2212}'), 0);
            assert_ne!(layer.font(mono).lookup_glyph_index('\u{221E}'), 0);
        }
    }

    #[test]
    fn oversized_glyph_is_cached_without_emitting_instance_and_multipage_preserves_all_glyphs() {
        let mut layer = TextLayer::new_headless();
        let white = Srgb::from_hex(0xFFFFFF).opaque();
        let clip = ClipRect::new(0.0, 0.0, 1000.0, 1000.0);

        // Unrepresentably huge glyph (> 1022 px) must not allocate extra pages or emit an instance.
        layer.push_text(0.0, 0.0, "W", 1600.0, FontFace::UiRegular, 1.0, white, clip);
        assert!(layer.instances.is_empty());
        assert_eq!(layer.pages.len(), 1);
        assert!(layer.cache.contains_key(&GlyphKey {
            face: FontFace::UiRegular,
            ch: 'W',
            size_phys: 1600,
        }));

        // Staging 62 distinct huge glyphs at 128pt@2x spans multiple pages without invalidating any
        // earlier glyph or dropping pending uploads mid-frame.
        let alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
        layer.push_text(
            0.0,
            0.0,
            alphabet,
            128.0,
            FontFace::UiRegular,
            2.0,
            white,
            clip,
        );
        assert_eq!(layer.instances.len(), alphabet.len());
        assert_eq!(layer.instance_pages.len(), alphabet.len());
        assert!(layer.pages.len() > 1);
        let total_uploads: usize = layer.pages.iter().map(|p| p.pending_uploads.len()).sum();
        assert_eq!(total_uploads, alphabet.len());

        // A steady >MAX_CACHED_PAGES frame keeps its pages warm on `clear()` (no thrashing).
        for size in [132.0f32, 136.0, 140.0] {
            layer.push_text(0.0, 0.0, alphabet, size, FontFace::UiRegular, 2.0, white, clip);
        }
        assert!(layer.pages.len() > MAX_CACHED_PAGES);
        let active_pages = layer.pages.len();
        let old_page1_id = layer.pages[1].id;
        layer.clear();
        assert_eq!(layer.pages.len(), active_pages);
        assert!(!layer.cache.is_empty());

        // Once a frame leaves pages unused, `clear()` reclaims back to 1 fresh page with a new id.
        layer.push_text(0.0, 0.0, "A", 14.0, FontFace::UiRegular, 2.0, white, clip);
        layer.clear();
        assert_eq!(layer.pages.len(), 1);
        assert!(layer.pages[0].needs_clear);
        assert!(layer.cache.is_empty());

        // Regrowing past page 0 allocates a brand-new `page_id` so reused GPU slots know to clear.
        layer.push_text(0.0, 0.0, alphabet, 128.0, FontFace::UiRegular, 2.0, white, clip);
        assert!(layer.pages.len() > 1);
        assert_ne!(layer.pages[1].id, old_page1_id);
    }

    #[test]
    fn fit_text_with_ellipsis_truncates_cleanly_and_guards_invalid_inputs() {
        let layer = TextLayer::new_headless();
        for (max_w, scale) in [
            (f32::NAN, 2.0),
            (f32::INFINITY, 2.0),
            (100.0, f32::NAN),
            (0.0, 2.0),
        ] {
            assert_eq!(
                layer.fit_text_with_ellipsis("Clip", max_w, 12.0, FontFace::UiRegular, scale),
                ""
            );
        }

        let long = "Splice_128bpm_Fm_Analog_Synth_Arp_Wet_Final_Master_v3_SuperLongExportName_2026";
        let fitted = layer.fit_text_with_ellipsis(long, 200.0, 10.5, FontFace::MonoRegular, 2.0);
        assert!(fitted.ends_with('…'));
        let fitted_w = layer.measure_text(&fitted, 10.5, FontFace::MonoRegular, 2.0).x;
        assert!(fitted_w <= 200.5, "fitted width {fitted_w} exceeded 200px");

        assert_eq!(
            layer.fit_text_with_ellipsis("kick_a", 200.0, 10.5, FontFace::MonoRegular, 2.0),
            "kick_a"
        );
    }
}

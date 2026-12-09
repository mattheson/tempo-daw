//! Painter's-order multi-shader [`Scene`] and shared [`ClipRect`] / [`GpuInitCx`] types.
//!
//! # Responsibilities & Boundaries
//! Owns Tempo's concrete GPU render layers ([`QuadLayer`], [`TextLayer`]) and coalesced
//! painter's-order [`DrawRun`]s for one frame. Uses static dispatch (`LayerId` enum) rather than
//! `dyn Any` downcasting or runtime registration.
//!
//! # Thread Contract
//! **Main thread only.**
//!
//! # Frame Pipeline
//! ```text
//! Scene::clear()
//!   ─▶ UI / canvas paint pushes via Scene::draw_quads / Scene::draw_text
//!        └─ records & coalesces DrawRun { layer: LayerId, range }
//!   ─▶ Scene::upload_all(&device, &queue)
//!   ─▶ Scene::replay(&mut render_pass)  ──► exact painter's-order draw calls
//! ```

use std::ops::Range;

use crate::quad::QuadLayer;
use crate::text::TextLayer;

/// Axis-aligned clip rectangle in logical points (`[min_x, max_x) x [min_y, max_y)`, top-left origin).
#[derive(Clone, Copy, Debug)]
pub struct ClipRect {
    pub min_x: f32,
    pub min_y: f32,
    pub max_x: f32,
    pub max_y: f32,
}

impl ClipRect {
    /// Unbounded clip rect covering all finite logical coordinates.
    pub const UNCLIPPED: Self = Self {
        min_x: -1.0e9,
        min_y: -1.0e9,
        max_x: 1.0e9,
        max_y: 1.0e9,
    };

    /// Build a clip rect from top-left `(x, y)` and non-negative size `(w, h)` in logical points.
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self {
            min_x: x,
            min_y: y,
            max_x: x + w.max(0.0),
            max_y: y + h.max(0.0),
        }
    }

    pub fn to_array(self) -> [f32; 4] {
        [self.min_x, self.min_y, self.max_x, self.max_y]
    }
}

/// GPU resources provided when initializing render layers at startup.
pub struct GpuInitCx<'a> {
    pub device: &'a wgpu::Device,
    pub surface_format: wgpu::TextureFormat,
    /// Shared `@group(0)` bind group layout containing per-frame viewport uniforms at `@binding(0)`.
    ///
    /// Bound once per render pass by the renderer; layers place their own resources in `@group(1)`.
    pub frame_bgl: &'a wgpu::BindGroupLayout,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LayerId {
    Quad,
    Text,
}

/// Contiguous slice of instances within one render layer to draw in painter's order.
#[derive(Clone, Debug, PartialEq, Eq)]
struct DrawRun {
    layer: LayerId,
    range: Range<u32>,
}

/// Concrete collection of render layers and coalesced painter's-order draw runs for one frame.
pub struct Scene {
    quads: QuadLayer,
    text: TextLayer,
    runs: Vec<DrawRun>,
}

impl Scene {
    /// Initialize all GPU render layers against `cx`.
    pub fn new(cx: &GpuInitCx<'_>) -> Self {
        Self {
            quads: QuadLayer::new(cx),
            text: TextLayer::new(cx),
            runs: Vec::with_capacity(32),
        }
    }

    /// Construct a CPU-only [`Scene`] without GPU resources for headless unit tests.
    #[cfg(test)]
    pub fn new_headless() -> Self {
        Self {
            quads: QuadLayer::new_headless(),
            text: TextLayer::new_headless(),
            runs: Vec::with_capacity(32),
        }
    }

    /// Clear all recorded draw runs and every layer's per-frame staging buffer.
    pub fn clear(&mut self) {
        self.runs.clear();
        self.quads.clear();
        self.text.clear();
    }

    #[cfg(test)]
    pub fn quads(&self) -> &QuadLayer {
        &self.quads
    }

    /// Borrow [`TextLayer`] immutably (for text measurement and ellipsis fitting).
    pub fn text(&self) -> &TextLayer {
        &self.text
    }

    /// Stage one or more quad/triangle instances and record/coalesce a painter's-order run.
    pub fn draw_quads(&mut self, f: impl FnOnce(&mut QuadLayer)) {
        let start = self.quads.len();
        f(&mut self.quads);
        let end = self.quads.len();
        self.record_run(LayerId::Quad, start, end);
    }

    /// Stage one or more text glyph instances and record/coalesce a painter's-order run.
    pub fn draw_text(&mut self, f: impl FnOnce(&mut TextLayer)) {
        let start = self.text.len();
        f(&mut self.text);
        let end = self.text.len();
        self.record_run(LayerId::Text, start, end);
    }

    fn record_run(&mut self, layer: LayerId, start: u32, end: u32) {
        assert!(
            end >= start,
            "Scene layer callback shrunk batch ({start} -> {end}) for {layer:?}",
        );
        if end == start {
            return;
        }
        if let Some(last) = self.runs.last_mut() {
            if last.layer == layer && last.range.end == start {
                last.range.end = end;
                return;
            }
        }
        self.runs.push(DrawRun {
            layer,
            range: start..end,
        });
    }

    /// Upload staged data and dirty caches for every render layer.
    pub(crate) fn upload_all(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        self.quads.upload(device, queue);
        self.text.upload(device, queue);
    }

    /// Replay all recorded draw runs into `pass` in exact painter's order.
    pub(crate) fn replay(&self, pass: &mut wgpu::RenderPass<'_>) {
        for run in &self.runs {
            match run.layer {
                LayerId::Quad => self.quads.draw_range(pass, run.range.clone()),
                LayerId::Text => self.text.draw_range(pass, run.range.clone()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Srgb;
    use crate::quad::QuadInstance;
    use crate::text::FontFace;

    #[test]
    fn scene_coalesces_adjacent_runs_and_preserves_interleaved_painters_order() {
        let mut scene = Scene::new_headless();
        let white = Srgb::from_hex(0xFFFFFF).opaque();
        let rect = QuadInstance::rect(0.0, 0.0, 20.0, 10.0, white);

        // Consecutive quad draws coalesce into 0..2; empty callback records no run.
        scene.draw_quads(|q| q.push(rect));
        scene.draw_quads(|_| {});
        scene.draw_quads(|q| q.push(rect));
        // Interleaved text starts a new run; returning to quads starts a third run.
        scene.draw_text(|t| {
            t.push_text(0.0, 0.0, "Hi", 12.0, FontFace::UiRegular, 2.0, white, ClipRect::UNCLIPPED);
        });
        scene.draw_quads(|q| q.push(rect));

        let text_len = scene.text().len();
        assert_eq!(text_len, 2);
        assert_eq!(
            scene.runs,
            vec![
                DrawRun { layer: LayerId::Quad, range: 0..2 },
                DrawRun { layer: LayerId::Text, range: 0..2 },
                DrawRun { layer: LayerId::Quad, range: 2..3 },
            ]
        );
        assert_eq!(scene.quads().instances().len(), 3);

        scene.clear();
        assert!(scene.runs.is_empty());
        assert_eq!(scene.quads().len(), 0);
        assert_eq!(scene.text().len(), 0);
    }
}

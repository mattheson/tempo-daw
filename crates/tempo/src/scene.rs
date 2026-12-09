//! Painter's-order multi-shader [`Scene`] and [`GpuLayer`] plugin trait.
//!
//! # Responsibilities & Boundaries
//! Decouples UI painting ([`crate::ui::PaintCx`]) and [`crate::gpu::GpuState`] from concrete
//! shader pipelines. Each visual primitive (quads, text, waveforms, scopes) implements
//! [`GpuLayer`] in its own module, registers once during GPU startup via [`GpuInitCx`], and
//! records batched draw runs into [`Scene`] in exact painter's order.
//!
//! # Thread Contract
//! **Main thread only.**
//!
//! # Frame Pipeline
//! ```text
//! Scene::clear()
//!   ─▶ UI / canvas callbacks push via Scene::draw_on::<L>(...)
//!        └─ records & coalesces DrawRun { layer_idx, range }
//!   ─▶ Scene::upload_all(&device, &queue)
//!   ─▶ Scene::replay(&mut render_pass)  ──► exact painter's-order draw calls
//! ```

use std::any::{Any, TypeId, type_name};
use std::ops::Range;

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

/// GPU resources provided when registering [`GpuLayer`]s at startup.
pub struct GpuInitCx<'a> {
    pub device: &'a wgpu::Device,
    pub surface_format: wgpu::TextureFormat,
    /// Shared `@group(0)` bind group layout containing per-frame viewport uniforms at `@binding(0)`.
    ///
    /// Bound once per render pass by the renderer; layers place their own resources in `@group(1)`.
    pub frame_bgl: &'a wgpu::BindGroupLayout,
}

/// Self-contained GPU primitive owning its WGSL pipeline, per-frame CPU batch, and GPU buffers.
pub trait GpuLayer: Any {
    fn as_any(&self) -> &dyn Any;
    fn as_any_mut(&mut self) -> &mut dyn Any;

    /// Clear per-frame CPU instance staging before a new frame is recorded.
    fn clear(&mut self);

    /// Number of instances currently staged for this frame.
    fn len(&self) -> u32;

    /// Stream staged CPU instances (and any dirty caches like glyph atlases) to the GPU.
    fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue);

    /// Emit draw call(s) for staged instances `range` inside the active render pass.
    ///
    /// `@group(0)` is already bound to the frame uniforms; layers bind their own resources at `@group(1)`.
    fn draw_range(&self, pass: &mut wgpu::RenderPass<'_>, range: Range<u32>);
}

struct LayerEntry {
    type_id: TypeId,
    layer: Box<dyn GpuLayer>,
}

/// Contiguous slice of instances within one registered [`GpuLayer`] to draw in painter's order.
#[derive(Clone, Debug, PartialEq, Eq)]
struct DrawRun {
    layer_idx: usize,
    range: Range<u32>,
}

/// Ordered collection of registered [`GpuLayer`]s and painter's-order draw runs for one frame.
#[derive(Default)]
pub struct Scene {
    layers: Vec<LayerEntry>,
    runs: Vec<DrawRun>,
}

impl Scene {
    /// Register a concrete [`GpuLayer`] once (panics if the same layer type is already registered).
    pub fn register<L: GpuLayer>(&mut self, layer: L) {
        let type_id = TypeId::of::<L>();
        assert!(
            !self.layers.iter().any(|e| e.type_id == type_id),
            "duplicate GpuLayer registration: {}",
            type_name::<L>(),
        );
        self.layers.push(LayerEntry {
            type_id,
            layer: Box::new(layer),
        });
    }

    /// Clear all recorded draw runs and every registered layer's per-frame staging buffer.
    pub fn clear(&mut self) {
        self.runs.clear();
        for entry in &mut self.layers {
            entry.layer.clear();
        }
    }

    /// Borrow a registered [`GpuLayer`] immutably (panics if unregistered).
    #[allow(dead_code)]
    pub fn layer<L: GpuLayer>(&self) -> &L {
        let idx = self.layer_index::<L>();
        self.layers[idx]
            .layer
            .as_any()
            .downcast_ref::<L>()
            .expect("TypeId matched GpuLayer downcast")
    }

    /// Borrow a registered [`GpuLayer`] mutably without recording a draw run (e.g. for text
    /// measurement or cache maintenance). Panics if unregistered.
    #[allow(dead_code)]
    pub fn layer_mut<L: GpuLayer>(&mut self) -> &mut L {
        let idx = self.layer_index::<L>();
        self.layers[idx]
            .layer
            .as_any_mut()
            .downcast_mut::<L>()
            .expect("TypeId matched GpuLayer downcast")
    }

    /// Append one or more instances to layer `L` and record/coalesce a painter's-order draw run.
    ///
    /// Panics if `L` was not registered via [`Scene::register`] or if `f` shrinks `L`'s batch.
    pub fn draw_on<L: GpuLayer>(&mut self, f: impl FnOnce(&mut L)) {
        let layer_idx = self.layer_index::<L>();
        let layer = self.layers[layer_idx]
            .layer
            .as_any_mut()
            .downcast_mut::<L>()
            .expect("TypeId matched GpuLayer downcast");

        let start = layer.len();
        f(layer);
        let end = layer.len();
        assert!(
            end >= start,
            "GpuLayer::draw_on callback shrunk batch ({} -> {}) for {}",
            start,
            end,
            type_name::<L>(),
        );
        if end == start {
            return;
        }

        if let Some(last) = self.runs.last_mut() {
            if last.layer_idx == layer_idx && last.range.end == start {
                last.range.end = end;
                return;
            }
        }
        self.runs.push(DrawRun {
            layer_idx,
            range: start..end,
        });
    }

    /// Upload staged data for every registered layer with non-empty instances (or dirty caches).
    pub(crate) fn upload_all(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        for entry in &mut self.layers {
            entry.layer.upload(device, queue);
        }
    }

    /// Replay all recorded draw runs into `pass` in exact painter's order.
    pub(crate) fn replay(&self, pass: &mut wgpu::RenderPass<'_>) {
        for run in &self.runs {
            self.layers[run.layer_idx]
                .layer
                .draw_range(pass, run.range.clone());
        }
    }

    fn layer_index<L: GpuLayer>(&self) -> usize {
        let target = TypeId::of::<L>();
        self.layers
            .iter()
            .position(|e| e.type_id == target)
            .unwrap_or_else(|| panic!("unregistered GpuLayer: {}", type_name::<L>()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct LayerA(Vec<u32>);
    #[derive(Default)]
    struct LayerB(Vec<u32>);

    macro_rules! impl_mock_layer {
        ($ty:ty) => {
            impl GpuLayer for $ty {
                fn as_any(&self) -> &dyn Any {
                    self
                }
                fn as_any_mut(&mut self) -> &mut dyn Any {
                    self
                }
                fn clear(&mut self) {
                    self.0.clear();
                }
                fn len(&self) -> u32 {
                    self.0.len() as u32
                }
                fn upload(&mut self, _: &wgpu::Device, _: &wgpu::Queue) {}
                fn draw_range(&self, _: &mut wgpu::RenderPass<'_>, _: Range<u32>) {}
            }
        };
    }

    impl_mock_layer!(LayerA);
    impl_mock_layer!(LayerB);

    #[test]
    fn scene_coalesces_adjacent_runs_and_preserves_interleaved_painters_order() {
        let mut scene = Scene::default();
        scene.register(LayerA::default());
        scene.register(LayerB::default());

        // Consecutive draws to LayerA coalesce into 0..2; empty callback records no run.
        scene.draw_on::<LayerA>(|a| a.0.push(1));
        scene.draw_on::<LayerA>(|_| {});
        scene.draw_on::<LayerA>(|a| a.0.push(2));
        // Interleaved LayerB starts a new run; returning to LayerA starts a third run.
        scene.draw_on::<LayerB>(|b| b.0.extend([10, 20, 30]));
        scene.draw_on::<LayerA>(|a| a.0.push(3));

        assert_eq!(
            scene.runs,
            vec![
                DrawRun { layer_idx: 0, range: 0..2 },
                DrawRun { layer_idx: 1, range: 0..3 },
                DrawRun { layer_idx: 0, range: 2..3 },
            ]
        );
        assert_eq!(scene.layer::<LayerA>().0, vec![1, 2, 3]);
        assert_eq!(scene.layer::<LayerB>().0, vec![10, 20, 30]);

        scene.clear();
        assert!(scene.runs.is_empty());
        assert!(scene.layer::<LayerA>().0.is_empty());
        assert!(scene.layer::<LayerB>().0.is_empty());
    }

    #[test]
    #[should_panic(expected = "duplicate GpuLayer registration")]
    fn scene_rejects_duplicate_layer_registration() {
        let mut scene = Scene::default();
        scene.register(LayerA::default());
        scene.register(LayerA::default());
    }

    #[test]
    #[should_panic(expected = "unregistered GpuLayer")]
    fn scene_panics_on_unregistered_layer() {
        let mut scene = Scene::default();
        scene.draw_on::<LayerA>(|a| a.0.push(1));
    }
}

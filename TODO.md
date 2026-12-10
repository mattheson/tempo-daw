# Tempo — Roadmap & Todos

Guiding principle: ship **playable, usable milestones** built on a clean headless core (`tempo-core`: `model`, `dsp`, `engine`) and native macOS Metal GUI (`tempo`) with zero throwaway prototypes.

See [prototype/docs/graphics-and-architecture-notes.md](prototype/docs/graphics-and-architecture-notes.md) for graphics, `wgpu`, and runtime architecture details.

---

## Up Next / Polish Todos

- [ ] **Redesign track header (`crates/tempo/src/arrangement/track_headers.rs`):** rethink and redo the look, layout, and feel of the track header (track name, gain control, meter, mute/solo pills, track hue indicator).
- [ ] **Revisit clip body click behavior (`crates/tempo/src/arrangement/clip.rs`):** decide whether clicking the waveform area below the clip title bar should only place the insert marker (without selecting the clip) and how `Cmd+E` split should target clips when unselected.
- [ ] **Multi-file Finder drag-and-drop import:** extend `macos/view.rs` + `app/import.rs` to preview and drop multiple files at once (stack vertically across tracks by default, with a modifier key to lay them out end-to-end on one track).
- [ ] **UI arena alternative (Zed-style drop-aware `ArenaBox<dyn Element>`):** current `crates/tempo/src/ui/` uses a safe flat-`Vec<Node<S>>` closed-enum `UiTree` with intrusive child links + reused `InteractionState`/layout scratch buffers. If we ever want open `trait Element` + return-value `.child(...)` composition without per-element heap allocs (and without `bumpalo`'s `Drop`-leak footgun), revisit a chunked drop-tracking slab arena like GPUI's `ElementArena` (also covers boxed `on_click`/`canvas` closures).
- [ ] **Unit newtypes & half-open spans in `tempo-core`:** when building `crates/tempo-core`, enforce domain units at compile time (`Tick(u64)`, `Sample(u64)`, `AssetSample(u64)`, `Db(f32)` vs linear `Gain(f32)`) and represent clip/loop/viewport spans as half-open `Range<Tick>` intervals. Also keep in mind Codex's Step 7/8 notes: `App::shutdown()` called from `applicationWillTerminate:`, and explicit drag-target lifetime + `on_drag_end`/`on_drag_cancel` hooks for model-backed clip/fader edits.
- [ ] **Windows thread stack size (bump 1 MB → 8 MB):** Windows defaults to a 1 MB main-thread stack (vs. 8 MB on macOS/Linux). When adding Windows support, bump the main thread stack to 8 MB via linker flag (`/STACK:8388608` for MSVC / `-Wl,--stack,8388608` for GNU in `build.rs` or `.cargo/config.toml`) and pass explicit `.stack_size(8 * 1024 * 1024)` for any deep-recursion worker threads if needed.

---

## Milestone 1 — Arrangement View (`tempo-model` + `tempo-gfx`)

**Deliverable:** A 120 Hz, zoomable/pannable arrangement canvas with tracks, a beat/bar ruler, and draggable/trimmable/snappable audio clips showing real GPU waveforms.

### `tempo-model` (Pure Rust, UI- & Audio-Agnostic)
- [x] Define musical time representation (`Tick(i64)` / high-res PPQN) and `TempoMap` conversions (never store timeline positions in pixels).
- [x] Define core project model: `Project`, `Track` (id, name, color, gain, pan, mute, solo), `AudioAssetId`, `AudioClip` (`start_tick`, `length_ticks`, `source_offset_samples`, `gain`), `LoopRegion`.
- [x] Define typed `Command`s for clip/track edits (move, trim, duplicate, delete, mute/solo) with clean boundaries for future undo/redo.
- [x] Shared immutable audio asset decoding (`symphonia` → planar `Arc<AudioData>`) so `tempo-gfx` and `tempo-engine` share decoded PCM zero-copy.

### `tempo-gfx` (`wgpu` + `winit`, 120 Hz)
- [x] Implement Shader 1: Instanced SDF `QuadInstance` pipeline (`STORAGE` buffer + `draw(0..6, 0..N)` + per-quad `clip_rect`).
- [x] Implement `Viewport` camera (`Tick ↔ logical px`, horizontal zoom around cursor, horizontal/vertical pan, adaptive beat/bar grid snapping).
- [x] Render arrangement layout: track lanes, track headers, top beat/bar ruler, playhead cursor, and clips.
- [x] Interaction: mouse hit-testing, clip selection, drag-to-move, edge drag-to-trim, duplicate, delete, draggable gain bars, drag-and-drop audio files.
- [x] Implement Shader 4: Minimal `R8Unorm` glyph atlas (`fontdue`/`swash`) for bar numbers, BPM, and track names.
- [x] Implement Shader 2: Compute shader waveform `(min, max)` mipmap pyramid (`808.wav` + loaded clips) rendered inside arrangement clips.

---

## Milestone 2 — Basic Audio Tracks (`tempo-dsp` + `tempo-engine`)

**Deliverable:** Hit `Space` to play back the arrangement in realtime with a smooth 120 Hz interpolated playhead, track mute/solo/gain/pan, live peak meters, and offline `.wav` bounce.

### `tempo-dsp` (Pure DSP, Zero Threads / I/O)
- [x] Planar `AudioBuffer` / `AudioBlock` views with fixed max internal block size (e.g., 64 or 128 frames).
- [x] Parameter `Smoother` (de-zippering for gain/pan) and clip micro-fades (2–5 ms edge ramps to prevent clicks when chopping).
- [x] Master `Sanitizer` (NaN/Inf guard, DC blocker, safety ceiling + clip indicator) and FTZ/DAZ denormal hygiene.

### `tempo-engine` (Hard RT, Zero-Alloc / Zero-Lock / Zero-Drop)
- [x] Pull-based `Engine::process(&mut AudioBlock)` core shared by realtime playback, offline bounce, and deterministic unit tests.
- [x] `Transport` clock with loop-boundary block splitting so downstream playback always sees monotonic time.
- [x] Lock-free communication (`spsc` command ring buffer, immutable `ArrangementSnapshot` swap, deferred `DropQueue` GC thread so audio thread never frees memory or drops last `Arc<AudioData>`).
- [x] Multi-track audio clip playback with sample-rate ratio interpolation (when clip SR ≠ output SR) and per-track gain/pan/mute/solo.
- [x] Thin `cpal` I/O adapter (interleave/deinterleave only at the boundary, `catch_unwind` fault guard).
- [x] Audio → UI telemetry: triple-buffered `TransportTelemetry` (with host timestamp for stutter-free 120 Hz playhead interpolation) + atomic peak-hold / RMS track meters wired into `tempo-gfx`.
- [x] Offline `.wav` bounce (`EXPORT` / `Cmd+Shift+R`) using the exact same `AudioRenderer::render_block` loop.

---

## Milestone 3 — Arrangement Polish & Mixing Graph

- [x] Loop brace in the ruler (drag to set/toggle loop region).
- [x] Clip split at insert marker (`Cmd+E`); still todo: clip fade-in/out handles, per-clip gain UI.
- [ ] Multi-file drag-and-drop import (tracked in *Up Next* above).
- [ ] Compiled audio graph (`ExecutionPlan` + `BufferPool` + persistent generational `NodeArena`) enabling glitch-free live rewiring without resetting audio tails.
- [ ] Track insert FX chains, buses/sends, and automatic Plugin Delay Compensation (PDC).
- [ ] Built-in core effects in `tempo-dsp` (EQ/filter, delay, reverb, compressor) + ping-pong phosphor oscilloscope / vectorscope (Shader 3).
- [ ] Hybrid RAM-vs-disk streaming (`AudioAsset::{InMemory, Streamed}`): keep short clips (`<= 15-30s`) in RAM and stream longer stems via fixed `65,536`-frame chunks on a background disk reader thread, with ~50–100 ms pinned RAM pre-roll at clip `source_offset` / `LoopRegion.start`, proxy PCM cache for sample-accurate compressed seeking, and lock-free chunk swaps + deferred GC drops (keep `AudioRenderer` reading through an `AudioAsset` sample-access helper so `Project`/`Command`/UI stay untouched).
- [ ] Streaming chunked GPU waveform peak cache: reserve a reusable 64 MiB GPU staging buffer to compute and cache the persistent mipmap pyramid in chunks (supporting multi-hour stems and disk-cached `.peaks` files), uploading only the tiny visible raw-PCM window on demand when zoomed in to sample level (`< 32 spp`).

---

## Milestone 4 — Automation, MIDI, Synths & Plugins

- [ ] Automation lanes rendered with Shader 3 analytical Bezier curves + sample-accurate parameter ramps.
- [ ] MIDI tracks, zoomable piano roll, QWERTY/MIDI controller input & recording.
- [ ] Built-in polyphonic synth (`PolyBLEP`, ADSR, resonant filter) and pitched sampler.
- [ ] Plugin hosting: CLAP first (clean Rust ABI), optional VST3/AU + out-of-process crash isolation later.
- [x] Undo/redo command history (`app/undo.rs` + `InteractiveSession`); still todo: append-only autosave log and diffable project serialization.

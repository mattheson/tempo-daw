# Tempo DAW — Roadmap & Milestones

Guiding principle: ship **playable, usable milestones** built on the real three-plane architecture (`tempo-model`, `tempo-gfx`, `tempo-dsp` / `tempo-engine`) with zero throwaway prototypes.

See [docs/graphics-and-architecture-notes.md](docs/graphics-and-architecture-notes.md) for graphics, `wgpu`, and runtime architecture details.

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
- [ ] Clip editing tools: slice/split at playhead, clip fade-in/out handles, clip gain.
- [ ] Multi-file drag-and-drop import (default vertical stacking across tracks, with modifier option to place horizontally end-to-end on one track).
- [ ] Compiled audio graph (`ExecutionPlan` + `BufferPool` + persistent generational `NodeArena`) enabling glitch-free live rewiring without resetting audio tails.
- [ ] Track insert FX chains, buses/sends, and automatic Plugin Delay Compensation (PDC).
- [ ] Built-in core effects in `tempo-dsp` (EQ/filter, delay, reverb, compressor) + ping-pong phosphor oscilloscope / vectorscope (Shader 3).
- [ ] Disk read-ahead streaming thread for long stems/recordings.
- [ ] Streaming chunked GPU waveform peak cache: reserve a reusable 64 MiB GPU staging buffer to compute and cache the persistent mipmap pyramid in chunks (supporting multi-hour stems and disk-cached `.peaks` files), uploading only the tiny visible raw-PCM window on demand when zoomed in to sample level (`< 32 spp`).

---

## Milestone 4 — Automation, MIDI, Synths & Plugins

- [ ] Automation lanes rendered with Shader 3 analytical Bezier curves + sample-accurate parameter ramps.
- [ ] MIDI tracks, zoomable piano roll, QWERTY/MIDI controller input & recording.
- [ ] Built-in polyphonic synth (`PolyBLEP`, ADSR, resonant filter) and pitched sampler.
- [ ] Plugin hosting: CLAP first (clean Rust ABI), optional VST3/AU + out-of-process crash isolation later.
- [ ] Undo/redo command history, append-only autosave log, and diffable project serialization.

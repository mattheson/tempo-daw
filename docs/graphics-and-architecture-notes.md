# Tempo DAW — Graphics, `wgpu`, & Runtime Architecture Notes

Consolidated notes, mental models, architectural decisions, and prior-art pointers from our initial graphics and system-design exploration.

Related workspace artifacts created alongside these notes:
- `notes/tempo-wgpu-project-guide.pdf` — 8-page visual architecture spec and 5-milestone renderer roadmap
- `notes/sdf.html` — First-principles MathJax derivation and geometric diagrams for 2D SDFs
- `crates/graphics/src/main.rs` — Working `wgpu 30` + `winit 0.30` anti-aliased circle SDF baseline

---

## 1. High-Level DAW Architecture & Decoupling

### Three-Plane Separation
To keep a DAW maintainable, fast, and extensible, strictly separate the real-time audio core, the GPU presentation layer, and the application/project state:

1. **Real-Time Audio Kernel (`tempo-engine` / `tempo-dsp`) — Hard RT, Zero-Alloc**
   - Audio I/O, compiled DAG execution schedule, buffer pool, automatic Plugin Delay Compensation (PDC), sample-accurate MIDI/MPE scheduling, and plugin hosting (CLAP first for clean Rust bindings, plus VST3/AU for adoption).
   - **Hard rules:** zero heap allocations, zero mutex locks, zero drops/deallocations on the audio thread (reclaim swapped graph snapshots on a background GC thread).
2. **GPU Presentation Kernel (`tempo-gfx`) — 120 Hz, `wgpu`-Only**
   - Thin, stateless/data-driven 2D renderer built directly on `wgpu` + `winit`.
   - Does not own DAW domain logic—it consumes flat instance buffers, audio mipmap pyramids, and live telemetry (atomics / `crates/spsc` ring buffer) and emits frames at 120 Hz.
3. **Project Model & Control Plane (`tempo-model`)**
   - Tracks, clips, MIDI/automation events, routing topology, typed `Command`s, undo/redo history, diffable serialization, and UI/interaction state.
   - Communicates with the audio thread strictly via lock-free queues (`crates/spsc`) and atomic snapshots; UI stalls or minimizes never affect audio playback (stale visualization frames are simply dropped).

**Why this matters:** Decoupling `tempo-gfx` from `tempo-engine` and `tempo-model` means graphics work never blocks audio engine progress, and the renderer can evolve independently without rewriting audio code.

---

## 2. Minimal-Dependency 2D DAW Renderer (`wgpu`)

### Why Custom `wgpu` Works for a DAW
Most 3D GPU tutorials cover depth buffers, perspective matrices, mesh loaders, and lighting—none of which a DAW needs. Conversely, full general-purpose desktop UI frameworks carry heavy dependencies and fight 120 Hz custom canvases.

A pro 2D DAW renderer (similar in spirit to Zed's `GPUI` or Ableton's canvas) reduces to **just 4–5 tiny WGSL shaders** over flat storage buffers:

1. **Shader 1 — Instanced SDF Quads (`QuadInstance`)**
   - Draws ~80% of the entire UI in one draw call: tracks, clips, MIDI notes, beat grid lines, playhead, mixer faders, peak meters, buttons, circular handles, borders.
   - Carrying a per-quad `clip_rect` (`[min_x, min_y, max_x, max_y]`) in the instance struct and discarding out-of-bounds fragments in the shader avoids splitting draw calls with hardware `set_scissor_rect`.
   - Packed cleanly to 80 bytes (five 16-byte aligned `vec4` lanes): `bounds`, `fill_color`, `border_color`, `clip_rect`, `style (radius, border_width, pad, pad)`. 10,000 quads = 800 KB/frame (< 0.05 ms on Apple Silicon unified memory).
2. **Shader 2 — Compute Mipmap Waveform Renderer**
   - Upload raw Level-0 PCM (`f32`) once on load (e.g. `808.wav`).
   - Run a `wgpu` **compute shader** to reduce samples into a multi-level `(min, max)` peak pyramid (16×, 64×, 256×, 1024×, 4096× — only ~16% memory overhead, preserving asymmetric waveforms and DC offsets).
   - Fragment shader picks mip level from `samples_per_pixel` for `O(1)` envelope reads when zoomed out, and seamlessly transitions to raw Level-0 PCM linear/Catmull-Rom interpolation below ~2 samples/px.
3. **Shader 3 — Analytical Curves & Live Scopes**
   - Instanced tight bounding boxes evaluating pixel-to-curve distance (quadratic/subdivided cubic Beziers) for automation lanes and modular routing cables.
   - **Ping-pong offscreen textures (`Tex A` ↔ `Tex B`)** with `RENDER_ATTACHMENT | TEXTURE_BINDING`: copy previous frame scaled by a decay factor (e.g. `0.90`), draw fresh audio trace on top with additive blending, swap handles each frame (zero copies) for an analog phosphor oscilloscope or stereo Lissajous vectorscope.
4. **Shader 4 — Minimal Text via Single Glyph Atlas**
   - Rasterize glyphs on demand at exact physical pixel size on CPU (`fontdue` or `swash`) into a single `R8Unorm` GPU texture atlas (shelf/row packing), rendered as instanced textured quads tinted with RGBA.
   - Gives crisp small UI text (ruler ticks, track headers, BPM, dB scales) without a heavy text layout stack.

**Minimal Dependency Footprint:** `wgpu`, `winit`, `pollster` (or a tiny custom `block_on`), `bytemuck` (later for zero-copy struct casting), and `fontdue`/`swash` when adding text.

---

## 3. `wgpu` & WGSL Mental Model (Condensed Reference)

### Core Types & Lifecycle
- **`Instance` & `Adapter`**: Driver discovery + physical GPU selection. Create the `Surface` *before* calling `request_adapter`, and pass `compatible_surface: Some(&surface)`. Leave `apply_limit_buckets: false` (that's a browser anti-fingerprinting option).
- **`Device` vs. `Queue`**: `Device` is the factory/allocator (buffers, textures, pipelines, bind groups); `Queue` streams data (`write_buffer`, `write_texture`), submits command buffers (`submit`), and presents frames (`present`).
- **Async Command Model**: Calls like `pass.draw(...)` do *not* execute on the GPU immediately—they serialize commands into a CPU-side `CommandEncoder`. GPU execution starts asynchronously only when `queue.submit([encoder.finish()])` is called.
- **Persistent Resources**: Compile `RenderPipeline` / `ComputePipeline` once at startup. Pre-allocate persistent `STORAGE | COPY_DST` buffers (doubling capacity like `Vec` if exceeded) and stream per-frame updates via `queue.write_buffer`.

### The 4 Coordinate Spaces
Keep these strictly distinct in Rust:
1. **Timeline Space** `(beats, track_idx)` — zoom-invariant musical model.
2. **Logical Pixels** `(0, 0)` top-left → `(W, H)` — DPI-independent layout and mouse hit-testing (divide `winit` physical cursor positions by `scale_factor`).
3. **Clip Space / NDC** `(x, y, z, w)` — `x, y ∈ [-1, +1]` with **Y-axis flipped** (`+1` top, `-1` bottom).
   - Fixed hardware divides `(x, y, z)` by `w` (perspective scaling). In 2D, set `z = 0.0` (must stay in `[0.0, 1.0]` or hardware clips it away!) and `w = 1.0` (disables scaling).
4. **Physical Pixels** `logical * scale_factor` (2× on macOS Retina) — actual swapchain `SurfaceConfiguration` dimensions and `@fragment`'s `@builtin(position).xy`.

### WGSL I/O Channels & Stage Contracts
Rust and WGSL never share variable names or structs—everything binds by numeric slots and matching byte layouts:

| Stage | Primary Inputs | Primary Outputs | Side-Effect Writes |
| :--- | :--- | :--- | :--- |
| **`@vertex`** | `@builtin(vertex_index)`, `@builtin(instance_index)`, optional vertex buffer `@location(n)` | **Required:** `@builtin(position)` (clip-space `vec4<f32>`) + optional `@location(n)` varyings | No |
| **`@fragment`** | `@builtin(position)` (**physical pixel center** `(px + 0.5, py + 0.5)`) + interpolated `@location(n)` | `@location(0)` (`vec4<f32>` RGBA to color attachment 0) | No (can `discard`) |
| **`@compute`** | `@builtin(global_invocation_id)` (`vec3<u32>`) | None (void) | **Yes** (`var<storage, read_write>` or storage textures) |

- **Rasterizer Interpolation:** Floating-point `@location(n)` outputs emitted by `@vertex` are automatically linearly interpolated across every pixel inside the triangle. Integer `@location(n)` outputs (e.g. `u32` instance IDs) require `@interpolate(flat)`.
- **Vertex Pulling (`buffers: &[]`):** Calling `pass.draw(0..3, 0..1)` with an oversized fullscreen triangle `(-1, -1), (3, -1), (-1, 3)` triggers 1 fragment invocation per screen pixel with zero vertex buffers. Scaling to `pass.draw(0..6, 0..N)` uses `instance_index` to index `quads[]` and `vertex_index` (`0..5`) to pick the 6 corners of 2 triangles per quad.

### Groups, Bindings, Buffers & Hardware Reality
- **Why `(group, binding)`:** `@group(g)` groups resources by **update frequency** (e.g., group 0 = per-frame globals bound once; group 1 = per-track/per-clip waveform buffer swapped between draws). `@binding(b)` is the slot index inside the group.
- **3-Step Rust Contract:**
  1. `BindGroupLayout` → `PipelineLayout` *(startup)*: Declares resource types and stage visibility (`VERTEX | FRAGMENT | COMPUTE`)—no concrete buffers yet.
  2. `BindGroup` *(when buffers are created/reallocated)*: Binds actual `Buffer` / `TextureView` / `Sampler` handles. Writing new bytes via `queue.write_buffer` into an existing buffer does **not** require recreating the `BindGroup`.
  3. `pass.set_bind_group(g, &bg, &[])` *(per frame)*: Attaches the concrete group before `draw` / `dispatch_workgroups`.
- **`var<uniform>` vs. `var<storage>`:**
  - `UNIFORM`: Read-only, 64 KB guaranteed max, fixed size. Because all threads read identical bytes, Apple Silicon's Metal/LLVM compiler pre-loads uniforms into **broadcast scalar registers** (zero per-pixel memory loads, zero vector-register pressure).
  - `STORAGE`: Huge, supports runtime-sized arrays (`arrayLength`). Lowered to a 64-bit GPU pointer + length in the bind-group argument table, using general cached device loads.
- **Compiler Stack on macOS:** `WGSL → naga IR (Rust) → Metal Shading Language (MSL) → Apple AIR (LLVM) → Native AGX GPU ISA`. In MSL, `@group(0) @binding(0) var<uniform> u: Uniforms` becomes an implicit `constant Uniforms& u [[buffer(0)]]` pointer parameter. On Apple Silicon unified memory, CPU and GPU share physical DRAM with no PCIe copy.
- **Alignment & The Silent ABI Trap:**
  - WGSL alignments: `f32`/`u32` = 4B, `vec2` = 8B, `vec4` = 16B, and **`vec3` = 16B** (even though it is 12B wide!). Struct alignment = max field alignment, and struct size rounds up to a multiple of its alignment.
  - **Total-size mismatch** (e.g., 12B Rust buffer vs. 16B WGSL struct) → loud `wgpu` validation panic at `encoder.finish()`.
  - **Internal field-offset mismatch** (e.g., `f32` followed by `vec2<f32>` in a 16B buffer: Rust puts `[f32; 2]` at offset 4, WGSL puts `vec2` at offset 8) → **silent garbage floats, zero errors**. Always order fields largest-alignment-first (`vec4` → `vec2` → `f32`), avoid `vec3`, and use explicit `_pad` fields (also required for `bytemuck::Pod`).
- **Blending & sRGB:** Use an `*Srgb` surface format (e.g. `Bgra8UnormSrgb`) + `BlendState::ALPHA_BLENDING` so anti-aliased SDF edges composite in physically linear light without dark fringes, and hardware gamma-encodes on output.
- **Compute Barriers:** Encoding a `ComputePass` followed by a `RenderPass` in the same `CommandEncoder` inserts the required GPU memory barrier automatically.
- **Zero-Flash Window Startup (macOS):** Create the `winit` window with `.with_visible(false)`, initialize `GpuState` (hiding Metal + shader compile latency), call `gpu.render()` + `gpu.device.poll(PollType::wait_indefinitely())`, then call `window.set_visible(true)`.
- **`wgpu 30` Specifics Observed:** `surface.get_current_texture()` returns `CurrentSurfaceTexture` enum; presentation uses `queue.present(frame)`; `SurfaceConfiguration` requires `color_space: SurfaceColorSpace::Auto`; `RenderPipelineDescriptor` uses `multiview_mask: None`; `PipelineLayoutDescriptor` takes `bind_group_layouts: &[Option<&BindGroupLayout>]` and `immediate_size: 0`.
- **Debugging Secret Weapon (macOS):** Launch under Xcode or set `METAL_CAPTURE_ENABLED=1` to use **Xcode Metal Frame Capture**—inspect every draw call, raw storage buffer bytes, bound textures, and fragment outputs.

---

## 4. Signed Distance Functions (SDFs) Cheat Sheet

Full derivations and diagrams live in `notes/sdf.html`.

- **Definition:** $d(\mathbf{p})$ returns the shortest Euclidean distance from pixel $\mathbf{p}$ to the shape boundary:
  - $d < 0$: inside, $d = 0$: exact edge, $d > 0$: outside.
- **Circle:** $d_{\text{circle}}(\mathbf{p}, r) = \|\mathbf{p}\| - r$.
- **Branchless Axis-Aligned Box** (half-size $\mathbf{b} = (b_x, b_y)$, folded vector $\mathbf{q} = |\mathbf{p}| - \mathbf{b}$):
  $$d_{\text{box}}(\mathbf{p}, \mathbf{b}) = \|\max(\mathbf{q}, \mathbf{0})\| + \min(\max(q_x, q_y), 0)$$
  The first term handles all 3 exterior regions (corner, right, top) and is 0 inside; the second term handles the interior (least negative distance to nearest edge) and is 0 outside. Branchless = zero SIMD warp divergence.
- **Rounded Box (Shrink-Then-Inflate):** Subtracting $r$ from any exact SDF shifts flat edges out by $r$ and rounds every $90^\circ$ corner into a circular arc of radius $r$. To keep outer half-size equal to $\mathbf{b}$:
  $$d_{\text{rbox}}(\mathbf{p}, \mathbf{b}, r) = d_{\text{box}}(\mathbf{p}, \mathbf{b} - (r, r)) - r$$
  *(Pick per-corner $r$ from the signs of $p_x, p_y$ before taking $|\mathbf{p}|$; clamp $r \le \min(b_x, b_y)$.)*
- **Anti-Aliasing:** In physical pixels, $\alpha = 1 - \text{smoothstep}(-0.5, +0.5, d)$. In logical pixels, use half-width $0.5 / \text{scale\_factor}$ or `0.5 * fwidth(d)`.
- **Borders, Strokes & Booleans:**
  - Inner border of width $w$: band $-w \le d \le 0$.
  - Hollow outline / ring / knob arc: $|d| - w/2$.
  - Union: $\min(d_A, d_B)$; Intersection: $\max(d_A, d_B)$; Subtraction: $\max(d_A, -d_B)$.

---

## 5. Runtime Malleability, Extensibility, & Trust Model

We explored what an **Emacs / Smalltalk-style malleable DAW** would look like architecturally, and how to handle extensibility + untrusted code cleanly:

### Key Insights
1. **Emacs/Smalltalk power is a *runtime* property, not a syntax property:**
   - Live redefinition, runtime introspection ("inspect any widget, keymap, command, or audio node on screen"), major/minor modes, hooks, and advice do *not* require Lisp syntax (which limits accessibility).
   - Keep a **text-backed live image** (Emacs model: git-trackable files hot-reloaded on eval/save + diffable project data) rather than Smalltalk's opaque binary image.
2. **Solving the 120 Hz UI Paradox:**
   - Never run a slow script loop emitting 10,000 quads every 8 ms. Have the control plane update a retained/dirty scene description on state changes, while binding high-frequency telemetry (playhead, peak/RMS meters, scope buffers) symbolically by ID so Rust + `wgpu` animate them directly at 120 Hz.
3. **Isolation Boundaries Evaluated:**
   - **OS Process + Shared Memory:** Required only if/when isolating crash-prone closed-source third-party native plugins (VST3/AU/CLAP — Bitwig model).
   - **WASM (`wasmtime`):** Strongest in-process adversarial sandbox for untrusted real-time Rust/C++/FAUST DSP (guard-paged linear memory, zero OS syscalls, no `memory.grow` during `process()`, fuel/epoch deadline traps to kill infinite loops, ~80–95% native SIMD speed). Tradeoffs: ~0.5–3s compile loop, boundary marshaling if used for core GUI/state, large crate dependency.
   - **Constrained Bytecode / IR VM (eBPF / Luau / custom VM + optional Cranelift JIT):** Achievable from scratch (~1–2.5k LOC for interpreter) and gives instant Emacs-style live eval. Raw machine-code SFI (NaCl) and safe-Rust-only sandboxing (`#![forbid(unsafe_code)]`) are *not* viable adversarial boundaries.

### Pragmatic Decision for Tempo
**Assume user-level trust on installed extensions and plugins** (the Emacs, Neovim, Blender, Ableton, Reaper, and FL Studio model) instead of building an adversarial security sandbox:
- **Core DAW & extensions stay native Rust** (100% native speed, zero WASM runtime overhead, minimal deps; hot-reloadable native `dylib` extensions via a thin `#[repr(C)]` ABI if desired).
- **Focus on fault hygiene, not security theater:** catch accidental Rust panics at boundaries (`catch_unwind`), sanitize audio outputs (`NaN`/`Inf`/denormals + safety ceiling), maintain an append-only command/autosave log, and add optional out-of-process crash isolation later *only* for flaky third-party C++ VST3/AU plugins.
- Keep the Rust core behind clean **typed Commands, block-processing Audio Graph traits, and Scene submission APIs**, so adding Luau, WASM, a Cranelift DSP DSL, or a custom scripting layer later remains completely non-invasive.

---

## 6. Curated Prior Art for Custom GPU UIs

- **UI Architecture & Layout:**
  - **Ryan Fleury — *"UI" Series* (`rfleury.com`, RAD Debugger):** Hybrid immediate-mode API backed by a cached persistent widget tree keyed by ID + single-shader SDF rendering. *(Top priority read when moving from canvas to full UI.)*
  - **Casey Muratori — *Immediate-Mode GUIs* (2005 talk):** Hot/active widget IDs and drag mouse-capture (essential for faders, knobs, and clip/note resizing).
  - **Nic Barker — *Clay*:** Clean ~5-pass Flexbox-style layout engine walkthrough.
  - **Blender's Tiled Area Splits:** Non-overlapping split-pane UX model (simpler and cleaner than floating window chaos).
- **Production Custom GPU Renderers:**
  - **Zed `GPUI`** (`crates/gpui/src/platform/mac/shaders.metal`): Real 120 Hz Rust IDE rendered with ~6 instanced SDF/shadow/glyph shaders.
  - **Figma Engineering Blog (Evan Wallace):** WebGL anti-aliasing, crisp HiDPI hairlines, infinite zoomable canvases.
  - **Raph Levien / Linebender (`raphlinus.github.io`, `Vello`):** Rust + `wgpu` compute-first 2D vector graphics and reactive UI notes.
- **2D Math & Text:**
  - **Inigo Quilez — *2D Distance Functions* (`iquilezles.org/articles/distfunctions2d`):** Rounded boxes, segments, arcs (rotary knobs), quadratic Beziers.
  - **Evan Wallace — *Fast Rounded Rectangle Shadows* (`madebyevan.com`):** Single-pass analytical `erf` drop shadows.
  - **GPU Text:** Start with CPU rasterization (`fontdue` / `swash`) → single `R8Unorm` texture atlas (`etagere` / shelf packing). Use MSDF only if you ever need arbitrarily scaled/rotated vector symbols.

---

## 7. Current Status & Next Steps (Graphics Track)

- **Done:** You know ~65–70% of all `wgpu` needed for Tempo, and `crates/graphics/src/main.rs` renders a zero-flash, Retina-aware, anti-aliased circle SDF with a uniform buffer and resize handling.
- **Remaining ~30% of `wgpu` to learn hands-on inside Tempo:**
  1. **Instanced `STORAGE` buffers (`QuadInstance` + `draw(0..6, 0..N)`):** Build a zoomable/pannable piano roll & beat grid where clicking places notes.
  2. **Bridge to Audio Engine (`plan.md` Phase 1):** Wire the piano roll to your synth + `crates/spsc` so placed notes play back with an interpolated playhead.
  3. **`ComputePipeline` + `Texture`/`Sampler`:** GPU waveform mipmap pyramid for `808.wav`, ping-pong phosphor oscilloscope, and a minimal `R8Unorm` glyph atlas for bar numbers and track labels.

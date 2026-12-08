(() => {
  const PAGES = [
    { id: "overview", title: "System overview" },
    { id: "journeys", title: "End-to-end journeys" },
    { id: "model-dsp", title: "Model & DSP" },
    { id: "audio-engine", title: "Audio engine" },
    { id: "app-state", title: "App state & viewport" },
    { id: "ui-framework", title: "UI framework" },
    { id: "gpu-renderer", title: "GPU renderer" },
    { id: "macos-shell", title: "macOS shell" },
    { id: "practice", title: "Practice & katas" },
  ];

  const SEARCH_INDEX = [
    { sym: "tempo-core (model / dsp / engine)", page: "overview", desc: "Headless DAW library crate with zero macOS or GPU dependencies" },
    { sym: "Tick / PPQN (960,000)", page: "model-dsp", desc: "Integer musical time and telescoping sample deltas" },
    { sym: "TempoMap", page: "model-dsp", desc: "Tick ↔ seconds ↔ sample conversion without drift" },
    { sym: "Project, AssetStore & Command", page: "model-dsp", desc: "Pure undoable document state, monotonic media pool, overlap punch" },
    { sym: "AudioData::decode_file_cancellable", page: "model-dsp", desc: "Gapless Symphonia decoder with cooperative cancel & sample hygiene" },
    { sym: "Smoother & clip_edge_fade", page: "model-dsp", desc: "One-pole 5ms parameter smoothing and 2.5ms micro-fades" },
    { sym: "sanitize_track_slice & sanitize_slice", page: "model-dsp", desc: "Per-track ±1000 fault isolation + bit-transparent ±1.0 master cap" },
    { sym: "StereoBuffer", page: "model-dsp", desc: "Zero-alloc fixed inline stereo block (128 frames)" },
    { sym: "ArrangementSnapshot", page: "audio-engine", desc: "Immutable per-track grouped clips compiled on UI thread" },
    { sym: "TripleBuffer<T>", page: "audio-engine", desc: "Wait-free compile-time SPSC channel for snapshots, commands, telemetry" },
    { sym: "AudioEngine & TransportCommand", page: "audio-engine", desc: "Lock-free snapshot/seek_tick consumer + live BPM rescaling" },
    { sym: "AudioRenderer", page: "audio-engine", desc: "Zero-alloc pull renderer shared by live audio & WAV bounce" },
    { sym: "Transport::next_slice", page: "audio-engine", desc: "Sub-block loop boundary slicing inlined in renderer.rs" },
    { sym: "render_pos vs playhead_samples", page: "audio-engine", desc: "Dual cursor keeping pause fade-out tails smooth" },
    { sym: "SeekCrossfade", page: "audio-engine", desc: "5ms raised-cosine overlap fade on seek and loop wrap" },
    { sym: "constant_power_pan", page: "audio-engine", desc: "Equal-power cos/sin pan law skipped when settled" },
    { sym: "sample_channel_lerp", page: "audio-engine", desc: "Linear sample-rate conversion inside mix_clip_into_stereo" },
    { sym: "play_fade", page: "audio-engine", desc: "3ms master play/pause de-click envelope" },
    { sym: "AudibleSliceRing & PlayheadEstimator", page: "audio-engine", desc: "DAC-timed slice replay across high output latency, micro-loops & BPM" },
    { sym: "AtomicMeter", page: "audio-engine", desc: "IEEE-754 non-negative fetch_max peak/RMS telemetry" },
    { sym: "AudioHost & run_audio_callback", page: "audio-engine", desc: "CPAL F32/I16 stream wrapper, panic latch, DAC timestamping" },
    { sym: "bounce_snapshot_to_wav", page: "audio-engine", desc: "Cancellable 24-bit WAV export reusing AudioRenderer + TempFileGuard" },
    { sym: "AppState & InteractiveSession", page: "app-state", desc: "Main-thread controller pairing drag state + rollback snapshot" },
    { sym: "AppAction & ActionAvailability", page: "app-state", desc: "Exhaustive Always vs RequiresIdle modal gating for user actions" },
    { sym: "UndoHistory", page: "app-state", desc: "100-entry snapshot history + push-on-tick-1 BPM scroll coalescing" },
    { sym: "ImportManager", page: "app-state", desc: "Zero-I/O Finder hover preload, loading beacon, ghost clip, error badge" },
    { sym: "JobRunner", page: "app-state", desc: "Lazily spawned 2–4 worker pool over mpsc with cancel & dispatch2 wake" },
    { sym: "BounceJob", page: "app-state", desc: "Background bounce status tracking with 3s transient feedback" },
    { sym: "MeterBank & MeterBallistics", page: "app-state", desc: "Per-track + master attack/decay/peak-hold ballistics" },
    { sym: "Viewport & GridLevels", page: "app-state", desc: "Beats ↔ pixels camera, monotonic snap, strict_track_row_at_y" },
    { sym: "Element / Div / Canvas", page: "ui-framework", desc: "4-phase declarative UI tree: measure, arrange, prepaint, paint" },
    { sym: "arrange_children", page: "ui-framework", desc: "Flexbox row/col layout with Grow min_width freezing & shrink overflow" },
    { sym: "InteractionState", page: "ui-framework", desc: "Retained hover, click, drag capture across frame culling" },
    { sym: "render_ui_frame", page: "ui-framework", desc: "Runs layout, prepaint, paint + atlas-rollover repaint" },
    { sym: "SceneBatch & DrawRun", page: "gpu-renderer", desc: "Painter's-order run coalescing for quads, waveforms, text" },
    { sym: "UiRenderer & create_ui_pipeline", page: "gpu-renderer", desc: "Shared @group(0) pipeline factory for live + offscreen Metal frames" },
    { sym: "InstanceBuffer<T>", page: "gpu-renderer", desc: "Exponentially growing storage buffer owning its @group(0) bind group" },
    { sym: "QuadPipeline / quad.wgsl", page: "gpu-renderer", desc: "Instanced SDF rounded rects, borders, and triangles" },
    { sym: "WaveformPipeline & MipPyramid", page: "gpu-renderer", desc: "Worker CPU 5-level mip pyramid (16..4096) + analytical AA fragment shader" },
    { sym: "FontSystem & TextPipeline", page: "gpu-renderer", desc: "Embedded Geist TTFs, 1024² R8Unorm glyph atlas at @group(1)" },
    { sym: "TempoView & CAMetalLayer", page: "macos-shell", desc: "Unflipped subview implementing AppKit window/app/layer/drag delegates" },
    { sym: "drag_path_cache & Finder D&D", page: "macos-shell", desc: "Per-drag URL cache + draggingEntered/Updated/Exited/Ended lifecycle" },
    { sym: "displayLayer: & live resize", page: "macos-shell", desc: "DuringViewResize + presentsWithTransaction tear-free sync" },
    { sym: "CADisplayLink & dispatch2 wake", page: "macos-shell", desc: "Display-synced 120 Hz pacing, 0% idle CPU, coalesced worker wakes" },
    { sym: "Press spacebar journey", page: "journeys", desc: "Trace keyDown through RT audio & AudibleSliceRing back to playhead" },
    { sym: "Drag a clip & undo journey", page: "journeys", desc: "Trace InteractiveSession, overlap punch, and TripleBuffer swap" },
    { sym: "Drop audio file journey", page: "journeys", desc: "Trace zero-I/O Finder hover preload, beacon, ghost waveform & commit" },
    { sym: "Wipe & reimplement katas", page: "practice", desc: "Hands-on exercises verified by Tempo's 77 unit tests" },
  ];

  const JOURNEYS = {
    spacebar: {
      name: "Press spacebar",
      summary: "From macOS keyDown: to audio samples leaving CoreAudio and DAC-timed playhead replay at 120 Hz.",
      steps: [
        {
          short: "Key event",
          thread: "Main / AppKit",
          threadClass: "thread-main",
          file: "crates/tempo/src/macos/{view,controller}.rs",
          title: "TempoView routes spacebar through AppAction",
          body: "AppKit routes the physical key press into <code>TempoView::keyDown:</code>, converts <code>NSEventModifierFlags</code> to <code>Modifiers</code>, and calls <code>Controller::handle_key</code>. Unmodified <code>KEY_SPACE</code> dispatches <code>AppAction::TogglePlayback</code> (and <code>Shift+Space</code> dispatches <code>AppAction::ContinueFromPause</code>), both marked <code>ActionAvailability::Always</code>.",
          data: "keyCode: 49 (KEY_SPACE) → AppState::perform(AppAction::TogglePlayback)",
        },
        {
          short: "Sync & command",
          thread: "Main / AppKit",
          threadClass: "thread-main",
          file: "crates/tempo/src/app/mod.rs & engine/host.rs",
          title: "Flush pending snapshot, then publish TransportCommand",
          body: "<code>toggle_playback_from(insert_marker)</code> first calls <code>flush_audio_sync()</code> so the RT thread receives the latest <code>ArrangementSnapshot</code>. It then publishes <code>TransportCommand { playing: true, play_gen, seek_tick, seek_gen }</code> into the wait-free <code>TripleBuffer&lt;TransportCommand&gt;</code>.",
          data: "TripleBuffer<TransportCommand> ← { playing: true, play_gen, seek_tick, seek_gen }",
        },
        {
          short: "RT callback",
          thread: "CoreAudio RT",
          threadClass: "thread-rt",
          file: "crates/tempo-core/src/engine/{engine,renderer}.rs",
          title: "AudioEngine pulls state and renders 128-sample slices",
          body: "Inside CPAL's callback (wrapped in <code>catch_unwind</code> with a silent fault latch), <code>AudioEngine::process_timed</code> pulls any new snapshot (rescaling live BPM if changed) and converts <code>seek_tick</code> at the snapshot's exact BPM. <code>AudioRenderer</code> splits blocks at loop boundaries via <code>Transport::next_slice</code>, sanitizes each track (±1000) before summing, ramps <code>play_fade</code> (3 ms), and applies bit-transparent master <code>sanitize_slice</code> (±1.0).",
          data: "StereoBuffer (128 stereo f32 frames) → CPAL F32/I16 output slice",
        },
        {
          short: "Slice & meters",
          thread: "CoreAudio RT",
          threadClass: "thread-rt",
          file: "crates/tempo-core/src/engine/telemetry.rs",
          title: "Stamp DAC-timed AudibleSlices and atomic meters wait-free",
          body: "Each monotonic playing slice pushes an <code>AudibleSlice { start_ns, end_ns, start_sample, frames, bpm, seek_gen, play_gen }</code> into the 64-slot wait-free <code>AudibleSliceRing</code> using CoreAudio's exact DAC presentation timestamp. Per-track and master blocks update <code>AtomicMeter</code> via non-negative IEEE-754 <code>fetch_max</code>, and <code>publish_transport</code> updates <code>TripleBuffer&lt;TransportTelemetry&gt;</code>.",
          data: "AudibleSliceRing::push() + TripleBuffer<TransportTelemetry> + AtomicMeter",
        },
        {
          short: "120 Hz replay",
          thread: "Main + Metal GPU",
          threadClass: "thread-gpu",
          file: "crates/tempo-core/src/engine/playhead.rs & macos/view.rs",
          title: "CADisplayLink replays audible slices at DAC presentation time",
          body: "While playing (or meters/beacons animating), <code>CADisplayLink</code> ticks on the main run loop. <code>PlayheadEstimator</code> drains new <code>AudibleSlice</code>s, drops stale generations, and interpolates inside the slice currently audible at <code>now_ns</code> (accurately handling high Bluetooth latency, micro-loops, and live BPM/loop edits). <code>GpuState::render</code> draws the playhead and meters.",
          data: "PlayheadEstimator::sample_tick(now_ns) → build_arrangement_ui() → Metal",
        },
      ],
    },
    dragclip: {
      name: "Drag a clip & undo",
      summary: "How InteractiveSession keeps drag state and undo locked together, punches overlaps on release, and reclaims snapshots off RT.",
      steps: [
        {
          short: "Prepaint hitbox",
          thread: "Main / UI",
          threadClass: "thread-main",
          file: "crates/tempo/src/arrangement/clip.rs",
          title: "Clip registers body + unified drag handles each frame",
          body: "During <code>prepaint</code>, each visible clip registers its body (<code>IBeam</code>) and calls <code>register_clip_drag_handle</code> for its 16 px header (move / Alt-dup) and left/right trim handles (<code>EwResize</code>). <code>clips_selected_last</code> ensures the selected clip always wins hit-testing and paints on top.",
          data: "register_clip_drag_handle(clip_header_id(cid), rect, ...)",
        },
        {
          short: "Begin session",
          thread: "Main / UI",
          threadClass: "thread-main",
          file: "crates/tempo/src/ui/element.rs & app/mod.rs",
          title: "InteractionState captures ID and opens InteractiveSession",
          body: "<code>InteractionState::on_mouse_down</code> hit-tests in reverse paint order, sets <code>active = Some(header_id)</code>, and calls <code>app.begin_session(SessionKind::Clip(ClipDrag { clip_id, grab_beat, orig_start, kind }))</code>. While <code>session.is_some()</code>, <code>AppAction::RequiresIdle</code> blocks Undo/Redo/Delete/Bounce/Drops uniformly.",
          data: "session = Some(InteractiveSession { kind: Clip(...), pre_edit: None })",
        },
        {
          short: "Non-destructive drag",
          thread: "Main / UI",
          threadClass: "thread-main",
          file: "crates/tempo/src/app/mod.rs & arrangement/clip.rs",
          title: "First drag mutation captures pre_edit; overlaps stay intact",
          body: "Every <code>mouseDragged:</code> computes delta beats from <code>drag.orig_start</code> (zero accumulated drift), snaps unless Cmd/Ctrl is held, and calls <code>apply_session_command(Command::MoveClip)</code>. Only the first non-NoOp edit captures <code>session.pre_edit</code>. Neighboring clips are untouched mid-drag so dragging over and back never cuts them; <code>Esc</code> calls <code>cancel_session()</code> to roll back cleanly.",
          data: "apply_session_command(MoveClip) → pre_edit captured once; audio_dirty = true",
        },
        {
          short: "Snapshot swap",
          thread: "Main → RT",
          threadClass: "thread-rt",
          file: "crates/tempo-core/src/engine/{snapshot,triple_buffer}.rs",
          title: "UI publishes ArrangementSnapshot; retired copy drops on UI",
          body: "In <code>flush_audio_sync</code>, the UI compiles an immutable <code>ArrangementSnapshot</code> (clips grouped per track) and publishes it into <code>TripleBuffer&lt;ArrangementSnapshot&gt;</code>. On the RT thread, <code>snapshot_rx.pull()</code> swaps two slot indices with zero drops; the retired snapshot rotates back and is freed on the UI thread via <code>publish()</code> or <code>reclaim_retired()</code>.",
          data: "TripleBuffer<ArrangementSnapshot>::publish() | RT pull() (0 drops) | UI reclaim()",
        },
        {
          short: "Commit & undo",
          thread: "Main / UI",
          threadClass: "thread-main",
          file: "crates/tempo/src/app/mod.rs",
          title: "Mouse-up punches overlaps and pushes one undo step",
          body: "On release (<code>Controller::on_left_release</code>) or focus loss, <code>commit_session()</code> runs <code>apply_session_command(Command::ResolveClipOverlaps(drag.clip_id))</code>, pushes the single <code>pre_edit</code> onto <code>UndoHistory</code>, prunes unreachable assets, and flushes any background imports that finished mid-drag. One <code>Cmd+Z</code> reverts both the move and overlap cuts.",
          data: "ResolveClipOverlaps → undo.push(pre_edit) → prune_unreferenced_assets()",
        },
      ],
    },
    import: {
      name: "Drop audio file",
      summary: "Zero main-thread I/O: speculative Finder hover preload → insertion beacon → live waveform ghost → instant drop commit.",
      steps: [
        {
          short: "Hover enter",
          thread: "Main / AppKit",
          threadClass: "thread-main",
          file: "crates/tempo/src/macos/view.rs & app/import.rs",
          title: "Finder drag enters track row; path cached & worker spawned",
          body: "<code>TempoView</code> caches the resolved <code>NSURL::path()</code> per drag URL so <code>draggingUpdated:</code> never repeats VFS lookups. Once the cursor enters a valid track row (<code>strict_track_row_at_y</code> rejects titlebar, headers, and overscroll below the last track), <code>ImportManager::on_drag_hover</code> dispatches a cancellable decode job on <code>JobRunner</code> with zero main-thread disk I/O.",
          data: "draggingUpdated: → ImportManager::on_drag_hover() → JobRunner::submit_asset_decode()",
        },
        {
          short: "Loading beacon",
          thread: "Main + Worker",
          threadClass: "thread-gpu",
          file: "crates/tempo/src/jobs.rs & arrangement/clip.rs",
          title: "Worker decodes + builds CPU MipPyramid while beacon animates",
          body: "While the worker runs <code>AudioData::decode_file_cancellable</code> (with per-sample hygiene) and computes the 5-level CPU <code>MipPyramid</code>, the timeline paints an honest vertical insertion beacon + filename pill with a sweeping loading bar at the snapped beat — never a fake-width clip. Dragging out (<code>draggingExited:</code>/<code>draggingEnded:</code>) trips <code>job_cancel</code> immediately.",
          data: "Worker: decode_file_cancellable() + build_mip_pyramid() | UI: ImportVisual::Loading",
        },
        {
          short: "Live ghost / error",
          thread: "Worker → Main",
          threadClass: "thread-main",
          file: "crates/tempo/src/app/import.rs & macos/controller.rs",
          title: "Worker wakes main thread; beacon swaps to live waveform ghost",
          body: "On completion, <code>JobRunner</code> wakes AppKit via coalesced <code>dispatch2</code> async dispatch. <code>Controller::render_frame</code> stages the worker-built <code>MipPyramid</code> straight to Metal (zero main-thread peak build). On success, the beacon becomes a translucent real-length <strong>ghost clip with its live GPU waveform</strong>. On failure, it flips to a red <code>Unsupported · name</code> / <code>Unreadable · name</code> badge and rejects drops.",
          data: "dispatch2 wake → stage_waveform_asset() → ImportVisual::GhostClip | Failed",
        },
        {
          short: "Instant commit",
          thread: "Main / UI",
          threadClass: "thread-main",
          file: "crates/tempo/src/app/mod.rs & arrangement/clip.rs",
          title: "Drop commits immediately reusing uploaded GPU buffers",
          body: "If decode finished during hover, <code>performDragOperation:</code> commits the real <code>AudioClip</code> on that exact frame (1 clean undo step, resolving overlaps) using the <strong>same monotonic <code>AudioAssetId</code></strong> so GPU waveform buffers stay zero-copy. Fast-flick drops keep the loading beacon pinned and commit when done (waiting for mouse-up if you started dragging another clip); failed drops show the red badge for 2.5 s and expire cleanly.",
          data: "AssetStore::insert(id, audio) → Command::AddAudioClip (0 re-upload, 0 undo retro-mutation)",
        },
      ],
    },
    gpuframe: {
      name: "One frame on Metal",
      summary: "How declarative Rust builders turn into minimal instanced draw calls across 3 WGSL shaders sharing @group(0).",
      steps: [
        {
          short: "Build tree",
          thread: "Main / UI",
          threadClass: "thread-main",
          file: "crates/tempo/src/arrangement/mod.rs",
          title: "Declarative UI tree built fresh from &AppState",
          body: "<code>build_arrangement_ui(app, scale)</code> returns a tree of lightweight <code>Div</code>, <code>Text</code>, and <code>Canvas</code> elements covering the transport bar, ruler, scrollable track headers, timeline canvas (including import overlays), and status bar. No retained widget objects or observers exist.",
          data: "build_arrangement_ui(&AppState, scale) → Div<'_, AppState>",
        },
        {
          short: "Layout",
          thread: "Main / UI",
          threadClass: "thread-main",
          file: "crates/tempo/src/ui/layout.rs",
          title: "Bottom-up measure() + top-down arrange()",
          body: "<code>root.measure()</code> computes intrinsic sizes (measuring glyph runs via <code>FontSystem</code>). <code>root.arrange()</code> runs <code>arrange_children</code> to assign concrete logical <code>Rect</code> bounds, resolving <code>Px</code>, <code>Auto</code>, <code>Grow</code> (freezing at <code>min_width</code>), and <code>Div::shrink()</code> overflow — keeping the transport and status bars intact down to 720 px.",
          data: "MeasureCx → Vec<(f32, f32)> → Rect bounds per node",
        },
        {
          short: "Prepaint & paint",
          thread: "Main / UI",
          threadClass: "thread-main",
          file: "crates/tempo/src/ui/mod.rs",
          title: "Collect hitboxes, then emit painter's-order SceneBatch runs",
          body: "<code>prepaint</code> walks the tree in paint order to record hitboxes and event handlers. <code>paint</code> emits <code>QuadInstance</code>s, <code>WaveformInstance</code>s, and <code>GlyphInstance</code>s into <code>SceneBatch</code>, coalescing adjacent same-pipeline draws into <code>DrawRun</code> ranges. If the glyph atlas rolls over mid-frame, <code>paint</code> (never <code>prepaint</code>) reruns once.",
          data: "SceneBatch { quads, waveforms, glyphs, runs: Vec<DrawRun> }",
        },
        {
          short: "GPU upload",
          thread: "Main → Metal",
          threadClass: "thread-gpu",
          file: "crates/tempo/src/gpu.rs & waveform.rs",
          title: "Stage worker mipmaps, write uniforms & shared @group(0) buffers",
          body: "Before rendering, <code>Controller::render_frame</code> stages any worker-built <code>MipPyramid</code>s via <code>GpuState::stage_waveform_asset</code> and evicts unreferenced assets. <code>UiRenderer::encode_frame</code> writes <code>FrameUniforms</code> and uploads each batch into its <code>InstanceBuffer&lt;T&gt;</code> (which owns and auto-rebuilds its shared <code>@group(0)</code> bind group on overflow) plus dirty glyph atlas regions.",
          data: "stage_waveform_asset() + InstanceBuffer<T>::upload() (shared @group(0))",
        },
        {
          short: "Render pass",
          thread: "Metal GPU",
          threadClass: "thread-gpu",
          file: "crates/tempo/src/gpu.rs & shaders/*.wgsl",
          title: "Replay DrawRuns in painter's order in a single render pass",
          body: "One <code>wgpu::RenderPass</code> iterates <code>scene.runs</code>, switching between <code>QuadPipeline</code> (SDF rects/borders/triangles), <code>WaveformPipeline</code> (analytical AA peaks + RMS at <code>@group(1)</code>), and <code>TextPipeline</code> (R8Unorm glyph atlas at <code>@group(1)</code>), issuing one instanced <code>draw(0..6, range)</code> per run before presenting.",
          data: "for run in &scene.runs → pass.draw(0..6, range) → queue.present()",
        },
      ],
    },
    resize: {
      name: "macOS live resize",
      summary: "Why live window resizing has zero edge lag, white flash, or rubber-band stretch on macOS.",
      steps: [
        {
          short: "Subview setup",
          thread: "Main / AppKit",
          threadClass: "thread-main",
          file: "crates/tempo/src/macos/view.rs",
          title: "TempoView is an unflipped subview & delegate with DuringViewResize",
          body: "Instead of replacing <code>window.contentView</code>, <code>TempoView</code> is added as an autoresizing subview and implements <code>NSWindowDelegate</code>, <code>NSApplicationDelegate</code>, <code>CALayerDelegate</code>, and <code>NSDraggingDestination</code> directly. At init, it installs a <code>CAMetalLayer</code>, calls <code>setWantsLayer(true)</code> <strong>before</strong> <code>setLayerContentsRedrawPolicy(DuringViewResize)</code>, and keeps <code>wantsUpdateLayer = false</code>.",
          data: "NSWindow → contentView → TempoView (CAMetalLayer + all AppKit delegates)",
        },
        {
          short: "Bounds change",
          thread: "Main / AppKit",
          threadClass: "thread-main",
          file: "crates/tempo/src/macos/view.rs",
          title: "setFrameSize: resizes the Metal drawable immediately",
          body: "As the user drags the window corner, AppKit calls <code>TempoView::setFrameSize:</code> inside its CoreAnimation resize transaction. <code>update_drawable_size()</code> converts the new logical bounds by <code>backingScaleFactor</code>, updates <code>CAMetalLayer.contentsScale</code>, reconfigures <code>wgpu::Surface</code>, and clamps vertical scroll.",
          data: "setFrameSize: → GpuState::resize(phys_w, phys_h, scale)",
        },
        {
          short: "displayLayer:",
          thread: "Main / AppKit",
          threadClass: "thread-main",
          file: "crates/tempo/src/macos/view.rs",
          title: "CoreAnimation calls CALayerDelegate::displayLayer: synchronously",
          body: "Because <code>wantsLayer = true</code>, <code>DuringViewResize</code> is active, and <code>wantsUpdateLayer = false</code>, AppKit synchronously invokes <code>displayLayer:</code> on the exact transaction that moves the window frame, calling <code>render_in_transaction()</code>.",
          data: "CALayerDelegate::displayLayer: → Controller::render_frame(true)",
        },
        {
          short: "Transaction sync",
          thread: "Main + Metal GPU",
          threadClass: "thread-gpu",
          file: "crates/tempo/src/gpu.rs",
          title: "presentsWithTransaction toggled on for one resize frame",
          body: "When <code>sync_with_transaction</code> is true, <code>GpuState::render</code> sets <code>CAMetalLayer.presentsWithTransaction = YES</code> before acquiring the drawable, derives logical size directly from <code>frame.texture.width()/height()</code> so uniforms match the exact drawable, submits, presents, and immediately resets <code>presentsWithTransaction = NO</code> so normal 120 Hz playback never stalls.",
          data: "setPresentsWithTransaction(true) → render & present → setPresentsWithTransaction(false)",
        },
      ],
    },
  };

  // --- Theme (defaults to Tempo's dark graphite palette) ---
  const themeBtn = document.getElementById("theme-toggle");
  const applyTheme = (theme) => {
    document.documentElement.setAttribute("data-theme", theme);
    if (themeBtn) {
      themeBtn.textContent = theme === "dark" ? "Light" : "Dark";
    }
    try {
      localStorage.setItem("tempo-wiki-theme-v2", theme);
    } catch (_) {}
  };

  let initialTheme = "dark";
  try {
    const saved = localStorage.getItem("tempo-wiki-theme-v2");
    if (saved === "light" || saved === "dark") {
      initialTheme = saved;
    }
  } catch (_) {}
  applyTheme(initialTheme);

  if (themeBtn) {
    themeBtn.addEventListener("click", () => {
      const current = document.documentElement.getAttribute("data-theme");
      applyTheme(current === "dark" ? "light" : "dark");
    });
  }

  // --- Navigation ---
  const navLinks = Array.from(document.querySelectorAll(".nav-link"));
  const pageEls = Array.from(document.querySelectorAll(".page"));

  function renderPageFooters() {
    PAGES.forEach((p, idx) => {
      const el = document.getElementById(`page-${p.id}`);
      if (!el) return;
      const existing = el.querySelector(".page-nav");
      if (existing) existing.remove();
      const nav = document.createElement("div");
      nav.className = "page-nav";
      if (idx > 0) {
        const prev = PAGES[idx - 1];
        nav.innerHTML += `<a href="#${prev.id}" class="prev"><span class="dir">Previous</span><span class="title">${prev.title}</span></a>`;
      }
      if (idx < PAGES.length - 1) {
        const next = PAGES[idx + 1];
        nav.innerHTML += `<a href="#${next.id}" class="next"><span class="dir">Next</span><span class="title">${next.title}</span></a>`;
      }
      el.appendChild(nav);
    });
  }

  function showPage(id, pushHash = true) {
    const target = PAGES.some((p) => p.id === id) ? id : "overview";
    pageEls.forEach((el) => el.classList.toggle("active", el.id === `page-${target}`));
    navLinks.forEach((a) => a.classList.toggle("active", a.getAttribute("href") === `#${target}`));
    if (pushHash && window.location.hash !== `#${target}`) {
      history.replaceState(null, "", `#${target}`);
    }
    window.scrollTo({ top: 0, behavior: "instant" });
  }

  window.addEventListener("hashchange", () => {
    const id = window.location.hash.replace(/^#/, "");
    showPage(id, false);
  });

  navLinks.forEach((a) => {
    a.addEventListener("click", (e) => {
      e.preventDefault();
      const id = a.getAttribute("href").replace(/^#/, "");
      showPage(id, true);
    });
  });

  // --- Quick search ---
  const searchInput = document.getElementById("wiki-search");
  const searchResults = document.getElementById("search-results");

  function closeSearch() {
    if (!searchResults) return;
    searchResults.classList.remove("open");
    searchResults.innerHTML = "";
  }

  if (searchInput && searchResults) {
    searchInput.addEventListener("input", () => {
      const q = searchInput.value.trim().toLowerCase();
      if (!q) {
        closeSearch();
        return;
      }
      const hits = SEARCH_INDEX.filter(
        (item) =>
          item.sym.toLowerCase().includes(q) ||
          item.desc.toLowerCase().includes(q) ||
          item.page.toLowerCase().includes(q)
      ).slice(0, 8);

      searchResults.innerHTML = "";
      if (hits.length === 0) {
        const empty = document.createElement("div");
        empty.className = "search-empty";
        empty.textContent = "No matching symbols or pages";
        searchResults.appendChild(empty);
      } else {
        hits.forEach((hit) => {
          const btn = document.createElement("button");
          btn.type = "button";
          btn.className = "search-hit";
          btn.innerHTML = `<span class="search-hit-sym">${hit.sym}</span><span class="search-hit-desc">${hit.desc}</span>`;
          btn.addEventListener("click", () => {
            showPage(hit.page, true);
            searchInput.value = "";
            closeSearch();
          });
          searchResults.appendChild(btn);
        });
      }
      searchResults.classList.add("open");
    });

    document.addEventListener("keydown", (e) => {
      if (e.key === "/" && document.activeElement !== searchInput) {
        e.preventDefault();
        searchInput.focus();
      } else if (e.key === "Escape" && document.activeElement === searchInput) {
        searchInput.value = "";
        closeSearch();
        searchInput.blur();
      }
    });
  }

  // --- Interactive journey stepper ---
  let activeJourneyKey = "spacebar";
  let activeStepIdx = 0;

  function renderJourney() {
    const journey = JOURNEYS[activeJourneyKey];
    if (!journey) return;

    const tabs = document.querySelectorAll(".journey-tab");
    tabs.forEach((t) => t.classList.toggle("active", t.dataset.journey === activeJourneyKey));

    const summaryEl = document.getElementById("journey-summary");
    const railEl = document.getElementById("stepper-rail");
    const bodyEl = document.getElementById("stepper-body");
    const counterEl = document.getElementById("stepper-counter");
    const prevBtn = document.getElementById("stepper-prev");
    const nextBtn = document.getElementById("stepper-next");

    if (!railEl || !bodyEl) return;
    if (summaryEl) summaryEl.textContent = journey.summary;

    railEl.innerHTML = "";
    journey.steps.forEach((step, idx) => {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = `step-pill${idx === activeStepIdx ? " active" : ""}`;
      btn.innerHTML = `<span class="step-num">Step ${idx + 1}</span><span class="step-short">${step.short}</span>`;
      btn.addEventListener("click", () => {
        activeStepIdx = idx;
        renderJourney();
      });
      railEl.appendChild(btn);
    });

    const step = journey.steps[activeStepIdx];
    bodyEl.innerHTML = `
      <div class="step-meta">
        <span class="tag ${step.threadClass}">${step.thread}</span>
        <span class="tag">${step.file}</span>
      </div>
      <div class="stepper-title">${step.title}</div>
      <p>${step.body}</p>
      <pre><code>${step.data}</code></pre>
    `;

    if (counterEl) {
      counterEl.textContent = `${activeStepIdx + 1} / ${journey.steps.length}`;
    }
    if (prevBtn) prevBtn.disabled = activeStepIdx === 0;
    if (nextBtn) nextBtn.disabled = activeStepIdx === journey.steps.length - 1;
  }

  document.querySelectorAll(".journey-tab").forEach((tab) => {
    tab.addEventListener("click", () => {
      activeJourneyKey = tab.dataset.journey;
      activeStepIdx = 0;
      renderJourney();
    });
  });

  const prevStepBtn = document.getElementById("stepper-prev");
  const nextStepBtn = document.getElementById("stepper-next");
  if (prevStepBtn) {
    prevStepBtn.addEventListener("click", () => {
      if (activeStepIdx > 0) {
        activeStepIdx -= 1;
        renderJourney();
      }
    });
  }
  if (nextStepBtn) {
    nextStepBtn.addEventListener("click", () => {
      const len = JOURNEYS[activeJourneyKey].steps.length;
      if (activeStepIdx < len - 1) {
        activeStepIdx += 1;
        renderJourney();
      }
    });
  }

  // --- Interactive triple-buffer simulator ---
  const tbState = {
    slots: [
      { sample: 0, gen: 0 },
      { sample: 0, gen: 0 },
      { sample: 0, gen: 0 },
    ],
    writer: 0,
    published: 1,
    dirty: false,
    reader: 2,
    nextSample: 128,
    lastOp: "Initial state: writer=0, published=1 (clean), reader=2. All three indices are always disjoint.",
  };

  function renderTripleBufferLab() {
    const grid = document.getElementById("tb-slots");
    const log = document.getElementById("tb-log");
    if (!grid || !log) return;

    grid.innerHTML = "";
    for (let i = 0; i < 3; i++) {
      let roleClass = "";
      let roleLabel = "";
      if (i === tbState.writer) {
        roleClass = "role-writer";
        roleLabel = "writer_slot (tx)";
      } else if (i === tbState.published) {
        roleClass = "role-published";
        roleLabel = tbState.dirty ? "published · dirty" : "published · clean";
      } else if (i === tbState.reader) {
        roleClass = "role-reader";
        roleLabel = "reader_slot (rx)";
      }
      const s = tbState.slots[i];
      const card = document.createElement("div");
      card.className = `slot-card ${roleClass}`;
      card.innerHTML = `
        <div class="slot-top">
          <span class="slot-id">slots[${i}]</span>
          <span class="slot-role">${roleLabel}</span>
        </div>
        <div class="slot-val">playhead: ${s.sample} smp</div>
      `;
      grid.appendChild(card);
    }
    log.textContent = tbState.lastOp;
  }

  const tbPubBtn = document.getElementById("tb-publish");
  const tbReadBtn = document.getElementById("tb-read");
  const tbResetBtn = document.getElementById("tb-reset");

  if (tbPubBtn) {
    tbPubBtn.addEventListener("click", () => {
      const back = tbState.writer;
      tbState.slots[back] = { sample: tbState.nextSample, gen: 0 };
      const prevPub = tbState.published;
      tbState.published = back;
      tbState.dirty = true;
      tbState.writer = prevPub;
      tbState.lastOp = `Writer publish(): wrote ${tbState.nextSample} smp into slots[${back}], atomic swap(published=${back} | DIRTY) → writer takes slots[${prevPub}].`;
      tbState.nextSample += 128;
      renderTripleBufferLab();
    });
  }

  if (tbReadBtn) {
    tbReadBtn.addEventListener("click", () => {
      if (tbState.dirty) {
        const prevPub = tbState.published;
        const oldReader = tbState.reader;
        tbState.published = oldReader;
        tbState.dirty = false;
        tbState.reader = prevPub;
        const val = tbState.slots[tbState.reader].sample;
        tbState.lastOp = `Reader pull(): saw DIRTY_BIT → atomic swap(published=${oldReader}), reader takes slots[${prevPub}] (${val} smp) with zero drops.`;
      } else {
        const val = tbState.slots[tbState.reader].sample;
        tbState.lastOp = `Reader pull(): DIRTY_BIT clear → no swap needed, re-reads slots[${tbState.reader}] (${val} smp) with zero contention.`;
      }
      renderTripleBufferLab();
    });
  }

  if (tbResetBtn) {
    tbResetBtn.addEventListener("click", () => {
      tbState.slots = [
        { sample: 0, gen: 0 },
        { sample: 0, gen: 0 },
        { sample: 0, gen: 0 },
      ];
      tbState.writer = 0;
      tbState.published = 1;
      tbState.dirty = false;
      tbState.reader = 2;
      tbState.nextSample = 128;
      tbState.lastOp = "Reset: writer=0, published=1 (clean), reader=2.";
      renderTripleBufferLab();
    });
  }

  // --- Interactive Transport::next_slice visualizer ---
  const SLICE_PRESETS = {
    normal: {
      start: 400,
      loopStart: 1000,
      loopEnd: 2000,
      loopEnabled: true,
      frames: 128,
      note: "Playhead [400..528) does not reach loop_end=2000, so next_slice returns 1 monotonic slice of 128 frames.",
    },
    wrap: {
      start: 1960,
      loopStart: 1000,
      loopEnd: 2000,
      loopEnabled: true,
      frames: 128,
      note: "Slice 1 stops at loop_end=2000 (40 frames) and sets wrapped_loop=true → AudioRenderer triggers SeekCrossfade(old_pos=2000, max_clip_start=Some(2000)). Slice 2 renders the remaining 88 frames from loop_start=1000.",
    },
    micro: {
      start: 1020,
      loopStart: 1000,
      loopEnd: 1032,
      loopEnabled: true,
      frames: 128,
      note: "Loop length (32 smp) is smaller than MAX_BLOCK_SIZE (128). The while-loop calls next_slice 5 times without ever overrunning loop_end=1032.",
    },
  };

  function computeSlices(p) {
    const out = [];
    let pos = p.start;
    let remaining = p.frames;
    while (remaining > 0) {
      if (!p.loopEnabled || p.loopEnd <= p.loopStart || pos >= p.loopEnd) {
        out.push({ start: pos, frames: remaining, wrapped: false });
        pos += remaining;
        remaining = 0;
      } else {
        const untilEnd = p.loopEnd - pos;
        if (remaining >= untilEnd) {
          out.push({ start: pos, frames: untilEnd, wrapped: true });
          pos = p.loopStart;
          remaining -= untilEnd;
        } else {
          out.push({ start: pos, frames: remaining, wrapped: false });
          pos += remaining;
          remaining = 0;
        }
      }
    }
    return { slices: out, finalPos: pos };
  }

  function renderSliceLab(presetKey) {
    const preset = SLICE_PRESETS[presetKey];
    const bar = document.getElementById("slice-bar");
    const log = document.getElementById("slice-log");
    if (!preset || !bar || !log) return;

    document.querySelectorAll("[data-slice-preset]").forEach((btn) => {
      btn.classList.toggle("active", btn.dataset.slicePreset === presetKey);
    });

    const { slices, finalPos } = computeSlices(preset);
    bar.innerHTML = "";
    slices.forEach((s) => {
      const seg = document.createElement("div");
      seg.className = `slice-seg${s.wrapped ? " wrapped" : ""}`;
      seg.style.flex = `${s.frames} 1 0`;
      seg.innerHTML = `
        <span class="slice-seg-range">[${s.start}..${s.start + s.frames})</span>
        <span class="slice-seg-meta">${s.frames} smp${s.wrapped ? " · wrap + xfade" : ""}</span>
      `;
      bar.appendChild(seg);
    });
    log.textContent = `${preset.note} Final render_pos = ${finalPos}.`;
  }

  document.querySelectorAll("[data-slice-preset]").forEach((btn) => {
    btn.addEventListener("click", () => renderSliceLab(btn.dataset.slicePreset));
  });

  // Init
  renderPageFooters();
  renderJourney();
  renderTripleBufferLab();
  renderSliceLab("wrap");
  const initialHash = window.location.hash.replace(/^#/, "");
  showPage(initialHash || "overview", false);
})();

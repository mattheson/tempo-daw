(() => {
  const PAGES = [
    { id: "overview", title: "System Overview" },
    { id: "journeys", title: "End-to-End Journeys" },
    { id: "model-dsp", title: "Model & DSP" },
    { id: "audio-engine", title: "Audio Engine" },
    { id: "app-state", title: "App State & Viewport" },
    { id: "ui-framework", title: "UI Framework" },
    { id: "gpu-renderer", title: "GPU Renderer" },
    { id: "macos-shell", title: "macOS Shell" },
    { id: "practice", title: "Practice & Katas" },
  ];

  const SEARCH_INDEX = [
    { sym: "Tick / PPQN (960,000)", page: "model-dsp", desc: "Integer musical time and telescoping sample deltas" },
    { sym: "TempoMap", page: "model-dsp", desc: "Tick ↔ seconds ↔ sample conversion without drift" },
    { sym: "Project & Command", page: "model-dsp", desc: "Pure undoable state machine for clips, tracks, assets" },
    { sym: "AudioData::decode_file", page: "model-dsp", desc: "Symphonia decoder producing planar PCM + mono mix" },
    { sym: "Smoother & clip_edge_fade", page: "model-dsp", desc: "One-pole 5ms parameter smoothing and 2.5ms micro-fades" },
    { sym: "sanitize_slice", page: "model-dsp", desc: "Stateless NaN/Inf guard, subnormal flush, and ±1.0 safety ceiling" },
    { sym: "ArrangementSnapshot", page: "audio-engine", desc: "Immutable per-track grouped clips compiled on UI thread" },
    { sym: "Collector / RtBox / RtArc", page: "audio-engine", desc: "Intrusive lock-free deferred-reclamation GC for RT audio" },
    { sym: "AudioEngine", page: "audio-engine", desc: "Lock-free rtrb command consumer + automatic RtBox GC" },
    { sym: "AudioRenderer", page: "audio-engine", desc: "Zero-alloc pull renderer shared by live audio & WAV bounce" },
    { sym: "Transport::next_slice", page: "audio-engine", desc: "Sub-block loop boundary slicing for any loop length" },
    { sym: "render_pos vs playhead_samples", page: "audio-engine", desc: "Dual cursor keeping pause fade-out tails smooth" },
    { sym: "SeekCrossfade", page: "audio-engine", desc: "5ms raised-cosine overlap fade on seek and loop wrap" },
    { sym: "constant_power_pan", page: "audio-engine", desc: "Equal-power cos/sin pan law skipped when settled" },
    { sym: "sample_channel_lerp", page: "audio-engine", desc: "Linear sample-rate conversion inside mix_clip_into_stereo" },
    { sym: "play_fade", page: "audio-engine", desc: "3ms master play/pause de-click envelope" },
    { sym: "TransportTripleBuffer", page: "audio-engine", desc: "Wait-free 3-slot atomic playhead clock for 120 Hz UI" },
    { sym: "AtomicMeter", page: "audio-engine", desc: "IEEE-754 non-negative fetch_max peak/RMS telemetry" },
    { sym: "AudioHost & run_audio_callback", page: "audio-engine", desc: "CPAL F32/I16 stream wrapper, panic latch, clock extrapolation" },
    { sym: "bounce_snapshot_to_wav", page: "audio-engine", desc: "Offline 24-bit WAV export reusing AudioRenderer + atomic rename" },
    { sym: "AppState", page: "app-state", desc: "Main-thread controller coordinating Project, AudioHost, UI" },
    { sym: "UndoStack", page: "app-state", desc: "Gesture-coalesced 100-entry snapshot undo/redo stack" },
    { sym: "BounceJob", page: "app-state", desc: "Background bounce thread with mpsc polling & disconnect recovery" },
    { sym: "MeterBank & MeterBallistics", page: "app-state", desc: "Per-track + master attack/decay/peak-hold ballistics" },
    { sym: "flush_audio_sync", page: "app-state", desc: "Ordered SwapSnapshot before Seek + drop-queue reclamation" },
    { sym: "Viewport & GridLevels", page: "app-state", desc: "Beats ↔ pixels camera and monotonic adaptive grid snapping" },
    { sym: "Element / Div / Canvas", page: "ui-framework", desc: "4-phase declarative UI tree: measure, arrange, prepaint, paint" },
    { sym: "arrange_children", page: "ui-framework", desc: "Flexbox row/col layout with Grow min_width freezing" },
    { sym: "InteractionState", page: "ui-framework", desc: "Retained hover, click, drag capture across frame culling" },
    { sym: "render_ui_frame", page: "ui-framework", desc: "Runs layout, prepaint, paint + atlas-rollover repaint" },
    { sym: "SceneBatch & DrawRun", page: "gpu-renderer", desc: "Painter's-order run coalescing for quads, waveforms, text" },
    { sym: "UiRenderer", page: "gpu-renderer", desc: "Shared live + offscreen GPU render pass encoder" },
    { sym: "InstanceBuffer<T>", page: "gpu-renderer", desc: "Exponentially growing storage buffer + bind-group rebuild" },
    { sym: "QuadPipeline / quad.wgsl", page: "gpu-renderer", desc: "Instanced SDF rounded rects, borders, and triangles" },
    { sym: "WaveformPipeline", page: "gpu-renderer", desc: "5-level compute mip pyramid (16..4096) + analytical AA shader" },
    { sym: "FontSystem & TextPipeline", page: "gpu-renderer", desc: "Embedded Geist TTFs, 1024² R8Unorm shelf-packed glyph atlas" },
    { sym: "TempoView & CAMetalLayer", page: "macos-shell", desc: "Unflipped subview of contentView + CoreAnimation layer" },
    { sym: "displayLayer: & Live Resize", page: "macos-shell", desc: "DuringViewResize + presentsWithTransaction tear-free sync" },
    { sym: "CVDisplayLink", page: "macos-shell", desc: "Display-synced 120 Hz pacing during playback and meter decay" },
    { sym: "Press Spacebar Journey", page: "journeys", desc: "Trace keyDown through RT audio back to playhead pixels" },
    { sym: "Drag a Clip & Undo Journey", page: "journeys", desc: "Trace pointer capture, gesture undo, and snapshot swap" },
    { sym: "Wipe & Reimplement Katas", page: "practice", desc: "Hands-on exercises verified by Tempo's 48 unit tests" },
  ];

  const JOURNEYS = {
    spacebar: {
      name: "Press Spacebar",
      summary: "From macOS keyDown: to audio samples leaving CoreAudio and the playhead gliding at 120 Hz.",
      steps: [
        {
          short: "1. Key Event",
          thread: "Main / AppKit",
          threadClass: "thread-main",
          file: "crates/tempo/src/macos.rs",
          title: "TempoView intercepts Spacebar before AppKit menus",
          body: "AppKit routes the physical key press into <code>TempoView::keyDown:</code>, converts <code>NSEventModifierFlags</code> to platform-agnostic <code>Modifiers</code>, and calls <code>Controller::handle_key</code>. Unmodified <code>KEY_SPACE</code> invokes <code>AppState::toggle_playback()</code> (while <code>Shift+Space</code> calls <code>continue_from_pause()</code>).",
          data: "keyCode: 49 (KEY_SPACE) → AppState::toggle_playback()",
        },
        {
          short: "2. Sync & Enqueue",
          thread: "Main / AppKit",
          threadClass: "thread-main",
          file: "crates/tempo/src/app/mod.rs",
          title: "Flush pending edits, then push Seek + Play into the lock-free ring",
          body: "<code>toggle_playback_from(insert_marker)</code> first calls <code>flush_audio_sync()</code> so the audio thread has the latest <code>ArrangementSnapshot</code> before starting. It then pushes <code>EngineCommand::Seek</code> (with an incremented <code>seek_gen</code>) followed by <code>EngineCommand::Play</code> into the 64-slot SPSC <code>rtrb</code> ring buffer.",
          data: "rtrb::Producer<EngineCommand> ← [Seek { sample, gen }, Play]",
        },
        {
          short: "3. RT Callback",
          thread: "CoreAudio RT",
          threadClass: "thread-rt",
          file: "crates/tempo-engine/src/engine.rs & renderer.rs",
          title: "AudioEngine drains commands and renders 128-sample slices",
          body: "Inside CPAL's callback (wrapped in <code>catch_unwind</code> with a silent fault latch), <code>AudioEngine::process</code> pops commands without locking or allocating. <code>AudioRenderer</code> splits the block at any loop boundary via <code>Transport::next_slice</code>, ramps <code>play_fade</code> (3 ms) to avoid a startup click, mixes per-track clips with 2.5 ms edge micro-fades and 5 ms smoothed gain/pan, and runs <code>sanitize_slice</code> on the master output.",
          data: "StereoBuffer (128 stereo f32 frames) → CPAL F32/I16 output slice",
        },
        {
          short: "4. Telemetry Publish",
          thread: "CoreAudio RT",
          threadClass: "thread-rt",
          file: "crates/tempo-engine/src/telemetry.rs",
          title: "Publish playhead clock and meters wait-free",
          body: "Per-track and master blocks update <code>AtomicMeter</code> via non-negative IEEE-754 <code>fetch_max</code> (no locks, no floats lost between callbacks). After rendering, <code>publish_transport(host_time_ns)</code> writes <code>{ playhead_samples, host_time_ns, applied_seek_gen, is_playing }</code> into the back slot of <code>TransportTripleBuffer</code> and atomically swaps it into <code>published | DIRTY_BIT</code>.",
          data: "TransportTripleBuffer::publish() + AtomicMeter::record()",
        },
        {
          short: "5. 120 Hz Redraw",
          thread: "Main + Metal GPU",
          threadClass: "thread-gpu",
          file: "crates/tempo/src/macos.rs & host.rs",
          title: "CVDisplayLink wakes main thread, interpolates playhead, renders Metal frame",
          body: "While playing (or meters decaying), <code>CVDisplayLink</code> posts ticks to the main thread. <code>AudioHost::playhead_tick</code> reads the latest triple-buffer snapshot, ignores stale frames until <code>applied_seek_gen == seek_gen</code>, and extrapolates smoothly up to 30 ms using monotonic time (wrapping modulo loop length when looping). <code>GpuState::render</code> draws the updated playhead line and meters.",
          data: "playhead_tick() → build_arrangement_ui() → UiRenderer::encode_frame()",
        },
      ],
    },
    dragclip: {
      name: "Drag a Clip & Undo",
      summary: "How pointer capture survives scrolling/culling, coalesces 60 drag frames into one undo step, and avoids heap frees on the audio thread.",
      steps: [
        {
          short: "1. Prepaint Hitbox",
          thread: "Main / UI",
          threadClass: "thread-main",
          file: "crates/tempo/src/arrangement/clip.rs",
          title: "Clip header registers its hitbox and closures each frame",
          body: "During <code>prepaint</code>, each visible clip registers 4 hitboxes: body (<code>IBeam</code>), 16 px header (move / Alt-duplicate), and left/right trim handles (<code>EwResize</code>). Selected clips are prepainted and painted <strong>last</strong> so they always win hit-testing and render on top.",
          data: "PrepaintCx::insert_hitbox(clip_header_id(cid), rect)",
        },
        {
          short: "2. Mouse Down",
          thread: "Main / UI",
          threadClass: "thread-main",
          file: "crates/tempo/src/ui/element.rs & clip.rs",
          title: "InteractionState captures active ID and opens an undo gesture",
          body: "<code>InteractionState::on_mouse_down</code> hit-tests in reverse paint order, sets <code>active = Some(header_id)</code>, and runs the header's <code>on_mouse_down</code> closure. That records <code>ClipDrag { orig_start, grab_beat, alt_duplicate_pending }</code> and calls <code>app.begin_undo_gesture()</code>.",
          data: "InteractionState.active = Some(header_id); UndoStack.in_gesture = true",
        },
        {
          short: "3. Continuous Drag",
          thread: "Main / UI",
          threadClass: "thread-main",
          file: "crates/tempo/src/app/undo.rs & clip.rs",
          title: "Drag updates mutate Project; only the first edit captures a snapshot",
          body: "Every <code>mouseDragged:</code> computes delta beats from <code>orig_start</code> (never accumulating rounding error), snaps via <code>Viewport::snap_tick</code> unless Cmd/Ctrl is held, and applies <code>Command::MoveClip</code>. Because an undo gesture is open, <code>UndoStack</code> saves the pre-drag <code>Project</code> snapshot <strong>once</strong>. Even if the clip scrolls off-screen mid-drag, <code>replace_frame_data</code> preserves the captured active handler.",
          data: "Command::MoveClip → audio_dirty = true (1 undo entry for entire drag)",
        },
        {
          short: "4. Snapshot Swap",
          thread: "Main → RT",
          threadClass: "thread-rt",
          file: "crates/tempo-engine/src/snapshot.rs & engine.rs",
          title: "UI compiles an immutable ArrangementSnapshot; RT swaps without freeing",
          body: "At frame flush, <code>flush_audio_sync</code> compiles a new <code>RtBox&lt;ArrangementSnapshot&gt;</code> (clips grouped contiguously per track) and pushes <code>SwapSnapshot</code> into <code>cmd_tx</code>. The RT thread aligns its pre-allocated <code>track_slots</code> 1:1 with the new snapshot without allocating and assigns <code>self.snapshot = new_snap</code> — automatically linking the old <code>RtBox</code> onto the intrusive GC stack for <code>Collector::collect()</code> to free on the UI thread.",
          data: "cmd_tx: SwapSnapshot(RtBox) | old RtBox → intrusive GC stack → UI collect()",
        },
        {
          short: "5. Release & Cmd+Z",
          thread: "Main / UI",
          threadClass: "thread-main",
          file: "crates/tempo/src/app/mod.rs",
          title: "Mouse-up closes the gesture; Undo restores Project and selection",
          body: "On mouse release (or window focus loss via <code>windowDidResignKey:</code>), <code>end_drag()</code> clears <code>active_drag</code> and finishes the undo gesture. Pressing <code>Cmd+Z</code> swaps back the saved <code>UndoEntry { project, selected_clip }</code>, marks <code>audio_dirty = true</code> (plus <code>audio_seek_dirty</code> if BPM changed), and evicts unused GPU waveform buffers.",
          data: "UndoEntry { project, selected_clip } restored in O(1)",
        },
      ],
    },
    gpuframe: {
      name: "One Frame on Metal",
      summary: "How declarative Rust builders turn into minimal instanced draw calls across 3 WGSL shaders.",
      steps: [
        {
          short: "1. Build Tree",
          thread: "Main / UI",
          threadClass: "thread-main",
          file: "crates/tempo/src/arrangement/mod.rs",
          title: "Declarative UI tree constructed fresh from &AppState",
          body: "<code>build_arrangement_ui(app, scale)</code> returns a tree of lightweight <code>Div</code>, <code>Text</code>, and <code>Canvas</code> elements covering the transport bar, ruler, scrollable track headers, timeline canvas, and status bar. No retained widget objects or observers exist.",
          data: "build_arrangement_ui(&AppState, scale) → Div<'_, AppState>",
        },
        {
          short: "2. Layout",
          thread: "Main / UI",
          threadClass: "thread-main",
          file: "crates/tempo/src/ui/layout.rs",
          title: "Bottom-up measure() + top-down arrange()",
          body: "<code>root.measure()</code> computes intrinsic sizes (measuring glyph runs via <code>FontSystem</code>). <code>root.arrange()</code> runs <code>arrange_children</code> to assign concrete logical <code>Rect</code> bounds, resolving <code>Px</code>, <code>Auto</code>, and <code>Grow</code> (freezing any <code>Grow</code> child below its <code>min_width</code>, which keeps the transport bar intact down to 720 px).",
          data: "MeasureCx → Vec<(f32, f32)> → Rect bounds per node",
        },
        {
          short: "3. Prepaint & Paint",
          thread: "Main / UI",
          threadClass: "thread-main",
          file: "crates/tempo/src/ui/mod.rs",
          title: "Collect hitboxes, then emit painter's-order SceneBatch runs",
          body: "<code>prepaint</code> walks the tree in paint order to record hitboxes and event handlers. <code>paint</code> emits <code>QuadInstance</code>s, <code>WaveformInstance</code>s, and <code>GlyphInstance</code>s into <code>SceneBatch</code>, automatically coalescing adjacent same-pipeline draws into <code>DrawRun</code> ranges. If the glyph atlas rolls over mid-frame, <code>paint</code> (never <code>prepaint</code>) reruns once.",
          data: "SceneBatch { quads, waveforms, glyphs, runs: Vec<DrawRun> }",
        },
        {
          short: "4. GPU Upload",
          thread: "Main → Metal",
          threadClass: "thread-gpu",
          file: "crates/tempo/src/gpu.rs & waveform.rs",
          title: "Write uniforms, dynamic instance buffers, atlas tiles, and compute mips",
          body: "<code>UiRenderer::encode_frame</code> writes <code>FrameUniforms</code> and uploads each batch via generic <code>InstanceBuffer&lt;T&gt;</code> (doubling capacity and rebuilding bind groups only on overflow). Newly seen audio assets upload PCM once and dispatch 5 compute passes (<code>waveform_mip.wgsl</code>) to build their min/max/RMS mip pyramid.",
          data: "queue.write_buffer() + 5-level compute mip dispatch (once per asset)",
        },
        {
          short: "5. Render Pass",
          thread: "Metal GPU",
          threadClass: "thread-gpu",
          file: "crates/tempo/src/gpu.rs & shaders/*.wgsl",
          title: "Replay DrawRuns in exact painter's order in a single render pass",
          body: "One <code>wgpu::RenderPass</code> iterates <code>scene.runs</code>, switching between <code>QuadPipeline</code> (SDF rects/borders/triangles), <code>WaveformPipeline</code> (analytical AA peaks + RMS), and <code>TextPipeline</code> (R8Unorm alpha-blended glyphs), issuing one instanced <code>draw(0..6, range)</code> per run before presenting.",
          data: "for run in &scene.runs → pass.draw(0..6, range) → queue.present()",
        },
      ],
    },
    resize: {
      name: "macOS Live Resize",
      summary: "Why live window resizing has zero edge lag, white flash, or rubber-band stretch on macOS.",
      steps: [
        {
          short: "1. Subview Setup",
          thread: "Main / AppKit",
          threadClass: "thread-main",
          file: "crates/tempo/src/macos.rs",
          title: "TempoView is an unflipped subview with DuringViewResize",
          body: "Instead of replacing <code>window.contentView</code>, <code>TempoView</code> is added as an autoresizing subview. At init, it installs a <code>CAMetalLayer</code>, calls <code>setWantsLayer(true)</code> <strong>before</strong> <code>setLayerContentsRedrawPolicy(DuringViewResize)</code>, sets <code>setLayerContentsPlacement(TopLeft)</code>, and keeps <code>wantsUpdateLayer = false</code>.",
          data: "NSWindow → contentView → TempoView (CAMetalLayer + CALayerDelegate)",
        },
        {
          short: "2. Bounds Change",
          thread: "Main / AppKit",
          threadClass: "thread-main",
          file: "crates/tempo/src/macos.rs",
          title: "setFrameSize: resizes the Metal drawable immediately",
          body: "As the user drags the window corner, AppKit calls <code>TempoView::setFrameSize:</code> inside its CoreAnimation resize transaction. <code>update_drawable_size()</code> converts the new logical bounds by <code>backingScaleFactor</code>, updates <code>CAMetalLayer.drawableSize</code>, reconfigures <code>wgpu::Surface</code>, and clamps vertical scroll.",
          data: "setFrameSize: → GpuState::resize(phys_w, phys_h, scale)",
        },
        {
          short: "3. displayLayer:",
          thread: "Main / AppKit",
          threadClass: "thread-main",
          file: "crates/tempo/src/macos.rs",
          title: "CoreAnimation calls CALayerDelegate::displayLayer: synchronously",
          body: "Because <code>wantsLayer = true</code>, <code>DuringViewResize</code> is active, and <code>wantsUpdateLayer = false</code>, AppKit synchronously invokes <code>displayLayer:</code> on the exact transaction that moves the window frame. We check <code>inLiveResize()</code> to decide whether to lock presentation to the transaction.",
          data: "CALayerDelegate::displayLayer: → Controller::render(sync = inLiveResize)",
        },
        {
          short: "4. Transaction Sync",
          thread: "Main + Metal GPU",
          threadClass: "thread-gpu",
          file: "crates/tempo/src/gpu.rs",
          title: "presentsWithTransaction toggled on for this single resize frame",
          body: "When <code>sync_with_transaction</code> is true, <code>GpuState::render</code> sets <code>CAMetalLayer.presentsWithTransaction = YES</code> before acquiring the drawable, derives logical size directly from <code>frame.texture.width()/height()</code> so uniforms match the exact drawable, submits, presents, and immediately resets <code>presentsWithTransaction = NO</code> so normal 120 Hz playback never stalls.",
          data: "setPresentsWithTransaction(true) → render & present → setPresentsWithTransaction(false)",
        },
      ],
    },
  };

  // --- Theme ---
  const themeBtn = document.getElementById("theme-toggle");
  const applyTheme = (theme) => {
    document.documentElement.setAttribute("data-theme", theme);
    if (themeBtn) {
      themeBtn.textContent = theme === "dark" ? "Light" : "Dark";
    }
    try {
      localStorage.setItem("tempo-wiki-theme", theme);
    } catch (_) {}
  };

  let initialTheme = "light";
  try {
    const saved = localStorage.getItem("tempo-wiki-theme");
    if (saved === "dark" || saved === "light") {
      initialTheme = saved;
    } else if (window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches) {
      initialTheme = "dark";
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

  // --- Quick Search ---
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

  // --- Interactive Journey Stepper ---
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
      btn.innerHTML = `<span class="step-num">STEP ${idx + 1}</span><span class="step-short">${step.short.replace(/^\d+\.\s*/, "")}</span>`;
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

  // --- Interactive Triple-Buffer Simulator (Audio Engine page) ---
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
    lastOp: "Initial state: writer=0, published=1 (clean), reader=2. Notice all three indices are always disjoint.",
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
        roleLabel = "writer_slot (RT)";
      } else if (i === tbState.published) {
        roleClass = "role-published";
        roleLabel = tbState.dirty ? "published · DIRTY" : "published · clean";
      } else if (i === tbState.reader) {
        roleClass = "role-reader";
        roleLabel = "reader_slot (UI)";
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
      tbState.lastOp = `RT publish(): wrote ${tbState.nextSample} smp into slots[${back}], atomic swap(published=${back} | DIRTY) → writer takes slots[${prevPub}].`;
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
        tbState.lastOp = `UI read(): saw DIRTY_BIT → atomic swap(published=${oldReader}), reader takes slots[${prevPub}] (${val} smp).`;
      } else {
        const val = tbState.slots[tbState.reader].sample;
        tbState.lastOp = `UI read(): DIRTY_BIT clear → no swap needed, re-reads slots[${tbState.reader}] (${val} smp) with zero contention.`;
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

  // --- Interactive Transport::next_slice Visualizer ---
  const SLICE_PRESETS = {
    normal: {
      label: "Linear block (no loop hit)",
      start: 400,
      loopStart: 1000,
      loopEnd: 2000,
      loopEnabled: true,
      frames: 128,
      note: "Playhead [400..528) does not reach loop_end=2000, so next_slice returns 1 monotonic slice of 128 frames.",
    },
    wrap: {
      label: "Crosses loop_end mid-block",
      start: 1960,
      loopStart: 1000,
      loopEnd: 2000,
      loopEnabled: true,
      frames: 128,
      note: "Slice 1 stops at loop_end=2000 (40 frames) and sets wrapped_loop=true → AudioRenderer triggers SeekCrossfade(old_pos=2000, max_clip_start=Some(2000)). Slice 2 renders the remaining 88 frames from loop_start=1000.",
    },
    micro: {
      label: "Sub-block loop (32-sample loop)",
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
        <span class="slice-seg-meta">${s.frames} smp${s.wrapped ? " · WRAP + xfade" : ""}</span>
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

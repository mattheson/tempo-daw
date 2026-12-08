//! Native macOS GUI binary for Tempo.
//!
//! `tempo` hosts the native AppKit window, declarative UI layout/painting, Metal (`wgpu`)
//! render pipelines, viewport camera, and background worker pool. All musical document logic,
//! DSP, and audio engine state live in [`tempo_core`].
//!
//! # Frame & Event Pipeline
//!
//! ```text
//! AppKit NSView / display tick ─► macos ─► app::AppState ─► arrangement / ui ─► gpu::SceneBatch ─► Metal
//!                                                │
//!                                                ├─► tempo_core::AudioHost (CoreAudio RT)
//!                                                └─► jobs::JobRunner (bounce & decode workers)
//! ```
//!
//! # Thread Tiers
//!
//! - **Main / AppKit thread**: owns the window and input bridge ([`macos`]), [`app::AppState`],
//!   declarative UI layout and painting ([`ui`], [`arrangement`], [`transport`]), and Metal
//!   rendering ([`gpu`]).
//! - **CoreAudio RT thread** *(owned by [`tempo_core`], zero alloc / lock / drop)*: consumes
//!   published arrangement snapshots and writes atomic [`tempo_core::Telemetry`].
//! - **Worker pool ([`jobs::JobRunner`])**: runs offline WAV bounces and cancellable audio
//!   file decoding + CPU waveform mipmap generation, waking the main thread via [`jobs::WakeFn`].
//!
//! # Module Map
//!
//! - [`app`]: main-thread application state, action dispatch, modal drag sessions, undo history,
//!   metering, bounce lifecycle, and Finder import staging.
//! - [`arrangement`]: arrangement workspace UI (beat ruler, track headers, timeline canvas,
//!   clips, import overlays, and status bar).
//! - [`transport`]: top transport bar (playback controls, clock, BPM control, master meter,
//!   and bounce feedback).
//! - [`ui`]: stateless declarative layout, hitbox/event routing, and painter tree.
//! - [`viewport`]: musical-time / logical-pixel camera transforms, cursor-anchored zoom, and
//!   adaptive beat/bar grid snapping.
//! - [`jobs`]: lazily spawned background worker pool for bounces and audio decodes.
//! - [`macos`]: AppKit window, `NSView` input/drag-and-drop bridge, `CAMetalLayer` host, and
//!   display-driven refresh loop.
//! - [`gpu`]: `wgpu` Metal device/surface management, [`gpu::SceneBatch`], and offscreen PNG
//!   screenshot capture (`--screenshot`).
//! - [`quad`], [`text`], [`waveform`]: instanced Metal pipelines for rounded quads, CoreText
//!   glyph atlases, and waveform mipmap pyramids.
//! - [`png`]: minimal PNG encoder used by headless `--screenshot` rendering.

#![warn(rustdoc::broken_intra_doc_links)]

mod app;
mod arrangement;
mod gpu;
mod jobs;
#[cfg(target_os = "macos")]
mod macos;
mod png;
mod quad;
mod text;
mod transport;
mod ui;
mod viewport;
mod waveform;

use app::AppState;
use arrangement::build_arrangement_ui;

fn main() {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some("--screenshot") {
        let out_path = args
            .next()
            .unwrap_or_else(|| "tempo-screenshot.png".to_string());
        let state = AppState::demo_offline();
        let scale = 2.0;
        let mut root = build_arrangement_ui(&state, scale);
        gpu::render_offscreen_png(
            &mut root,
            1280,
            760,
            scale,
            std::path::Path::new(&out_path),
        )
        .expect("failed to render screenshot");
        println!("saved screenshot to {out_path}");
        return;
    }

    #[cfg(target_os = "macos")]
    macos::run();

    #[cfg(not(target_os = "macos"))]
    compile_error!("Tempo currently requires macOS for its native AppKit window backend");
}

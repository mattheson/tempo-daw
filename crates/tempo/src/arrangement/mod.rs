//! Arrangement workspace view: transport bar, beat ruler, track headers, timeline, clips, and theme.
//!
//! # Responsibilities & Boundaries
//! Assembles the declarative [`Div`] tree for Tempo's main Arrangement window and hosts the
//! procedural [`canvas`](crate::ui::canvas) renderers for the beat ruler, timeline grid, audio
//! clips, and import overlays. Reads [`AppState`] snapshots immutably during tree construction and
//! mutates application state exclusively via [`AppAction`](crate::app::AppAction) or continuous
//! drag sessions (`begin_session` / `apply_session_command`).
//!
//! # Thread Contract
//! **Main thread only.**
//!
//! # Coordinate Spaces
//! Musical time ([`Tick`](tempo_core::Tick), `960_000` PPQN) maps to **logical points** (`f32`,
//! top-left origin) through [`Viewport`]. Physical-pixel hairlines (`1.0 / scale`) are snapped
//! with [`snap_px`].
//!
//! # Submodules
//! - [`theme`]: centralized graphite chrome ramp, semantic accents, and OKLab tint helpers
//! - [`ruler`]: top beat/bar ruler, playhead scrubbing, and draggable loop brace
//! - [`track_headers`]: scrollable track header column with mute/solo, gain rail, and stereo meters
//! - [`timeline`]: track lanes, adaptive beat grid, clip z-ordering, loop tint, and cursors
//! - [`clip`]: audio clip hit-testing, move/trim/Alt-duplicate editing, waveform painting, and
//!   in-flight import overlays

mod clip;
mod ruler;
mod theme;
mod timeline;
mod track_headers;

use tempo_core::MAX_BLOCK_SIZE;

use crate::app::AppState;
use crate::transport::build_transport_bar;
use crate::ui::{Align, Div, Edges, ElementId, div, text};
use crate::viewport::{GridLevels, Viewport};

use clip::display_clip_name;
use ruler::ruler_canvas;
pub(crate) use theme::Theme;
use timeline::timeline_canvas;
use track_headers::track_header_column;

/// Height of the bottom status bar in logical points.
pub const STATUS_BAR_HEIGHT: f32 = 24.0;
/// Track height threshold in logical points below which clip headers and track gain sliders collapse.
pub(crate) const COMPACT_TRACK_HEIGHT: f32 = 40.0;

/// Stable [`ElementId`] for the arrangement timeline background hitbox.
pub fn timeline_id() -> ElementId {
    ElementId::new("arrangement_timeline")
}

/// Estimate the timeline height in logical points from window height `logical_h` before first layout.
pub fn fallback_timeline_height(logical_h: f32, ruler_height: f32, scale: f32) -> f32 {
    (logical_h
        - crate::transport::TRANSPORT_BAR_HEIGHT
        - ruler_height
        - STATUS_BAR_HEIGHT
        - 3.0 / scale.max(1.0))
    .max(0.0)
}

/// Floor a logical-point coordinate to a physical pixel boundary so `1 / scale` hairlines stay crisp.
pub(crate) fn snap_px(val_logical: f32, scale: f32) -> f32 {
    (val_logical * scale).floor() / scale
}

/// Iterate visible beat-grid positions at `step` beats over `[vis_start, vis_end]`, optionally skipping multiples of `skip_step`.
pub(crate) fn for_each_grid_line(
    vis_start: f64,
    vis_end: f64,
    step: f64,
    skip_step: Option<f64>,
    mut f: impl FnMut(i64, f64),
) {
    let skip_ratio = skip_step.map_or(0, |parent| (parent / step).round() as i64);
    let start_i = (vis_start / step).floor() as i64;
    let end_i = (vis_end / step).ceil() as i64;
    for i in start_i..=end_i {
        if skip_ratio > 0 && i.rem_euclid(skip_ratio) == 0 {
            continue;
        }
        f(i, i as f64 * step);
    }
}

/// Zoom `vp` horizontally around cursor `x` (logical points) from a scroll delta `dy`.
pub(crate) fn zoom_from_scroll(vp: &mut Viewport, x: f32, origin_x: f32, dy: f32) {
    let factor = (1.0 + dy * 0.004).clamp(0.75, 1.35);
    vp.zoom_at(x, origin_x, factor);
}

/// Zoom `vp` horizontally around cursor `x` (logical points) from a trackpad pinch `delta`.
pub(crate) fn zoom_from_pinch(vp: &mut Viewport, x: f32, origin_x: f32, delta: f32) {
    let factor = (1.0 + delta * 1.4).clamp(0.7, 1.4);
    vp.zoom_at(x, origin_x, factor);
}

fn build_status_bar<'a>(app: &'a AppState) -> Div<'a, AppState> {
    let project = app.project();
    let sample_rate = app.sample_rate();
    let sr_khz = if sample_rate % 1000 == 0 {
        format!("{} kHz", sample_rate / 1000)
    } else {
        format!("{:.1} kHz", sample_rate as f32 / 1000.0)
    };
    let block_ms = MAX_BLOCK_SIZE as f32 / sample_rate as f32 * 1000.0;
    let snap_label = GridLevels::for_zoom(app.viewport.px_per_beat).snap_label();

    let mut bar = div()
        .row()
        .h(STATUS_BAR_HEIGHT)
        .fill_w()
        .p_xy(12.0, 0.0)
        .align_items(Align::Center)
        .gap(16.0)
        .bg(Theme::panel())
        .child(text(sr_khz).size(10.5).mono().color(Theme::text_secondary()))
        .child(
            div()
                .row()
                .align_items(Align::Center)
                .gap(4.0)
                .child(
                    text(format!("{MAX_BLOCK_SIZE}"))
                        .size(10.5)
                        .mono()
                        .color(Theme::text_secondary()),
                )
                .child(text("smp").size(10.5).mono().color(Theme::text_tertiary())),
        )
        .child(
            div()
                .row()
                .align_items(Align::Center)
                .gap(4.0)
                .child(
                    text(format!("{block_ms:.1}"))
                        .size(10.5)
                        .mono()
                        .color(Theme::text_secondary()),
                )
                .child(text("ms").size(10.5).mono().color(Theme::text_tertiary())),
        )
        .child(div().fill());

    let pending_imports = app.pending_imports();
    if pending_imports > 0 {
        let label = if pending_imports == 1 {
            "Loading audio...".to_string()
        } else {
            format!("Loading {pending_imports} files...")
        };
        bar = bar.child(text(label).size(10.5).mono().color(Theme::accent()));
    }

    if let Some(clip) = app.selected_clip.and_then(|id| project.clip(id)) {
        let (sb, sbeat, s16) = clip.start.bar_beat_sixteenth();
        let (eb, ebeat, e16) = clip.end().bar_beat_sixteenth();
        let dur_sec = project.tempo.seconds_between_ticks(clip.start, clip.end());
        let range = format!(
            " · {sb}.{sbeat}.{s16} - {eb}.{ebeat}.{e16} · {dur_sec:.2} s"
        );
        bar = bar.child(
            div()
                .row()
                .shrink()
                .clip()
                .align_items(Align::Center)
                .child(
                    text(display_clip_name(&clip.name))
                        .size(10.5)
                        .mono()
                        .ellipsis()
                        .color(Theme::text_secondary()),
                )
                .child(text(range).size(10.5).mono().color(Theme::text_tertiary())),
        );
    }

    bar.child(
        div()
            .row()
            .align_items(Align::Center)
            .gap(5.0)
            .child(text("Snap").size(10.5).mono().color(Theme::text_tertiary()))
            .child(text(snap_label).size(10.5).mono().color(Theme::text_secondary())),
    )
}

/// Build the declarative root [`Div`] for the Arrangement window at display `scale`.
pub fn build_arrangement_ui<'a>(app: &'a AppState, scale: f32) -> Div<'a, AppState> {
    let px1 = 1.0 / scale;
    let project = app.project();
    let vp = &app.viewport;
    let divider = Theme::line2();

    div()
        .col()
        .fill()
        // Unified macOS title bar / global transport bar.
        .child(build_transport_bar(app))
        .child(div().h(px1).fill_w().bg(divider))
        .child(
            div()
                .row()
                .h(vp.ruler_height)
                .fill_w()
                .child(
                    div()
                        .row()
                        .w(vp.header_width)
                        .fill_h()
                        .padding(Edges {
                            top: 0.0,
                            right: 10.0,
                            bottom: 0.0,
                            left: 13.0,
                        })
                        .align_items(Align::Center)
                        .bg(Theme::panel())
                        .child(text("Tracks").size(11.0).color(Theme::text_tertiary()))
                        .child(div().fill())
                        .child(
                            text(format!("{}", project.tracks.len()))
                                .size(10.5)
                                .mono()
                                .color(Theme::text_disabled()),
                        ),
                )
                .child(div().w(px1).fill_h().bg(divider))
                .child(ruler_canvas(app)),
        )
        .child(div().h(px1).fill_w().bg(divider))
        .child(
            div()
                .row()
                .fill()
                .child(track_header_column(app, scale))
                .child(div().w(px1).fill_h().bg(divider))
                .child(timeline_canvas(app)),
        )
        .child(div().h(px1).fill_w().bg(divider))
        .child(build_status_bar(app))
}

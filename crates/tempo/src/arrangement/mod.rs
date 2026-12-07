mod clip;
mod ruler;
mod theme;
mod timeline;
mod track_headers;

use tempo_engine::MAX_BLOCK_SIZE;

use crate::app::AppState;
use crate::transport::build_transport_bar;
use crate::ui::{Align, Div, Edges, ElementId, div, text};
use crate::viewport::{GridLevels, Viewport};

use clip::display_clip_name;
use ruler::ruler_canvas;
pub(crate) use theme::Theme;
use timeline::timeline_canvas;
use track_headers::track_header_column;

pub const STATUS_BAR_HEIGHT: f32 = 24.0;
pub(crate) const COMPACT_TRACK_HEIGHT: f32 = 40.0;

pub fn timeline_id() -> ElementId {
    ElementId::new("arrangement_timeline")
}

/// Compute the arrangement timeline height for a window of height `logical_h` before first layout.
pub fn fallback_timeline_height(logical_h: f32, ruler_height: f32, scale: f32) -> f32 {
    (logical_h
        - crate::transport::TRANSPORT_BAR_HEIGHT
        - ruler_height
        - STATUS_BAR_HEIGHT
        - 3.0 / scale.max(1.0))
    .max(0.0)
}

/// Snap a logical coordinate to the nearest physical pixel edge so 1px hairlines stay crisp.
pub(crate) fn snap_px(val_logical: f32, scale: f32) -> f32 {
    (val_logical * scale).floor() / scale
}

/// Iterate visible beat-grid positions at `step`, optionally skipping multiples of `skip_step`.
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

pub(crate) fn zoom_from_scroll(vp: &mut Viewport, x: f32, origin_x: f32, dy: f32) {
    let factor = (1.0 + dy * 0.004).clamp(0.75, 1.35);
    vp.zoom_at(x, origin_x, factor);
}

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
            .id("status_snap")
            .align_items(Align::Center)
            .gap(5.0)
            .child(text("Snap").size(10.5).mono().color(Theme::text_tertiary()))
            .child(text(snap_label).size(10.5).mono().color(Theme::text_secondary())),
    )
}

/// Declarative root view for the Arrangement window.
pub fn build_arrangement_ui<'a>(app: &'a AppState, scale: f32) -> Div<'a, AppState> {
    let px1 = 1.0 / scale;
    let project = app.project();
    let vp = &app.viewport;
    let divider = Theme::line2();

    div()
        .col()
        .fill()
        // Global top transport bar (unified title bar on macOS).
        .child(build_transport_bar(app))
        .child(div().h(px1).fill_w().bg(divider))
        // Ruler row: track-list header corner + divider + interactive beat ruler.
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
        // Horizontal separator below the ruler.
        .child(div().h(px1).fill_w().bg(divider))
        // Main body: scrollable track header column + divider + timeline canvas.
        .child(
            div()
                .row()
                .fill()
                .child(track_header_column(app, scale))
                .child(div().w(px1).fill_h().bg(divider))
                .child(timeline_canvas(app)),
        )
        // Compact bottom status bar.
        .child(div().h(px1).fill_w().bg(divider))
        .child(build_status_bar(app))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::{FontFace, FontSystem};
    use crate::ui::{Element, MeasureCx, PrepaintCx, Rect};

    #[test]
    fn status_bar_shrinks_long_clip_name_and_keeps_snap_visible_at_min_width() {
        let mut app = AppState::demo_offline();
        let clip_id = app.project().clips[0].id;
        app.selected_clip = Some(clip_id);

        // Give the clip a very long filename and lay out the status bar at MIN_WINDOW_W (720px).
        let long_name =
            "Splice_128bpm_Fm_Analog_Synth_Arp_Wet_Final_Master_v3_SuperLongExportName_2026.wav";
        let track0 = app.project().tracks[0].id;
        let asset_id = app
            .project()
            .clips
            .iter()
            .find_map(|c| c.asset_id)
            .expect("demo project has at least one asset-backed clip");
        let _ = app.perform(crate::app::AppAction::ApplyCommand(
            tempo_model::Command::AddAudioClip {
                track_id: track0,
                name: long_name.to_string(),
                asset_id,
                start: tempo_model::Tick::from_beats(32.0),
                length: tempo_model::Tick::from_beats(4.0),
            },
        ));
        let long_clip_id = app
            .project()
            .clips
            .iter()
            .find(|c| c.name == long_name)
            .unwrap()
            .id;
        app.selected_clip = Some(long_clip_id);

        let fonts = FontSystem::new();
        let mcx = MeasureCx {
            fonts: &fonts,
            scale_factor: 2.0,
        };

        // Measure and arrange at narrow 720px width: Snap group must stay inside [0, 720].
        let mut bar = build_status_bar(&app);
        let _ = bar.measure(&mcx);
        bar.arrange(Rect::new(0.0, 0.0, 720.0, STATUS_BAR_HEIGHT));
        let mut pp = PrepaintCx::new();
        bar.prepaint(&mut pp);
        let (hitboxes, _) = pp.finish();
        let snap_rect = hitboxes
            .iter()
            .find(|hb| hb.id == ElementId::new("status_snap"))
            .expect("status_snap hitbox recorded")
            .bounds;
        assert!(
            snap_rect.right() <= 720.0 - 11.5,
            "Snap readout overflowed 720px window: right={}",
            snap_rect.right()
        );

        // Verify `fit_text_with_ellipsis` shortens the long name cleanly to fit within 200px.
        let fitted = fonts.fit_text_with_ellipsis(
            clip::display_clip_name(long_name),
            200.0,
            10.5,
            FontFace::MonoRegular,
            2.0,
        );
        assert!(fitted.ends_with('…'));
        let (fitted_w, _) = fonts.measure_text(&fitted, 10.5, FontFace::MonoRegular, 2.0);
        assert!(fitted_w <= 200.5, "fitted width {fitted_w} exceeded 200px");

        // Verify full string is returned unmodified when it fits.
        let short = fonts.fit_text_with_ellipsis("kick_a", 200.0, 10.5, FontFace::MonoRegular, 2.0);
        assert_eq!(short, "kick_a");
    }
}

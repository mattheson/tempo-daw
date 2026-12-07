use tempo_engine::linear_to_db;
use tempo_model::{Command, Track, TrackId};

use crate::app::{AppAction, AppState, MeterBallistics, SessionKind};
use crate::arrangement::{COMPACT_TRACK_HEIGHT, snap_px};
use crate::arrangement::theme::{Theme, color_from_rgb};
use crate::quad::Color;
use crate::transport::paint_stereo_meter_vertical;
use crate::ui::{Align, CursorHint, Div, Edges, ElementId, canvas, div, text};

fn track_gain_id(track_id: TrackId) -> ElementId {
    ElementId::new(("track_gain", track_id))
}

fn format_gain_db(gain: f32) -> String {
    let db = linear_to_db(gain);
    if !db.is_finite() || gain <= 0.001 {
        "\u{2212}\u{221E} dB".to_string()
    } else if db.abs() < 0.05 {
        "0.0 dB".to_string()
    } else if db < 0.0 {
        format!("\u{2212}{:.1} dB", -db)
    } else {
        format!("+{db:.1} dB")
    }
}

/// Scrollable, clipped column of flat track header rows separated by hairlines.
pub(crate) fn track_header_column<'a>(app: &'a AppState, scale: f32) -> Div<'a, AppState> {
    let project = app.project();
    let vp = &app.viewport;
    let any_solo = project.any_solo();
    let selected_track = app
        .selected_clip
        .and_then(|cid| project.clip(cid))
        .map(|clip| clip.track_id);

    div()
        .col()
        .w(vp.header_width)
        .fill_h()
        .clip()
        .scroll_y(vp.scroll_y_px)
        .bg(Theme::header_bg())
        .id("track_header_column")
        .on_scroll(|ev, app: &mut AppState| {
            let count = app.project().tracks.len();
            app.viewport.pan(0.0, ev.dy, count, ev.bounds.h);
        })
        .on_middle_drag(|ev, app: &mut AppState| {
            let count = app.project().tracks.len();
            app.viewport.pan(0.0, ev.dy, count, ev.bounds.h);
        })
        .children(project.tracks.iter().enumerate().map(|(idx, track)| {
            track_header_row(
                idx,
                track,
                track.is_audible(any_solo),
                selected_track == Some(track.id),
                app.track_meter(idx),
                vp.track_height,
                scale,
            )
        }))
}

fn track_toggle_pill<'a>(
    label: &'static str,
    id_tag: &'static str,
    track_id: TrackId,
    engaged: bool,
    engaged_bg: Color,
    engaged_hover: Color,
    engaged_fg: Color,
    command: Command,
) -> Div<'a, AppState> {
    let (bg, hover, active, fg) = if engaged {
        (
            engaged_bg,
            engaged_hover,
            engaged_bg.mix_oklab(Color::BLACK, 0.14),
            engaged_fg,
        )
    } else {
        (
            Theme::pill_idle(),
            Theme::pill_hover(),
            Theme::pill_active(),
            Theme::text_secondary(),
        )
    };

    div()
        .row()
        .size(20.0, 18.0)
        .center()
        .rounded(4.0)
        .bg(bg)
        .hover_bg(hover)
        .active_bg(active)
        .id((id_tag, track_id))
        .on_click(move |app: &mut AppState| {
            app.perform(AppAction::ApplyCommand(command.clone()));
        })
        .child(text(label).size(10.0).medium().color(fg))
}

fn track_gain_slider<'a>(track_id: TrackId, gain: f32, gain_alpha: f32) -> Div<'a, AppState> {
    div()
        .row()
        .h(14.0)
        .fill_w()
        .padding(Edges {
            top: 0.0,
            right: 0.0,
            bottom: 0.0,
            left: 18.0,
        })
        .align_items(Align::Center)
        .gap(6.0)
        .child(div().row().h(12.0).fill_w().child(canvas(
            move |bounds, cx| {
                let id = track_gain_id(track_id);
                cx.insert_hitbox(id, bounds);
                cx.set_cursor(id, CursorHint::EwResize);
                cx.on_mouse_down(id, move |ev, app: &mut AppState| {
                    app.begin_session(SessionKind::TrackGain);
                    let next_gain = ((ev.x - ev.bounds.x) / ev.bounds.w.max(1.0)).clamp(0.0, 1.0);
                    app.apply_session_command(Command::SetTrackGain {
                        track_id,
                        gain: next_gain,
                    });
                });
                cx.on_drag(id, move |ev, app: &mut AppState| {
                    if ev.bounds.w <= 0.0 {
                        return;
                    }
                    let next_gain = ((ev.x - ev.bounds.x) / ev.bounds.w).clamp(0.0, 1.0);
                    app.apply_session_command(Command::SetTrackGain {
                        track_id,
                        gain: next_gain,
                    });
                });
            },
            move |bounds, cx| {
                let id = track_gain_id(track_id);
                let hot = cx.is_active(id) || cx.is_hovered(id);
                let rail_y = snap_px(bounds.y + (bounds.h - 2.0) * 0.5, cx.scale_factor);
                let fill_w = (bounds.w * gain).clamp(0.0, bounds.w);

                // 2px neutral rail + filled gain portion.
                cx.rounded_rect(
                    bounds.x,
                    rail_y,
                    bounds.w,
                    2.0,
                    1.0,
                    Theme::control_hover(),
                    0.0,
                    Color::TRANSPARENT,
                );
                if fill_w > 0.0 {
                    cx.rounded_rect(
                        bounds.x,
                        rail_y,
                        fill_w,
                        2.0,
                        1.0,
                        Theme::text_secondary().with_alpha(gain_alpha),
                        0.0,
                        Color::TRANSPARENT,
                    );
                }

                // 3x10px thumb; switches to accent on hover/drag.
                let thumb_x = (bounds.x + fill_w - 1.5)
                    .clamp(bounds.x, (bounds.right() - 3.0).max(bounds.x));
                let thumb_y = bounds.y + (bounds.h - 10.0) * 0.5;
                let thumb_color = if hot {
                    Theme::accent()
                } else {
                    Theme::text_primary().with_alpha(gain_alpha)
                };
                cx.rounded_rect(
                    thumb_x,
                    thumb_y,
                    3.0,
                    10.0,
                    1.5,
                    thumb_color,
                    0.0,
                    Color::TRANSPARENT,
                );
            },
        )))
        .child(
            div()
                .row()
                .w(50.0)
                .align_items(Align::Center)
                .child(div().fill())
                .child(
                    text(format_gain_db(gain))
                        .size(10.5)
                        .mono()
                        .color(Theme::text_tertiary()),
                ),
        )
}

/// Flat track header row: full-height 3px hue strip, index/name/M/S, gain rail + dB readout, and stereo meter.
fn track_header_row<'a>(
    index: usize,
    track: &'a Track,
    audible: bool,
    selected: bool,
    meter: MeterBallistics,
    height: f32,
    scale: f32,
) -> Div<'a, AppState> {
    let px1 = 1.0 / scale;
    let track_id = track.id;
    let track_color = color_from_rgb(track.color, 1.0);
    let compact = height < COMPACT_TRACK_HEIGHT;

    let row_bg = if selected {
        Theme::raised()
    } else {
        Theme::panel()
    };
    let name_color = if audible {
        Theme::text_primary()
    } else {
        Theme::text_tertiary()
    };
    let strip_alpha = if audible { 1.0 } else { 0.30 };
    let gain_alpha = if audible { 1.0 } else { 0.45 };

    let pad_y = if compact {
        ((height - 18.0 - px1) * 0.5).max(2.0)
    } else {
        ((height - 38.0 - px1) * 0.5).max(0.0)
    };

    let mut content = div()
        .col()
        .fill()
        .padding(Edges {
            top: pad_y,
            right: 8.0,
            bottom: pad_y,
            left: 10.0,
        })
        .gap(if compact { 0.0 } else { 6.0 })
        .child(
            div()
                .row()
                .h(18.0)
                .fill_w()
                .align_items(Align::Center)
                .gap(4.0)
                .child(
                    div().row().w(14.0).align_items(Align::Center).child(
                        text(format!("{}", index + 1))
                            .size(10.0)
                            .mono()
                            .color(Theme::text_disabled()),
                    ),
                )
                .child(
                    div()
                        .row()
                        .fill()
                        .align_items(Align::Center)
                        .clip()
                        .child(
                            text(track.name.as_str())
                                .size(12.5)
                                .medium()
                                .color(name_color),
                        ),
                )
                .child(track_toggle_pill(
                    "M",
                    "track_mute",
                    track_id,
                    track.muted,
                    Theme::text_primary(),
                    Color::WHITE,
                    Theme::panel(),
                    Command::ToggleTrackMute(track_id),
                ))
                .child(track_toggle_pill(
                    "S",
                    "track_solo",
                    track_id,
                    track.soloed,
                    Theme::solo(),
                    Theme::solo().mix_oklab(Color::WHITE, 0.14),
                    Theme::solo_ink(),
                    Command::ToggleTrackSolo(track_id),
                )),
        );

    if !compact {
        content = content.child(track_gain_slider(track_id, track.gain, gain_alpha));
    }

    div()
        .col()
        .h(height)
        .fill_w()
        .bg(row_bg)
        .child(
            div()
                .row()
                .fill()
                // Full-height 3px track hue strip flush with the window edge.
                .child(div().w(3.0).fill_h().bg(track_color.with_alpha(strip_alpha)))
                .child(content)
                // Compact right-edge stereo meter.
                .child(
                    div()
                        .row()
                        .w(15.0)
                        .fill_h()
                        .padding(Edges {
                            top: 7.0,
                            right: 5.0,
                            bottom: 7.0,
                            left: 0.0,
                        })
                        .child(canvas(
                            |_bounds, _cx| {},
                            move |bounds, cx| {
                                paint_stereo_meter_vertical(cx, bounds, meter);
                            },
                        )),
                ),
        )
        .child(div().h(px1).fill_w().bg(Theme::line()))
}

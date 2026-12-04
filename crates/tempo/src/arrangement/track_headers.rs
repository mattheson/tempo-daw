use tempo_model::{Command, Track, TrackId};

use crate::app::AppState;
use crate::arrangement::theme::{Theme, color_from_rgb};
use crate::quad::Color;
use crate::transport::{MeterBallistics, paint_stereo_meter_vertical};
use crate::ui::{Align, CursorHint, Div, Edges, ElementId, canvas, div, text};

fn track_gain_id(track_id: TrackId) -> ElementId {
    ElementId::new(("track_gain", track_id))
}

/// Scrollable, clipped column of track header cards.
pub(crate) fn track_header_column<'a>(app: &'a AppState) -> Div<'a, AppState> {
    let project = app.project();
    let vp = &app.viewport;
    let any_solo = project.any_solo();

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
            track_header_card(
                track,
                track.is_audible(any_solo),
                app.track_meter(idx),
                vp.track_height,
            )
        }))
}

/// Single track header row with color accent bar, track name, mute/solo buttons, gain bar, and live meter.
fn track_header_card<'a>(
    track: &'a Track,
    audible: bool,
    meter: MeterBallistics,
    height: f32,
) -> Div<'a, AppState> {
    let track_id = track.id;
    let track_color = color_from_rgb(track.color, 1.0);
    let pill_idle = Theme::pill_idle();
    let pill_hover = Theme::pill_hover();
    let pill_active = Theme::pill_active();

    let (mute_bg, mute_hover, mute_fg) = if track.muted {
        (
            Color::srgb(225, 165, 58, 0.92),
            Color::srgb(240, 182, 74, 1.0),
            Color::srgb(20, 22, 27, 1.0),
        )
    } else {
        (pill_idle, pill_hover, Color::srgb(172, 180, 196, 1.0))
    };

    let (solo_bg, solo_hover, solo_fg) = if track.soloed {
        (
            Color::srgb(74, 178, 238, 0.92),
            Color::srgb(96, 194, 248, 1.0),
            Color::srgb(20, 22, 27, 1.0),
        )
    } else {
        (pill_idle, pill_hover, Color::srgb(172, 180, 196, 1.0))
    };

    let name_color = if audible {
        Color::srgb(224, 230, 240, 1.0)
    } else {
        Color::srgb(112, 120, 136, 1.0)
    };
    let accent_alpha = if audible { 0.95 } else { 0.30 };
    let gain_alpha: f32 = if audible { 0.68 } else { 0.22 };

    div()
        .row()
        .h(height)
        .fill_w()
        .p_xy(6.0, 3.0)
        .child(
            div()
                .row()
                .fill()
                .rounded(5.0)
                .bg(Theme::card_bg())
                .border(1.0, Theme::card_border())
                .child(
                    div()
                        .w(5.0)
                        .fill_h()
                        .rounded(3.0)
                        .bg(track_color.with_alpha(accent_alpha)),
                )
                .child(
                    div()
                        .col()
                        .grow()
                        .padding(Edges {
                            top: 8.0,
                            right: 8.0,
                            bottom: 10.0,
                            left: 10.0,
                        })
                        .gap(8.0)
                        .child(
                            div()
                                .row()
                                .h(18.0)
                                .fill_w()
                                .align_items(Align::Center)
                                .gap(5.0)
                                .child(
                                    div()
                                        .row()
                                        .grow()
                                        .align_items(Align::Center)
                                        .clip()
                                        .child(
                                            text(track.name.as_str())
                                                .size(12.0)
                                                .color(name_color),
                                        ),
                                )
                                .child(
                                    div()
                                        .row()
                                        .size(20.0, 18.0)
                                        .center()
                                        .rounded(4.0)
                                        .bg(mute_bg)
                                        .hover_bg(mute_hover)
                                        .active_bg(pill_active)
                                        .id(("track_mute", track_id))
                                        .on_click(move |app: &mut AppState| {
                                            app.apply(Command::ToggleTrackMute(track_id));
                                        })
                                        .child(text("M").size(10.0).color(mute_fg)),
                                )
                                .child(
                                    div()
                                        .row()
                                        .size(20.0, 18.0)
                                        .center()
                                        .rounded(4.0)
                                        .bg(solo_bg)
                                        .hover_bg(solo_hover)
                                        .active_bg(pill_active)
                                        .id(("track_solo", track_id))
                                        .on_click(move |app: &mut AppState| {
                                            app.apply(Command::ToggleTrackSolo(track_id));
                                        })
                                        .child(text("S").size(10.0).color(solo_fg)),
                                ),
                        )
                        .child(div().grow())
                        .child(
                            div()
                                .row()
                                .h(8.0)
                                .fill_w()
                                .rounded(4.0)
                                .bg(Color::srgb(20, 22, 27, 1.0))
                                .child(canvas(
                                    move |bounds, cx| {
                                        let id = track_gain_id(track_id);
                                        cx.insert_hitbox(id, bounds);
                                        cx.set_cursor(id, CursorHint::Pointer);
                                        cx.on_mouse_down(id, move |ev, app: &mut AppState| {
                                            app.begin_undo_gesture();
                                            let gain = ((ev.x - ev.bounds.x) / ev.bounds.w.max(1.0))
                                                .clamp(0.0, 1.0);
                                            app.apply(Command::SetTrackGain { track_id, gain });
                                        });
                                        cx.on_drag(id, move |ev, app: &mut AppState| {
                                            if ev.bounds.w <= 0.0 {
                                                return;
                                            }
                                            let gain = ((ev.x - ev.bounds.x) / ev.bounds.w)
                                                .clamp(0.0, 1.0);
                                            app.apply(Command::SetTrackGain { track_id, gain });
                                        });
                                    },
                                    move |bounds, cx| {
                                        let id = track_gain_id(track_id);
                                        let fill_w = bounds.w * track.gain;
                                        let alpha = if cx.is_active(id) || cx.is_hovered(id) {
                                            (gain_alpha + 0.22).min(1.0)
                                        } else {
                                            gain_alpha
                                        };
                                        cx.rounded_rect(
                                            bounds.x,
                                            bounds.y,
                                            fill_w,
                                            bounds.h,
                                            4.0,
                                            track_color.with_alpha(alpha),
                                            0.0,
                                            Color::TRANSPARENT,
                                        );
                                    },
                                )),
                        ),
                )
                .child(
                    div()
                        .row()
                        .w(16.0)
                        .fill_h()
                        .padding(Edges {
                            top: 6.0,
                            right: 5.0,
                            bottom: 6.0,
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
}

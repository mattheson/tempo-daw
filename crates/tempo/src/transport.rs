//! Top transport bar (doubling as the unified macOS title bar) and shared stereo level meters.

use tempo_core::Command;

use crate::app::{AppAction, AppState, BounceStatus, MeterBallistics, SessionKind};
use crate::arrangement::Theme;
use crate::quad::{Color, Direction};
use crate::ui::{
    Align, CursorHint, Div, ElementId, FontFace, Justify, PaintCx, Rect, canvas, div, paint_canvas,
    text,
};

/// Height of the top transport bar in logical points.
pub const TRANSPORT_BAR_HEIGHT: f32 = 44.0;

const METER_MIN_DB: f32 = -60.0;
const METER_HOT_NORM: f32 = 0.84;
const METER_RED_NORM: f32 = 0.98;

/// Map a linear amplitude to `0.0..=1.0` on a `-60 dBFS .. 0 dBFS` meter scale via [`tempo_core::linear_to_meter_norm`].
#[inline]
pub fn linear_to_meter_norm(linear: f32) -> f32 {
    tempo_core::linear_to_meter_norm(linear, METER_MIN_DB)
}

#[inline]
fn meter_zone_color(norm: f32, alpha: f32) -> Color {
    if norm >= METER_RED_NORM {
        Theme::rec().with_alpha(alpha)
    } else if norm >= METER_HOT_NORM {
        Theme::hot().with_alpha(alpha)
    } else {
        Theme::text_primary().with_alpha(alpha)
    }
}

#[inline]
fn meter_zones(alpha: f32) -> [(f32, f32, Color); 3] {
    [
        (0.0, METER_HOT_NORM, Theme::text_primary().with_alpha(alpha)),
        (METER_HOT_NORM, METER_RED_NORM, Theme::hot().with_alpha(alpha)),
        (METER_RED_NORM, 1.0, Theme::rec().with_alpha(alpha)),
    ]
}

/// Paint one meter fill split across monochrome (`< 0.84`), amber (`0.84..0.98`), and red (`>= 0.98`) zones.
fn paint_meter_bar(cx: &mut PaintCx, bar: Rect, vertical: bool, level: f32, alpha: f32) {
    if level <= 0.0 {
        return;
    }
    for (z0, z1, col) in meter_zones(alpha) {
        if level <= z0 {
            break;
        }
        let end_n = level.min(z1);
        if vertical {
            let y0 = bar.bottom() - bar.h * end_n;
            let seg_h = bar.bottom() - bar.h * z0 - y0;
            if seg_h > 0.0 {
                cx.rect(bar.x, y0, bar.w, seg_h, col);
            }
        } else {
            let seg_w = bar.w * (end_n - z0);
            if seg_w > 0.0 {
                cx.rect(bar.x + bar.w * z0, bar.y, seg_w, bar.h, col);
            }
        }
    }
}

/// Paint a stereo meter (vertical L|R or horizontal L/R) with peak ghost, solid RMS, `1` pt hold line, and optional horizontal clip latch.
fn paint_stereo_meter(
    cx: &mut PaintCx,
    bounds: Rect,
    meter: MeterBallistics,
    vertical: bool,
    clipped: bool,
) {
    let gap = 2.0;
    let [rect_l, rect_r] = if vertical {
        let bar_w = ((bounds.w - gap) * 0.5).max(2.0);
        let inner_h = bounds.h.max(1.0);
        [
            Rect::new(bounds.x, bounds.y, bar_w, inner_h),
            Rect::new(bounds.x + bar_w + gap, bounds.y, bar_w, inner_h),
        ]
    } else {
        let bar_h = 4.0_f32.min(((bounds.h - gap) * 0.5).max(2.0));
        let y0 = bounds.y + (bounds.h - (bar_h * 2.0 + gap)) * 0.5;
        let inner_w = bounds.w.max(1.0);
        [
            Rect::new(bounds.x, y0, inner_w, bar_h),
            Rect::new(bounds.x, y0 + bar_h + gap, inner_w, bar_h),
        ]
    };

    for (bar, peak, rms, hold) in [
        (rect_l, meter.peak_l, meter.rms_l, meter.hold_l),
        (rect_r, meter.peak_r, meter.rms_r, meter.hold_r),
    ] {
        cx.fill_rounded_rect(bar.x, bar.y, bar.w, bar.h, 1.5, Theme::well());
        paint_meter_bar(cx, bar, vertical, linear_to_meter_norm(peak), 0.36);
        paint_meter_bar(cx, bar, vertical, linear_to_meter_norm(rms), 1.0);

        let hold_n = linear_to_meter_norm(hold);
        if hold_n > 0.01 {
            let col = meter_zone_color(hold_n, 1.0);
            if vertical {
                let y = (bar.bottom() - bar.h * hold_n).clamp(bar.y, bar.bottom() - 1.0);
                cx.rect(bar.x, y, bar.w, 1.0, col);
            } else {
                let x = (bar.x + bar.w * hold_n - 1.0).clamp(bar.x, bar.right() - 1.0);
                cx.rect(x, bar.y, 1.0, bar.h, col);
            }
        }
        if !vertical && clipped {
            let latch_w = (bar.w * 0.035).max(2.5);
            cx.fill_rounded_rect(bar.right() - latch_w, bar.y, latch_w, bar.h, 1.0, Theme::rec());
        }
    }
}

/// Paint a compact vertical stereo meter in `bounds` (logical points) without a clip latch.
pub fn paint_stereo_meter_vertical(cx: &mut PaintCx, bounds: Rect, meter: MeterBallistics) {
    paint_stereo_meter(cx, bounds, meter, true, false);
}

fn bpm_control_id() -> ElementId {
    ElementId::new("transport_bpm")
}

fn format_elapsed_time(seconds: f64) -> String {
    let total_ms = (seconds.max(0.0) * 1000.0).round() as u64;
    let mins = total_ms / 60_000;
    let secs = (total_ms / 1_000) % 60;
    let ms = total_ms % 1_000;
    format!("{mins}:{secs:02}.{ms:03}")
}

fn paint_home_icon(cx: &mut PaintCx, bounds: Rect, color: Color) {
    let mid_x = bounds.x + bounds.w * 0.5;
    let mid_y = bounds.y + bounds.h * 0.5;
    cx.fill_rounded_rect(mid_x - 4.5, mid_y - 4.5, 1.6, 9.0, 0.5, color);
    cx.triangle(mid_x - 2.0, mid_y - 4.5, 6.5, 9.0, Direction::Left, color);
}

fn paint_play_icon(cx: &mut PaintCx, bounds: Rect, color: Color) {
    let mid_x = bounds.x + bounds.w * 0.5;
    let mid_y = bounds.y + bounds.h * 0.5;
    cx.triangle(mid_x - 3.5, mid_y - 4.8, 8.0, 9.6, Direction::Right, color);
}

fn paint_stop_icon(cx: &mut PaintCx, bounds: Rect, color: Color) {
    let mid_x = bounds.x + bounds.w * 0.5;
    let mid_y = bounds.y + bounds.h * 0.5;
    cx.fill_rounded_rect(mid_x - 4.0, mid_y - 4.0, 8.0, 8.0, 1.4, color);
}

fn paint_loop_icon(cx: &mut PaintCx, bounds: Rect, color: Color) {
    let mid_x = bounds.x + bounds.w * 0.5;
    let mid_y = bounds.y + bounds.h * 0.5;
    // Top bar + left down-leg + right-pointing arrowhead.
    cx.fill_rounded_rect(mid_x - 5.0, mid_y - 3.6, 7.8, 1.4, 0.7, color);
    cx.fill_rounded_rect(mid_x - 5.0, mid_y - 3.6, 1.4, 3.6, 0.7, color);
    cx.triangle(mid_x + 2.2, mid_y - 5.2, 3.2, 4.6, Direction::Right, color);
    // Bottom bar + right up-leg + left-pointing arrowhead.
    cx.fill_rounded_rect(mid_x - 2.8, mid_y + 2.2, 7.8, 1.4, 0.7, color);
    cx.fill_rounded_rect(mid_x + 3.6, mid_y, 1.4, 3.6, 0.7, color);
    cx.triangle(mid_x - 5.4, mid_y + 0.6, 3.2, 4.6, Direction::Left, color);
}

fn paint_export_icon(cx: &mut PaintCx, bounds: Rect, color: Color) {
    let mid_x = bounds.x + bounds.w * 0.5;
    let mid_y = bounds.y + bounds.h * 0.5;
    // Upward arrow stem + head.
    cx.fill_rounded_rect(mid_x - 0.7, mid_y - 2.5, 1.4, 4.8, 0.5, color);
    cx.triangle(mid_x - 3.0, mid_y - 5.2, 6.0, 3.4, Direction::Up, color);
    // Open tray along the bottom.
    cx.fill_rounded_rect(mid_x - 4.8, mid_y + 3.4, 9.6, 1.4, 0.7, color);
    cx.fill_rounded_rect(mid_x - 4.8, mid_y + 1.4, 1.4, 3.4, 0.5, color);
    cx.fill_rounded_rect(mid_x + 3.4, mid_y + 1.4, 1.4, 3.4, 0.5, color);
}

fn transport_icon_button<'a>(
    id: &'static str,
    engaged: bool,
    on_click: impl FnMut(&mut AppState) + 'static,
    paint_icon: impl Fn(&mut PaintCx, Rect, Color) + 'static,
) -> Div<'a, AppState> {
    let accent = Theme::accent();
    let (hover_bg, active_bg) = if engaged {
        (Theme::hover_tint(accent), Theme::active_tint(accent))
    } else {
        (Theme::control(), Theme::raised())
    };

    let mut btn = div()
        .row()
        .size(26.0, 24.0)
        .center()
        .rounded(5.0)
        .hover_bg(hover_bg)
        .active_bg(active_bg)
        .id(id)
        .on_click(on_click)
        .child(div().size(14.0, 14.0).child(paint_canvas(move |bounds, cx| {
            let hovered = cx.is_hovered(ElementId::new(id));
            let col = if engaged {
                Theme::accent_ink()
            } else if hovered {
                Theme::text_primary()
            } else {
                Theme::text_secondary()
            };
            paint_icon(cx, bounds, col);
        })));
    if engaged {
        btn = btn.bg(accent);
    }
    btn
}

fn build_bpm_control<'a>(bpm_num: String) -> Div<'a, AppState> {
    div().size(74.0, 22.0).child(canvas(
        move |bounds, cx| {
            let id = bpm_control_id();
            cx.insert_hitbox(id, bounds);
            cx.set_cursor(id, CursorHint::NsResize);
            cx.on_mouse_down(id, |_ev, app: &mut AppState| {
                app.begin_session(SessionKind::Tempo);
            });
            cx.on_drag(id, move |ev, app: &mut AppState| {
                let step = if ev.modifiers.shift { 0.05 } else { 0.25 };
                let next = (app.project().tempo.bpm - ev.dy as f64 * step).clamp(20.0, 400.0);
                app.apply_session_command(Command::SetTempo(next));
            });
            cx.on_scroll(id, move |ev, app: &mut AppState| {
                // Scale by scroll magnitude so trackpad momentum doesn't jump BPM uncontrollably.
                let sensitivity = if ev.shift { 0.01 } else { 0.05 };
                let delta = (ev.dy as f64 * sensitivity).clamp(-2.0, 2.0);
                if delta.abs() > 1e-4 {
                    let next = (app.project().tempo.bpm + delta).clamp(20.0, 400.0);
                    app.perform(AppAction::ScrollTempo(next));
                }
            });
        },
        move |bounds, cx| {
            let id = bpm_control_id();
            let active = cx.is_active(id);
            let hovered = cx.is_hovered(id);
            if active || hovered {
                cx.rounded_rect(
                    bounds.x,
                    bounds.y,
                    bounds.w,
                    bounds.h,
                    4.0,
                    Color::srgb(255, 255, 255, 0.04),
                    1.0,
                    if active {
                        Theme::accent()
                    } else {
                        Theme::line2()
                    },
                );
            }
            let val_color = if active {
                Theme::accent()
            } else {
                Theme::text_primary()
            };
            let (vw, vh) = cx
                .fonts
                .measure_text(&bpm_num, 12.0, FontFace::MonoRegular, cx.scale_factor);
            let (uw, uh) = cx
                .fonts
                .measure_text("bpm", 10.5, FontFace::UiRegular, cx.scale_factor);
            let gap = 4.0;
            let start_x = bounds.x + (bounds.w - (vw + gap + uw)) * 0.5;
            let vy = bounds.y + (bounds.h - vh) * 0.5;
            let uy = bounds.y + (bounds.h - uh) * 0.5 + 0.5;
            cx.draw_text(start_x, vy, &bpm_num, 12.0, FontFace::MonoRegular, val_color);
            cx.draw_text(
                start_x + vw + gap,
                uy,
                "bpm",
                10.5,
                FontFace::UiRegular,
                Theme::text_tertiary(),
            );
        },
    ))
}

fn build_lcd<'a>(pos_label: String, time_label: String, bpm_num: String) -> Div<'a, AppState> {
    div()
        .row()
        .h(30.0)
        .p_xy(12.0, 0.0)
        .align_items(Align::Center)
        .gap(10.0)
        .rounded(7.0)
        .bg(Theme::well())
        .border(1.0, Theme::line())
        .child(
            div()
                .row()
                .w(64.0)
                .align_items(Align::Center)
                .clip()
                .child(
                    text(pos_label)
                        .size(14.5)
                        .mono_medium()
                        .color(Theme::text_primary()),
                ),
        )
        .child(
            div()
                .row()
                .w(64.0)
                .align_items(Align::Center)
                .clip()
                .child(
                    text(time_label)
                        .size(11.0)
                        .mono()
                        .color(Theme::text_tertiary()),
                ),
        )
        .child(div().size(1.0, 14.0).bg(Theme::line2()))
        .child(build_bpm_control(bpm_num))
        .child(div().size(1.0, 14.0).bg(Theme::line2()))
        .child(text("4/4").size(12.0).mono().color(Theme::text_primary()))
}

fn build_right_zone<'a>(
    master_meter: MeterBallistics,
    clipped: bool,
    bounce_status: &BounceStatus,
) -> Div<'a, AppState> {
    let solid = |label, bg, fg| (label, bg, Theme::hover_tint(bg), Theme::active_tint(bg), fg);
    let (export_label, export_bg, export_hover, export_active, export_fg) = match bounce_status {
        BounceStatus::Idle => (
            "Export",
            Theme::control(),
            Theme::control_hover(),
            Theme::raised(),
            Theme::text_secondary(),
        ),
        BounceStatus::Running => solid("Exporting", Theme::hot(), Theme::solo_ink()),
        BounceStatus::Finished { .. } => solid("Saved", Theme::accent(), Theme::accent_ink()),
        BounceStatus::Failed { .. } => solid("Error", Theme::rec(), Color::WHITE),
    };

    div()
        .row()
        .fill()
        .min_w(196.0)
        .align_items(Align::Center)
        .justify(Justify::End)
        .gap(10.0)
        // Slim monochrome stereo master meter (right-edge red clip latch; click to clear).
        .child(
            div()
                .row()
                .size(92.0, 18.0)
                .center()
                .id("transport_master_meter")
                .on_click(|app: &mut AppState| {
                    app.perform(AppAction::ClearMasterMeterClip);
                })
                .child(div().size(92.0, 14.0).child(paint_canvas(move |bounds, cx| {
                    paint_stereo_meter(cx, bounds, master_meter, false, clipped);
                }))),
        )
        // Offline WAV bounce button (Cmd+Shift+R).
        .child(
            div()
                .row()
                .h(24.0)
                .p_xy(9.0, 0.0)
                .align_items(Align::Center)
                .gap(5.0)
                .rounded(5.0)
                .bg(export_bg)
                .hover_bg(export_hover)
                .active_bg(export_active)
                .id("transport_export")
                .on_click(|app: &mut AppState| {
                    app.perform(AppAction::StartBounce);
                })
                .child(div().size(13.0, 13.0).child(paint_canvas(move |bounds, cx| {
                    paint_export_icon(cx, bounds, export_fg);
                })))
                .child(text(export_label).size(11.5).medium().color(export_fg)),
        )
}

/// Build the 3-zone top transport bar (traffic-light spacer, centered transport/LCD/loop cluster, right master meter + export) doubling as the unified macOS title bar.
pub fn build_transport_bar<'a>(app: &'a AppState) -> Div<'a, AppState> {
    let playing = app.is_playing();
    let project = app.project();
    let looping = project.loop_region.enabled;
    let playhead = app.playhead();
    let (bar, beat, sixteenth) = playhead.bar_beat_sixteenth();
    let pos_label = format!("{bar}.{beat}.{sixteenth}");
    let time_label = format_elapsed_time(project.tempo.tick_to_seconds(playhead));
    let bpm_num = format!("{:.2}", project.tempo.bpm);

    let rtz_btn = transport_icon_button(
        "transport_rtz",
        false,
        |app: &mut AppState| {
            app.perform(AppAction::ReturnToZero);
        },
        paint_home_icon,
    );
    let play_btn = transport_icon_button(
        "transport_play",
        playing,
        |app: &mut AppState| {
            app.perform(AppAction::TogglePlayback);
        },
        move |cx, bounds, col| {
            if playing {
                paint_stop_icon(cx, bounds, col);
            } else {
                paint_play_icon(cx, bounds, col);
            }
        },
    );
    let loop_btn = transport_icon_button(
        "transport_loop",
        looping,
        |app: &mut AppState| {
            app.perform(AppAction::ToggleLoop);
        },
        paint_loop_icon,
    );

    let center_zone = div()
        .row()
        .fill_h()
        .align_items(Align::Center)
        .gap(10.0)
        .child(
            div()
                .row()
                .align_items(Align::Center)
                .gap(2.0)
                .child(rtz_btn)
                .child(play_btn),
        )
        .child(build_lcd(pos_label, time_label, bpm_num))
        .child(div().row().align_items(Align::Center).gap(2.0).child(loop_btn));

    div()
        .row()
        .h(TRANSPORT_BAR_HEIGHT)
        .fill_w()
        .p_xy(12.0, 0.0)
        .align_items(Align::Center)
        .gap(12.0)
        .bg(Theme::raised())
        .child(div().fill())
        .child(center_zone)
        .child(build_right_zone(
            app.master_meter(),
            app.master_meter_clipped(),
            app.bounce_status(),
        ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::SceneBatch;
    use crate::text::FontSystem;
    use crate::ui::{InteractionState, render_ui_frame};

    #[test]
    fn transport_bar_fits_narrow_window_and_centers_when_wide() {
        let app = AppState::demo_offline();
        let mut fonts = FontSystem::new();
        let mut scene = SceneBatch::default();

        // At minimum window width (720px), Export button must stay fully inside the window.
        let mut narrow_interaction = InteractionState::default();
        let mut narrow_bar = build_transport_bar(&app);
        render_ui_frame(
            &mut narrow_bar,
            (720.0, TRANSPORT_BAR_HEIGHT),
            2.0,
            &mut narrow_interaction,
            &mut fonts,
            &mut scene,
        );
        let export_bounds = narrow_interaction
            .bounds_of(ElementId::new("transport_export"))
            .expect("export button hitbox");
        let rtz_bounds = narrow_interaction
            .bounds_of(ElementId::new("transport_rtz"))
            .expect("rtz button hitbox");
        assert!(
            export_bounds.right() <= 720.0,
            "export right edge {} overflowed 720px window",
            export_bounds.right()
        );
        assert!(
            rtz_bounds.x >= 80.0,
            "rtz button x {} encroached on macOS traffic lights",
            rtz_bounds.x
        );

        // At 1280px, the center transport cluster should remain horizontally centered.
        let mut wide_interaction = InteractionState::default();
        let mut wide_bar = build_transport_bar(&app);
        render_ui_frame(
            &mut wide_bar,
            (1280.0, TRANSPORT_BAR_HEIGHT),
            2.0,
            &mut wide_interaction,
            &mut fonts,
            &mut scene,
        );
        let wide_rtz = wide_interaction
            .bounds_of(ElementId::new("transport_rtz"))
            .unwrap();
        let wide_loop = wide_interaction
            .bounds_of(ElementId::new("transport_loop"))
            .unwrap();
        let center_mid = (wide_rtz.x + wide_loop.right()) * 0.5;
        assert!(
            (center_mid - 640.0).abs() < 1.0,
            "center cluster midpoint {center_mid} drifted from 640.0"
        );
    }
}

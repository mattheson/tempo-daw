use tempo_engine::MeterReading;
use tempo_model::Command;

use crate::app::{AppState, BounceStatus};
use crate::arrangement::Theme;
use crate::quad::{Color, Direction};
use crate::ui::{Align, CursorHint, Div, ElementId, FontFace, PaintCx, Rect, canvas, div, text};

pub const TRANSPORT_BAR_HEIGHT: f32 = 44.0;

#[cfg(target_os = "macos")]
const TRAFFIC_LIGHT_SPACER: f32 = 66.0;
#[cfg(not(target_os = "macos"))]
const TRAFFIC_LIGHT_SPACER: f32 = 0.0;

const METER_MIN_DB: f32 = -60.0;
const METER_FALLOFF_DB_PER_SEC: f32 = 30.0;
const PEAK_HOLD_SECONDS: f32 = 0.65;
const PEAK_HOLD_FALLOFF_DB_PER_SEC: f32 = 18.0;

/// UI-side ballistic smoothing state for one stereo channel pair (peak, RMS, and peak hold).
#[derive(Clone, Copy, Debug)]
pub struct MeterBallistics {
    pub peak_l: f32,
    pub peak_r: f32,
    pub rms_l: f32,
    pub rms_r: f32,
    pub hold_l: f32,
    pub hold_r: f32,
    hold_timer_l: f32,
    hold_timer_r: f32,
}

impl Default for MeterBallistics {
    fn default() -> Self {
        Self {
            peak_l: 0.0,
            peak_r: 0.0,
            rms_l: 0.0,
            rms_r: 0.0,
            hold_l: 0.0,
            hold_r: 0.0,
            hold_timer_l: 0.0,
            hold_timer_r: 0.0,
        }
    }
}

impl MeterBallistics {
    /// Update meter ballistics from raw linear amplitudes over elapsed frame delta `dt_sec`.
    pub fn update(&mut self, reading: MeterReading, dt_sec: f32) {
        let dt = dt_sec.clamp(0.0, 0.1);
        let decay = 10.0_f32.powf((-METER_FALLOFF_DB_PER_SEC * dt) / 20.0);
        let hold_decay = 10.0_f32.powf((-PEAK_HOLD_FALLOFF_DB_PER_SEC * dt) / 20.0);

        self.peak_l = reading.peak_l.max(self.peak_l * decay);
        self.peak_r = reading.peak_r.max(self.peak_r * decay);
        self.rms_l = reading.rms_l.max(self.rms_l * decay);
        self.rms_r = reading.rms_r.max(self.rms_r * decay);

        update_hold(&mut self.hold_l, &mut self.hold_timer_l, reading.peak_l, dt, hold_decay);
        update_hold(&mut self.hold_r, &mut self.hold_timer_r, reading.peak_r, dt, hold_decay);

        // Flush below -66 dB so idle meters settle cleanly to zero.
        if self.peak_l < 5e-4 {
            self.peak_l = 0.0;
        }
        if self.peak_r < 5e-4 {
            self.peak_r = 0.0;
        }
        if self.rms_l < 5e-4 {
            self.rms_l = 0.0;
        }
        if self.rms_r < 5e-4 {
            self.rms_r = 0.0;
        }
        if self.hold_l < 5e-4 {
            self.hold_l = 0.0;
        }
        if self.hold_r < 5e-4 {
            self.hold_r = 0.0;
        }
    }

    pub fn is_active(&self) -> bool {
        self.peak_l > 0.0 || self.peak_r > 0.0 || self.hold_l > 0.0 || self.hold_r > 0.0
    }
}

fn update_hold(hold: &mut f32, timer: &mut f32, sample_peak: f32, dt: f32, hold_decay: f32) {
    if sample_peak >= *hold {
        *hold = sample_peak;
        *timer = PEAK_HOLD_SECONDS;
    } else if *timer > 0.0 {
        *timer = (*timer - dt).max(0.0);
    } else {
        *hold *= hold_decay;
    }
}

/// Map a linear amplitude to `0.0..=1.0` on a `-60 dBFS .. 0 dBFS` meter scale.
#[inline]
pub fn linear_to_meter_norm(linear: f32) -> f32 {
    if linear <= 1e-4 {
        return 0.0;
    }
    let db = 20.0 * linear.log10();
    ((db - METER_MIN_DB) / -METER_MIN_DB).clamp(0.0, 1.0)
}

#[inline]
fn meter_zone_color(norm: f32, alpha: f32) -> Color {
    if norm >= 0.98 {
        Theme::rec().with_alpha(alpha)
    } else if norm >= 0.84 {
        Theme::hot().with_alpha(alpha)
    } else {
        Theme::text_primary().with_alpha(alpha)
    }
}

/// Paint one vertical meter fill split across monochrome (<0.84), amber (0.84..0.98), and red (>=0.98) zones.
fn paint_meter_bar_vertical(
    cx: &mut PaintCx,
    x: f32,
    bottom: f32,
    w: f32,
    inner_h: f32,
    level: f32,
    alpha: f32,
) {
    if level <= 0.0 {
        return;
    }
    let zones = [
        (0.0_f32, 0.84_f32, Theme::text_primary().with_alpha(alpha)),
        (0.84_f32, 0.98_f32, Theme::hot().with_alpha(alpha)),
        (0.98_f32, 1.0_f32, Theme::rec().with_alpha(alpha)),
    ];
    for (z0, z1, col) in zones {
        if level <= z0 {
            break;
        }
        let top_n = level.min(z1);
        let y0 = bottom - inner_h * top_n;
        let y1 = bottom - inner_h * z0;
        let seg_h = y1 - y0;
        if seg_h > 0.0 {
            cx.rect(x, y0, w, seg_h, col);
        }
    }
}

/// Paint one horizontal meter fill split across monochrome (<0.84), amber (0.84..0.98), and red (>=0.98) zones.
fn paint_meter_bar_horizontal(
    cx: &mut PaintCx,
    x0: f32,
    y: f32,
    inner_w: f32,
    h: f32,
    level: f32,
    alpha: f32,
) {
    if level <= 0.0 {
        return;
    }
    let zones = [
        (0.0_f32, 0.84_f32, Theme::text_primary().with_alpha(alpha)),
        (0.84_f32, 0.98_f32, Theme::hot().with_alpha(alpha)),
        (0.98_f32, 1.0_f32, Theme::rec().with_alpha(alpha)),
    ];
    for (z0, z1, col) in zones {
        if level <= z0 {
            break;
        }
        let end_n = level.min(z1);
        let sx = x0 + inner_w * z0;
        let sw = inner_w * (end_n - z0);
        if sw > 0.0 {
            cx.rect(sx, y, sw, h, col);
        }
    }
}

/// Paint a compact monochrome vertical stereo meter (peak ghost + solid RMS + 1px hold line).
pub fn paint_stereo_meter_vertical(cx: &mut PaintCx, bounds: Rect, meter: MeterBallistics) {
    let gap = 2.0;
    let bar_w = ((bounds.w - gap) * 0.5).max(2.0);
    let inner_h = bounds.h.max(1.0);
    let bottom = bounds.y + inner_h;
    let px1 = (1.0 / cx.scale_factor).max(1.0);

    let channels = [
        (bounds.x, meter.peak_l, meter.rms_l, meter.hold_l),
        (
            bounds.x + bar_w + gap,
            meter.peak_r,
            meter.rms_r,
            meter.hold_r,
        ),
    ];

    for (x, peak, rms, hold) in channels {
        cx.rounded_rect(
            x,
            bounds.y,
            bar_w,
            inner_h,
            1.5,
            Theme::well(),
            0.0,
            Color::TRANSPARENT,
        );

        let peak_n = linear_to_meter_norm(peak);
        let rms_n = linear_to_meter_norm(rms);
        let hold_n = linear_to_meter_norm(hold);

        paint_meter_bar_vertical(cx, x, bottom, bar_w, inner_h, peak_n, 0.36);
        paint_meter_bar_vertical(cx, x, bottom, bar_w, inner_h, rms_n, 1.0);
        if hold_n > 0.01 {
            let y = (bottom - inner_h * hold_n).clamp(bounds.y, bottom - px1);
            cx.rect(x, y, bar_w, px1, meter_zone_color(hold_n, 1.0));
        }
    }
}

/// Paint a slim monochrome horizontal stereo meter (used for the master output in the transport bar).
/// When `clipped` is true, the last 2% latches red until the user clicks the meter to clear it.
pub fn paint_stereo_meter_horizontal(
    cx: &mut PaintCx,
    bounds: Rect,
    meter: MeterBallistics,
    clipped: bool,
) {
    let gap = 2.0;
    let bar_h = 4.0_f32.min(((bounds.h - gap) * 0.5).max(2.0));
    let total_h = bar_h * 2.0 + gap;
    let y0 = bounds.y + (bounds.h - total_h) * 0.5;
    let inner_w = bounds.w.max(1.0);
    let x0 = bounds.x;
    let px1 = (1.0 / cx.scale_factor).max(1.0);

    let channels = [
        (y0, meter.peak_l, meter.rms_l, meter.hold_l),
        (y0 + bar_h + gap, meter.peak_r, meter.rms_r, meter.hold_r),
    ];

    for (y, peak, rms, hold) in channels {
        cx.rounded_rect(
            x0,
            y,
            inner_w,
            bar_h,
            1.5,
            Theme::well(),
            0.0,
            Color::TRANSPARENT,
        );

        let peak_n = linear_to_meter_norm(peak);
        let rms_n = linear_to_meter_norm(rms);
        let hold_n = linear_to_meter_norm(hold);

        paint_meter_bar_horizontal(cx, x0, y, inner_w, bar_h, peak_n, 0.36);
        paint_meter_bar_horizontal(cx, x0, y, inner_w, bar_h, rms_n, 1.0);
        if hold_n > 0.01 {
            let hx = (x0 + inner_w * hold_n - px1).clamp(x0, x0 + inner_w - px1);
            cx.rect(hx, y, px1, bar_h, meter_zone_color(hold_n, 1.0));
        }
        if clipped {
            let latch_w = (inner_w * 0.035).max(2.5);
            cx.rounded_rect(
                x0 + inner_w - latch_w,
                y,
                latch_w,
                bar_h,
                1.0,
                Theme::rec(),
                0.0,
                Color::TRANSPARENT,
            );
        }
    }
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
    cx.rounded_rect(
        mid_x - 4.5,
        mid_y - 4.5,
        1.6,
        9.0,
        0.5,
        color,
        0.0,
        Color::TRANSPARENT,
    );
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
    cx.rounded_rect(
        mid_x - 4.0,
        mid_y - 4.0,
        8.0,
        8.0,
        1.4,
        color,
        0.0,
        Color::TRANSPARENT,
    );
}

fn paint_loop_icon(cx: &mut PaintCx, bounds: Rect, color: Color) {
    let mid_x = bounds.x + bounds.w * 0.5;
    let mid_y = bounds.y + bounds.h * 0.5;
    // Top bar + left down-leg + right-pointing arrowhead.
    cx.rounded_rect(
        mid_x - 5.0,
        mid_y - 3.6,
        7.8,
        1.4,
        0.7,
        color,
        0.0,
        Color::TRANSPARENT,
    );
    cx.rounded_rect(
        mid_x - 5.0,
        mid_y - 3.6,
        1.4,
        3.6,
        0.7,
        color,
        0.0,
        Color::TRANSPARENT,
    );
    cx.triangle(mid_x + 2.2, mid_y - 5.2, 3.2, 4.6, Direction::Right, color);
    // Bottom bar + right up-leg + left-pointing arrowhead.
    cx.rounded_rect(
        mid_x - 2.8,
        mid_y + 2.2,
        7.8,
        1.4,
        0.7,
        color,
        0.0,
        Color::TRANSPARENT,
    );
    cx.rounded_rect(
        mid_x + 3.6,
        mid_y,
        1.4,
        3.6,
        0.7,
        color,
        0.0,
        Color::TRANSPARENT,
    );
    cx.triangle(mid_x - 5.4, mid_y + 0.6, 3.2, 4.6, Direction::Left, color);
}

fn paint_export_icon(cx: &mut PaintCx, bounds: Rect, color: Color) {
    let mid_x = bounds.x + bounds.w * 0.5;
    let mid_y = bounds.y + bounds.h * 0.5;
    // Upward arrow stem + head.
    cx.rounded_rect(
        mid_x - 0.7,
        mid_y - 2.5,
        1.4,
        4.8,
        0.5,
        color,
        0.0,
        Color::TRANSPARENT,
    );
    cx.triangle(mid_x - 3.0, mid_y - 5.2, 6.0, 3.4, Direction::Up, color);
    // Open tray along the bottom.
    cx.rounded_rect(
        mid_x - 4.8,
        mid_y + 3.4,
        9.6,
        1.4,
        0.7,
        color,
        0.0,
        Color::TRANSPARENT,
    );
    cx.rounded_rect(
        mid_x - 4.8,
        mid_y + 1.4,
        1.4,
        3.4,
        0.5,
        color,
        0.0,
        Color::TRANSPARENT,
    );
    cx.rounded_rect(
        mid_x + 3.4,
        mid_y + 1.4,
        1.4,
        3.4,
        0.5,
        color,
        0.0,
        Color::TRANSPARENT,
    );
}

/// Top 3-zone transport bar doubling as the unified macOS title bar.
pub fn build_transport_bar<'a>(app: &'a AppState) -> Div<'a, AppState> {
    let bar_bg = Theme::raised();
    let well_bg = Theme::well();
    let well_border = Theme::line();
    let btn_idle = Theme::control();
    let btn_hover = Theme::control_hover();
    let btn_active = Theme::raised();
    let accent = Theme::accent();
    let accent_hover = accent.mix_oklab(Color::WHITE, 0.14);
    let accent_ink = Theme::accent_ink();

    let playing = app.is_playing();
    let project = app.project();
    let looping = project.loop_region.enabled;
    let playhead = app.playhead();
    let (bar, beat, sixteenth) = playhead.bar_beat_sixteenth();
    let pos_label = format!("{bar}.{beat}.{sixteenth}");
    let elapsed_secs = playhead.to_beats() * (60.0 / project.tempo.bpm.max(1.0));
    let time_label = format_elapsed_time(elapsed_secs);
    let bpm_num = format!("{:.2}", project.tempo.bpm);
    let master_meter = app.master_meter();
    let clipped = app.master_clipped();

    let status_text = match app.bounce_status() {
        BounceStatus::Running => "Exporting",
        BounceStatus::Finished { .. } => "Exported",
        BounceStatus::Failed { .. } => "Export failed",
        BounceStatus::Idle if playing => "Playing",
        BounceStatus::Idle => "Ready",
    };

    let (export_label, export_bg, export_hover, export_fg) = match app.bounce_status() {
        BounceStatus::Idle => ("Export", btn_idle, btn_hover, Theme::text_secondary()),
        BounceStatus::Running => (
            "Exporting",
            Theme::hot(),
            Theme::hot().mix_oklab(Color::WHITE, 0.14),
            Theme::solo_ink(),
        ),
        BounceStatus::Finished { .. } => ("Saved", accent, accent_hover, accent_ink),
        BounceStatus::Failed { .. } => (
            "Error",
            Theme::rec(),
            Theme::rec().mix_oklab(Color::WHITE, 0.14),
            Color::WHITE,
        ),
    };

    let mut left_zone = div()
        .row()
        .grow()
        .fill_h()
        .align_items(Align::Center)
        .gap(10.0);
    if TRAFFIC_LIGHT_SPACER > 0.0 {
        left_zone = left_zone.child(div().w(TRAFFIC_LIGHT_SPACER));
    }
    left_zone = left_zone
        .child(text("Tempo").size(12.5).medium().color(Theme::text_primary()))
        .child(text(status_text).size(11.5).color(Theme::text_tertiary()));

    let mut play_btn = div()
        .row()
        .size(26.0, 24.0)
        .center()
        .rounded(5.0)
        .hover_bg(if playing { accent_hover } else { btn_idle })
        .active_bg(btn_active)
        .id("transport_play")
        .on_click(|app: &mut AppState| {
            app.toggle_playback();
        })
        .child(div().size(14.0, 14.0).child(canvas(
            |_bounds, _cx| {},
            move |bounds, cx| {
                let hovered = cx.is_hovered(ElementId::new("transport_play"));
                let col = if playing {
                    accent_ink
                } else if hovered {
                    Theme::text_primary()
                } else {
                    Theme::text_secondary()
                };
                if playing {
                    paint_stop_icon(cx, bounds, col);
                } else {
                    paint_play_icon(cx, bounds, col);
                }
            },
        )));
    if playing {
        play_btn = play_btn.bg(accent);
    }

    let mut loop_btn = div()
        .row()
        .size(26.0, 24.0)
        .center()
        .rounded(5.0)
        .hover_bg(if looping { accent_hover } else { btn_idle })
        .active_bg(btn_active)
        .id("transport_loop")
        .on_click(|app: &mut AppState| {
            app.toggle_loop();
        })
        .child(div().size(14.0, 14.0).child(canvas(
            |_bounds, _cx| {},
            move |bounds, cx| {
                let hovered = cx.is_hovered(ElementId::new("transport_loop"));
                let col = if looping {
                    accent_ink
                } else if hovered {
                    Theme::text_primary()
                } else {
                    Theme::text_secondary()
                };
                paint_loop_icon(cx, bounds, col);
            },
        )));
    if looping {
        loop_btn = loop_btn.bg(accent);
    }

    let lcd = div()
        .row()
        .h(30.0)
        .p_xy(12.0, 0.0)
        .align_items(Align::Center)
        .gap(10.0)
        .rounded(7.0)
        .bg(well_bg)
        .border(1.0, well_border)
        .child(
            div().row().w(56.0).align_items(Align::Center).child(
                text(pos_label)
                    .size(14.5)
                    .mono_medium()
                    .color(Theme::text_primary()),
            ),
        )
        .child(
            div().row().w(58.0).align_items(Align::Center).child(
                text(time_label)
                    .size(11.0)
                    .mono()
                    .color(Theme::text_tertiary()),
            ),
        )
        .child(div().size(1.0, 14.0).bg(Theme::line2()))
        .child(div().size(74.0, 22.0).child(canvas(
            move |bounds, cx| {
                let id = bpm_control_id();
                cx.insert_hitbox(id, bounds);
                cx.set_cursor(id, CursorHint::NsResize);
                cx.on_mouse_down(id, |_ev, app: &mut AppState| {
                    app.begin_undo_gesture();
                });
                cx.on_drag(id, move |ev, app: &mut AppState| {
                    let step = if ev.modifiers.shift { 0.05 } else { 0.25 };
                    let next = (app.project().tempo.bpm - ev.dy as f64 * step).clamp(20.0, 400.0);
                    app.apply(Command::SetTempo(next));
                });
                cx.on_scroll(id, move |ev, app: &mut AppState| {
                    let step = if ev.shift { 0.1 } else { 1.0 };
                    let dir = if ev.dy > 0.0 {
                        1.0
                    } else if ev.dy < 0.0 {
                        -1.0
                    } else {
                        0.0
                    };
                    if dir != 0.0 {
                        let next = (app.project().tempo.bpm + dir * step).clamp(20.0, 400.0);
                        app.apply(Command::SetTempo(next));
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
        )))
        .child(div().size(1.0, 14.0).bg(Theme::line2()))
        .child(text("4/4").size(12.0).mono().color(Theme::text_primary()));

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
                .child(
                    div()
                        .row()
                        .size(26.0, 24.0)
                        .center()
                        .rounded(5.0)
                        .hover_bg(btn_idle)
                        .active_bg(btn_active)
                        .id("transport_rtz")
                        .on_click(|app: &mut AppState| {
                            app.return_to_zero();
                        })
                        .child(div().size(14.0, 14.0).child(canvas(
                            |_bounds, _cx| {},
                            move |bounds, cx| {
                                let hovered = cx.is_hovered(ElementId::new("transport_rtz"));
                                let col = if hovered {
                                    Theme::text_primary()
                                } else {
                                    Theme::text_secondary()
                                };
                                paint_home_icon(cx, bounds, col);
                            },
                        ))),
                )
                .child(play_btn),
        )
        .child(lcd)
        .child(div().row().align_items(Align::Center).gap(2.0).child(loop_btn));

    let right_zone = div()
        .row()
        .grow()
        .fill_h()
        .align_items(Align::Center)
        .gap(12.0)
        .child(div().grow())
        // Slim monochrome stereo master meter (top 2% red clip latch; click to clear).
        .child(
            div()
                .row()
                .size(92.0, 18.0)
                .center()
                .id("transport_master_meter")
                .on_click(|app: &mut AppState| {
                    app.clear_master_clip();
                })
                .child(div().size(92.0, 14.0).child(canvas(
                    |_bounds, _cx| {},
                    move |bounds, cx| {
                        paint_stereo_meter_horizontal(cx, bounds, master_meter, clipped);
                    },
                ))),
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
                .active_bg(btn_active)
                .id("transport_export")
                .on_click(|app: &mut AppState| {
                    app.start_bounce();
                })
                .child(div().size(13.0, 13.0).child(canvas(
                    |_bounds, _cx| {},
                    move |bounds, cx| {
                        paint_export_icon(cx, bounds, export_fg);
                    },
                )))
                .child(text(export_label).size(11.5).medium().color(export_fg)),
        );

    div()
        .row()
        .h(TRANSPORT_BAR_HEIGHT)
        .fill_w()
        .p_xy(12.0, 0.0)
        .align_items(Align::Center)
        .gap(12.0)
        .bg(bar_bg)
        .child(left_zone)
        .child(center_zone)
        .child(right_zone)
}

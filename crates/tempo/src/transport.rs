use tempo_engine::MeterReading;
use tempo_model::Command;

use crate::app::{AppState, BounceStatus};
use crate::quad::Color;
use crate::ui::{Align, CursorHint, Div, ElementId, PaintCx, Rect, canvas, div, text};

pub const TRANSPORT_BAR_HEIGHT: f32 = 40.0;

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
        Color::srgb(242, 82, 82, alpha)
    } else if norm >= 0.84 {
        Color::srgb(240, 184, 64, alpha)
    } else {
        Color::srgb(68, 204, 138, alpha)
    }
}

/// Paint a compact vertical stereo meter (used inside track headers).
pub fn paint_stereo_meter_vertical(cx: &mut PaintCx, bounds: Rect, meter: MeterBallistics) {
    let bg = Color::srgb(18, 20, 26, 1.0);
    cx.rounded_rect(
        bounds.x,
        bounds.y,
        bounds.w,
        bounds.h,
        3.0,
        bg,
        0.0,
        Color::TRANSPARENT,
    );

    let pad = 2.0;
    let gap = 1.5;
    let inner_h = (bounds.h - pad * 2.0).max(1.0);
    let bar_w = ((bounds.w - pad * 2.0 - gap) * 0.5).max(1.5);
    let bottom = bounds.y + pad + inner_h;

    let channels = [
        (bounds.x + pad, meter.peak_l, meter.rms_l, meter.hold_l),
        (
            bounds.x + pad + bar_w + gap,
            meter.peak_r,
            meter.rms_r,
            meter.hold_r,
        ),
    ];

    for (x, peak, rms, hold) in channels {
        let peak_n = linear_to_meter_norm(peak);
        let rms_n = linear_to_meter_norm(rms);
        let hold_n = linear_to_meter_norm(hold);

        if peak_n > 0.0 {
            let h = inner_h * peak_n;
            cx.rect(x, bottom - h, bar_w, h, meter_zone_color(peak_n, 0.55));
        }
        if rms_n > 0.0 {
            let h = inner_h * rms_n;
            cx.rect(x, bottom - h, bar_w, h, meter_zone_color(rms_n, 0.95));
        }
        if hold_n > 0.01 {
            let y = (bottom - inner_h * hold_n).clamp(bounds.y + pad, bottom - 1.5);
            cx.rect(x, y, bar_w, 1.5, meter_zone_color(hold_n, 1.0));
        }
    }
}

/// Paint a horizontal stereo meter (used for the master output in the transport bar).
pub fn paint_stereo_meter_horizontal(cx: &mut PaintCx, bounds: Rect, meter: MeterBallistics) {
    let bg = Color::srgb(15, 17, 22, 1.0);
    let border = Color::srgb(42, 47, 58, 1.0);
    cx.rounded_rect(bounds.x, bounds.y, bounds.w, bounds.h, 4.0, bg, 1.0, border);

    let pad = 3.0;
    let gap = 2.0;
    let inner_w = (bounds.w - pad * 2.0).max(1.0);
    let bar_h = ((bounds.h - pad * 2.0 - gap) * 0.5).max(2.0);
    let x0 = bounds.x + pad;

    let channels = [
        (bounds.y + pad, meter.peak_l, meter.rms_l, meter.hold_l),
        (
            bounds.y + pad + bar_h + gap,
            meter.peak_r,
            meter.rms_r,
            meter.hold_r,
        ),
    ];

    for (y, peak, rms, hold) in channels {
        let peak_n = linear_to_meter_norm(peak);
        let rms_n = linear_to_meter_norm(rms);
        let hold_n = linear_to_meter_norm(hold);

        if peak_n > 0.0 {
            cx.rect(x0, y, inner_w * peak_n, bar_h, meter_zone_color(peak_n, 0.50));
        }
        if rms_n > 0.0 {
            cx.rect(x0, y, inner_w * rms_n, bar_h, meter_zone_color(rms_n, 0.95));
        }
        if hold_n > 0.01 {
            let hx = (x0 + inner_w * hold_n - 1.5).clamp(x0, x0 + inner_w - 1.5);
            cx.rect(hx, y, 1.5, bar_h, meter_zone_color(hold_n, 1.0));
        }
    }
}

fn bpm_control_id() -> ElementId {
    ElementId::new("transport_bpm")
}

/// Top transport bar with playback controls, live Bar.Beat.16th readout, draggable BPM, and master meter.
pub fn build_transport_bar<'a>(app: &'a AppState) -> Div<'a, AppState> {
    let bar_bg = Color::srgb(24, 27, 34, 1.0);
    let slot_bg = Color::srgb(15, 17, 22, 1.0);
    let slot_border = Color::srgb(44, 49, 60, 1.0);
    let btn_idle = Color::srgb(42, 47, 58, 1.0);
    let btn_hover = Color::srgb(58, 65, 80, 1.0);
    let btn_active = Color::srgb(74, 82, 100, 1.0);

    let playing = app.is_playing();
    let project = app.project();
    let looping = project.loop_region.enabled;
    let (bar, beat, sixteenth) = app.playhead().bar_beat_sixteenth();
    let pos_label = format!("{bar}.{beat}.{sixteenth}");
    let bpm_label = format!("{:.1} BPM", project.tempo.bpm);
    let master_meter = app.master_meter();
    let clipped = app.master_clipped();
    let (export_label, export_bg, export_hover, export_fg) = match app.bounce_status() {
        BounceStatus::Idle => (
            "EXPORT",
            btn_idle,
            btn_hover,
            Color::srgb(196, 204, 220, 1.0),
        ),
        BounceStatus::Running => (
            "BOUNCING",
            Color::srgb(238, 176, 62, 0.92),
            Color::srgb(248, 192, 82, 1.0),
            Color::srgb(16, 20, 24, 1.0),
        ),
        BounceStatus::Finished { .. } => (
            "SAVED",
            Color::srgb(74, 204, 148, 0.94),
            Color::srgb(96, 220, 166, 1.0),
            Color::srgb(16, 20, 24, 1.0),
        ),
        BounceStatus::Failed { .. } => (
            "ERR",
            Color::srgb(235, 68, 68, 0.92),
            Color::srgb(248, 88, 88, 1.0),
            Color::srgb(16, 20, 24, 1.0),
        ),
    };

    div()
        .row()
        .h(TRANSPORT_BAR_HEIGHT)
        .fill_w()
        .p_xy(12.0, 0.0)
        .align_items(Align::Center)
        .gap(10.0)
        .bg(bar_bg)
        // Brand label.
        .child(
            text("TEMPO")
                .size(12.0)
                .color(Color::srgb(206, 214, 228, 1.0)),
        )
        // Return-to-zero button.
        .child(
            div()
                .row()
                .size(28.0, 24.0)
                .center()
                .rounded(5.0)
                .bg(btn_idle)
                .hover_bg(btn_hover)
                .active_bg(btn_active)
                .id("transport_rtz")
                .on_click(|app: &mut AppState| {
                    app.return_to_zero();
                })
                .child(
                    text("|<")
                        .size(10.5)
                        .color(Color::srgb(196, 204, 220, 1.0)),
                ),
        )
        // Play / Stop toggle button.
        .child(
            div()
                .row()
                .size(54.0, 24.0)
                .center()
                .rounded(5.0)
                .bg(if playing {
                    Color::srgb(74, 204, 148, 0.94)
                } else {
                    btn_idle
                })
                .hover_bg(if playing {
                    Color::srgb(96, 220, 166, 1.0)
                } else {
                    btn_hover
                })
                .active_bg(btn_active)
                .id("transport_play")
                .on_click(|app: &mut AppState| {
                    app.toggle_playback();
                })
                .child(
                    text(if playing { "STOP" } else { "PLAY" })
                        .size(10.5)
                        .color(if playing {
                            Color::srgb(16, 20, 24, 1.0)
                        } else {
                            Color::srgb(208, 216, 230, 1.0)
                        }),
                ),
        )
        // Loop toggle button (Cmd+L).
        .child(
            div()
                .row()
                .size(48.0, 24.0)
                .center()
                .rounded(5.0)
                .bg(if looping {
                    Color::srgb(238, 176, 62, 0.92)
                } else {
                    btn_idle
                })
                .hover_bg(if looping {
                    Color::srgb(248, 192, 82, 1.0)
                } else {
                    btn_hover
                })
                .active_bg(btn_active)
                .id("transport_loop")
                .on_click(|app: &mut AppState| {
                    app.toggle_loop();
                })
                .child(
                    text("LOOP")
                        .size(10.0)
                        .color(if looping {
                            Color::srgb(16, 20, 24, 1.0)
                        } else {
                            Color::srgb(196, 204, 220, 1.0)
                        }),
                ),
        )
        // Live Bar.Beat.16th clock readout.
        .child(
            div()
                .row()
                .size(72.0, 24.0)
                .center()
                .rounded(5.0)
                .bg(slot_bg)
                .border(1.0, slot_border)
                .child(
                    text(pos_label)
                        .size(11.5)
                        .color(Color::srgb(228, 234, 244, 1.0)),
                ),
        )
        // Draggable / scrollable BPM readout.
        .child(
            div()
                .row()
                .size(86.0, 24.0)
                .center()
                .rounded(5.0)
                .bg(slot_bg)
                .border(1.0, slot_border)
                .child(canvas(
                    move |bounds, cx| {
                        let id = bpm_control_id();
                        cx.insert_hitbox(id, bounds);
                        cx.set_cursor(id, CursorHint::NsResize);
                        cx.on_mouse_down(id, |_ev, app: &mut AppState| {
                            app.begin_undo_gesture();
                        });
                        cx.on_drag(id, move |ev, app: &mut AppState| {
                            let step = if ev.modifiers.shift { 0.05 } else { 0.25 };
                            let next =
                                (app.project().tempo.bpm - ev.dy as f64 * step).clamp(20.0, 400.0);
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
                                let next =
                                    (app.project().tempo.bpm + dir * step).clamp(20.0, 400.0);
                                app.apply(Command::SetTempo(next));
                            }
                        });
                    },
                    move |bounds, cx| {
                        let id = bpm_control_id();
                        if cx.is_active(id) || cx.is_hovered(id) {
                            cx.rounded_rect(
                                bounds.x,
                                bounds.y,
                                bounds.w,
                                bounds.h,
                                4.0,
                                Color::srgb(255, 255, 255, 0.05),
                                1.0,
                                Color::srgb(96, 112, 144, 0.7),
                            );
                        }
                        let color = if cx.is_active(id) {
                            Color::srgb(122, 206, 255, 1.0)
                        } else {
                            Color::srgb(212, 220, 234, 1.0)
                        };
                        let (tw, th) = cx.fonts.measure_text(&bpm_label, 11.5, cx.scale_factor);
                        let tx = bounds.x + (bounds.w - tw) * 0.5;
                        let ty = bounds.y + (bounds.h - th) * 0.5;
                        cx.draw_text(tx, ty, &bpm_label, 11.5, color);
                    },
                )),
        )
        .child(div().grow())
        // Offline WAV bounce button (Cmd+Shift+R).
        .child(
            div()
                .row()
                .size(66.0, 24.0)
                .center()
                .rounded(5.0)
                .bg(export_bg)
                .hover_bg(export_hover)
                .active_bg(btn_active)
                .id("transport_export")
                .on_click(|app: &mut AppState| {
                    app.start_bounce();
                })
                .child(text(export_label).size(9.5).color(export_fg)),
        )
        // Master stereo meter + clip indicator.
        .child(
            div()
                .row()
                .align_items(Align::Center)
                .gap(6.0)
                .child(
                    text("OUT")
                        .size(10.0)
                        .color(Color::srgb(126, 136, 156, 1.0)),
                )
                .child(
                    div().size(124.0, 16.0).child(canvas(
                        |_bounds, _cx| {},
                        move |bounds, cx| {
                            paint_stereo_meter_horizontal(cx, bounds, master_meter);
                        },
                    )),
                )
                .child(
                    div()
                        .row()
                        .size(34.0, 16.0)
                        .center()
                        .rounded(3.0)
                        .bg(if clipped {
                            Color::srgb(235, 68, 68, 0.95)
                        } else {
                            Color::srgb(30, 34, 42, 1.0)
                        })
                        .hover_bg(if clipped {
                            Color::srgb(248, 88, 88, 1.0)
                        } else {
                            Color::srgb(42, 47, 58, 1.0)
                        })
                        .id("transport_clip_led")
                        .on_click(|app: &mut AppState| {
                            app.clear_master_clip();
                        })
                        .child(
                            text("CLIP")
                                .size(8.5)
                                .color(if clipped {
                                    Color::srgb(18, 18, 22, 1.0)
                                } else {
                                    Color::srgb(96, 104, 120, 1.0)
                                }),
                        ),
                ),
        )
}

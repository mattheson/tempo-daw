use tempo_engine::MeterReading;
use tempo_model::Command;

use crate::app::{AppState, BounceStatus};
use crate::arrangement::Theme;
use crate::quad::Color;
use crate::ui::{Align, CursorHint, Div, ElementId, FontFace, PaintCx, Rect, canvas, div, text};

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
    let bar_bg = Theme::raised();
    let slot_bg = Theme::well();
    let slot_border = Theme::line();
    let btn_idle = Theme::control();
    let btn_hover = Theme::control_hover();
    let btn_active = Theme::raised();
    let accent = Theme::accent();
    let accent_hover = accent.mix_oklab(Color::WHITE, 0.14);
    let accent_ink = Theme::accent_ink();

    let playing = app.is_playing();
    let project = app.project();
    let looping = project.loop_region.enabled;
    let (bar, beat, sixteenth) = app.playhead().bar_beat_sixteenth();
    let pos_label = format!("{bar}.{beat}.{sixteenth}");
    let bpm_label = format!("{:.1} bpm", project.tempo.bpm);
    let master_meter = app.master_meter();
    let clipped = app.master_clipped();
    let (export_label, export_bg, export_hover, export_fg) = match app.bounce_status() {
        BounceStatus::Idle => ("Export", btn_idle, btn_hover, Theme::text_secondary()),
        BounceStatus::Running => (
            "Bouncing",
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

    div()
        .row()
        .h(TRANSPORT_BAR_HEIGHT)
        .fill_w()
        .p_xy(12.0, 0.0)
        .align_items(Align::Center)
        .gap(10.0)
        .bg(bar_bg)
        // Brand label.
        .child(text("Tempo").size(12.5).medium().color(Theme::text_primary()))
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
                .child(text("|<").size(10.5).mono().color(Theme::text_secondary())),
        )
        // Play / Stop toggle button.
        .child(
            div()
                .row()
                .size(54.0, 24.0)
                .center()
                .rounded(5.0)
                .bg(if playing { accent } else { btn_idle })
                .hover_bg(if playing { accent_hover } else { btn_hover })
                .active_bg(btn_active)
                .id("transport_play")
                .on_click(|app: &mut AppState| {
                    app.toggle_playback();
                })
                .child(
                    text(if playing { "Stop" } else { "Play" })
                        .size(11.5)
                        .medium()
                        .color(if playing {
                            accent_ink
                        } else {
                            Theme::text_primary()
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
                .bg(if looping { accent } else { btn_idle })
                .hover_bg(if looping { accent_hover } else { btn_hover })
                .active_bg(btn_active)
                .id("transport_loop")
                .on_click(|app: &mut AppState| {
                    app.toggle_loop();
                })
                .child(
                    text("Loop")
                        .size(11.5)
                        .medium()
                        .color(if looping {
                            accent_ink
                        } else {
                            Theme::text_secondary()
                        }),
                ),
        )
        // Live Bar.Beat.16th clock readout.
        .child(
            div()
                .row()
                .size(76.0, 24.0)
                .center()
                .rounded(5.0)
                .bg(slot_bg)
                .border(1.0, slot_border)
                .child(
                    text(pos_label)
                        .size(13.5)
                        .mono_medium()
                        .color(Theme::text_primary()),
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
                                Color::srgb(255, 255, 255, 0.04),
                                1.0,
                                if cx.is_active(id) {
                                    Theme::accent()
                                } else {
                                    Theme::line2()
                                },
                            );
                        }
                        let color = if cx.is_active(id) {
                            Theme::accent()
                        } else {
                            Theme::text_primary()
                        };
                        let (tw, th) = cx.fonts.measure_text(
                            &bpm_label,
                            11.5,
                            FontFace::MonoRegular,
                            cx.scale_factor,
                        );
                        let tx = bounds.x + (bounds.w - tw) * 0.5;
                        let ty = bounds.y + (bounds.h - th) * 0.5;
                        cx.draw_text(tx, ty, &bpm_label, 11.5, FontFace::MonoRegular, color);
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
                .child(text(export_label).size(11.5).medium().color(export_fg)),
        )
        // Master stereo meter + clip indicator.
        .child(
            div()
                .row()
                .align_items(Align::Center)
                .gap(6.0)
                .child(text("Out").size(10.5).color(Theme::text_tertiary()))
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
                            Theme::rec()
                        } else {
                            Theme::panel()
                        })
                        .hover_bg(if clipped {
                            Theme::rec().mix_oklab(Color::WHITE, 0.14)
                        } else {
                            Theme::control()
                        })
                        .id("transport_clip_led")
                        .on_click(|app: &mut AppState| {
                            app.clear_master_clip();
                        })
                        .child(
                            text("Clip")
                                .size(9.5)
                                .medium()
                                .color(if clipped {
                                    Color::WHITE
                                } else {
                                    Theme::text_disabled()
                                }),
                        ),
                ),
        )
}

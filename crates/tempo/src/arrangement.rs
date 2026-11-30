use crate::quad::{ClipRect, Color};
use crate::ui::{Align, Div, Edges, Element, ElementId, Rect, canvas, div, text};
use crate::viewport::{GridLevels, Viewport};

pub struct DemoTrack {
    pub name: &'static str,
    pub color: Color,
    pub muted: bool,
    pub soloed: bool,
    pub gain: f32,
}

pub struct DemoClip {
    pub name: &'static str,
    pub track_idx: usize,
    pub start_beat: f64,
    pub length_beats: f64,
}

pub struct ArrangementState {
    pub tracks: Vec<DemoTrack>,
    pub clips: Vec<DemoClip>,
    pub playhead_beat: f64,
    pub bpm: f32,
}

impl ArrangementState {
    pub fn demo() -> Self {
        let tracks = vec![
            DemoTrack { name: "Kick",       color: Color::srgb(235, 97, 82, 1.0),  muted: false, soloed: false, gain: 0.78 },
            DemoTrack { name: "Snare",      color: Color::srgb(242, 158, 68, 1.0), muted: false, soloed: false, gain: 0.70 },
            DemoTrack { name: "Hi-Hats",    color: Color::srgb(236, 204, 78, 1.0), muted: false, soloed: false, gain: 0.56 },
            DemoTrack { name: "808 Bass",   color: Color::srgb(198, 92, 232, 1.0), muted: false, soloed: false, gain: 0.84 },
            DemoTrack { name: "Rhodes",     color: Color::srgb(74, 178, 238, 1.0), muted: false, soloed: false, gain: 0.64 },
            DemoTrack { name: "Lead",       color: Color::srgb(76, 206, 152, 1.0), muted: false, soloed: false, gain: 0.62 },
            DemoTrack { name: "Vocal Chop", color: Color::srgb(232, 114, 168, 1.0), muted: false, soloed: false, gain: 0.58 },
            DemoTrack { name: "Texture",    color: Color::srgb(138, 152, 174, 1.0), muted: true,  soloed: false, gain: 0.45 },
            DemoTrack { name: "Pad",        color: Color::srgb(108, 140, 235, 1.0), muted: false, soloed: false, gain: 0.60 },
            DemoTrack { name: "Perc",       color: Color::srgb(164, 204, 88, 1.0),  muted: false, soloed: false, gain: 0.66 },
        ];

        let clips = vec![
            DemoClip { name: "kick_a.wav",      track_idx: 0, start_beat: 0.0,  length_beats: 8.0 },
            DemoClip { name: "kick_b.wav",      track_idx: 0, start_beat: 8.0,  length_beats: 8.0 },
            DemoClip { name: "kick_drop.wav",   track_idx: 0, start_beat: 16.0, length_beats: 8.0 },
            DemoClip { name: "snare_loop.wav",  track_idx: 1, start_beat: 0.0,  length_beats: 16.0 },
            DemoClip { name: "snare_fill.wav",  track_idx: 1, start_beat: 16.0, length_beats: 8.0 },
            DemoClip { name: "hat_16th.wav",    track_idx: 2, start_beat: 4.0,  length_beats: 12.0 },
            DemoClip { name: "hat_open.wav",    track_idx: 2, start_beat: 18.0, length_beats: 6.0 },
            DemoClip { name: "808.wav",         track_idx: 3, start_beat: 0.0,  length_beats: 4.0 },
            DemoClip { name: "808.wav",         track_idx: 3, start_beat: 4.0,  length_beats: 4.0 },
            DemoClip { name: "808_slide.wav",   track_idx: 3, start_beat: 8.0,  length_beats: 8.0 },
            DemoClip { name: "808_drop.wav",    track_idx: 3, start_beat: 16.0, length_beats: 8.0 },
            DemoClip { name: "rhodes_A.wav",    track_idx: 4, start_beat: 0.0,  length_beats: 16.0 },
            DemoClip { name: "rhodes_B.wav",    track_idx: 4, start_beat: 16.0, length_beats: 16.0 },
            DemoClip { name: "lead_hook.wav",   track_idx: 5, start_beat: 8.0,  length_beats: 8.0 },
            DemoClip { name: "lead_var.wav",    track_idx: 5, start_beat: 20.0, length_beats: 8.0 },
            DemoClip { name: "vox_01.wav",      track_idx: 6, start_beat: 6.0,  length_beats: 2.0 },
            DemoClip { name: "vox_02.wav",      track_idx: 6, start_beat: 14.0, length_beats: 2.0 },
            DemoClip { name: "vox_tail.wav",    track_idx: 6, start_beat: 22.0, length_beats: 4.0 },
            DemoClip { name: "vinyl_noise.wav", track_idx: 7, start_beat: 0.0,  length_beats: 24.0 },
            DemoClip { name: "pad_swell.wav",   track_idx: 8, start_beat: 16.0, length_beats: 16.0 },
            DemoClip { name: "shaker.wav",      track_idx: 9, start_beat: 4.0,  length_beats: 8.0 },
            DemoClip { name: "rim_loop.wav",    track_idx: 9, start_beat: 16.0, length_beats: 12.0 },
        ];

        Self {
            tracks,
            clips,
            playhead_beat: 4.0,
            bpm: 120.0,
        }
    }

    pub fn is_track_audible(&self, idx: usize) -> bool {
        let any_solo = self.tracks.iter().any(|t| t.soloed);
        let Some(track) = self.tracks.get(idx) else {
            return false;
        };
        if any_solo {
            track.soloed
        } else {
            !track.muted
        }
    }
}

/// Application state passed mutably into element event handlers.
pub struct AppState {
    pub arrangement: ArrangementState,
    pub viewport: Viewport,
}

impl AppState {
    pub fn demo() -> Self {
        Self {
            arrangement: ArrangementState::demo(),
            viewport: Viewport::new(),
        }
    }

    pub fn on_resize(&mut self, logical_h: f32, scale: f32) {
        let timeline_h = (logical_h - self.viewport.ruler_height - 1.0 / scale).max(0.0);
        self.viewport
            .clamp_scroll(self.arrangement.tracks.len(), timeline_h);
    }

    pub fn handle_key(
        &mut self,
        key: &str,
        cursor: Option<(f32, f32)>,
        logical_w: f32,
        scale: f32,
    ) -> bool {
        let timeline_x = self.viewport.header_width + 1.0 / scale;
        let cursor_x = cursor
            .map(|(x, _)| x)
            .unwrap_or(timeline_x + (logical_w - timeline_x) * 0.5);

        match key {
            "=" | "+" => {
                self.viewport.zoom_at(cursor_x, timeline_x, 1.2);
                true
            }
            "-" => {
                self.viewport.zoom_at(cursor_x, timeline_x, 1.0 / 1.2);
                true
            }
            "0" => {
                self.viewport.reset();
                true
            }
            _ => false,
        }
    }
}

fn ruler_id() -> ElementId {
    ElementId::new("arrangement_ruler")
}

fn timeline_id() -> ElementId {
    ElementId::new("arrangement_timeline")
}

fn clip_id(clip_idx: usize) -> ElementId {
    ElementId::new(("arrangement_clip", clip_idx))
}

/// Snap a logical coordinate to the nearest physical pixel edge so 1px hairlines stay crisp.
fn snap_px(val_logical: f32, scale: f32) -> f32 {
    (val_logical * scale).floor() / scale
}

/// Declarative root view for the Arrangement window.
pub fn build_arrangement_ui<'a>(app: &'a AppState, scale: f32) -> Div<'a, AppState> {
    let px1 = 1.0 / scale;
    let header_bg = Color::srgb(26, 29, 36, 1.0);
    let panel_divider = Color::srgb(52, 58, 70, 1.0);
    let state = &app.arrangement;
    let vp = &app.viewport;

    div()
        .col()
        .fill()
        // Top row: corner panel + divider + interactive beat ruler.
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
                        .p_xy(12.0, 0.0)
                        .align_items(Align::Center)
                        .bg(header_bg)
                        .child(
                            text("TEMPO")
                                .size(11.0)
                                .color(Color::srgb(192, 200, 216, 1.0)),
                        )
                        .child(div().grow())
                        .child(
                            text(format!("{:.0} BPM", state.bpm))
                                .size(11.0)
                                .color(Color::srgb(132, 142, 162, 1.0)),
                        ),
                )
                .child(div().w(px1).fill_h().bg(panel_divider))
                .child(ruler_canvas(state, vp)),
        )
        // Horizontal separator below the ruler.
        .child(div().h(px1).fill_w().bg(panel_divider))
        // Main body: scrollable track header column + divider + timeline canvas.
        .child(
            div()
                .row()
                .grow()
                .child(track_header_column(state, vp))
                .child(div().w(px1).fill_h().bg(panel_divider))
                .child(timeline_canvas(state, vp)),
        )
}

/// Scrollable, clipped column of track header cards.
fn track_header_column<'a>(state: &'a ArrangementState, vp: &'a Viewport) -> Div<'a, AppState> {
    let header_bg = Color::srgb(26, 29, 36, 1.0);

    div()
        .col()
        .w(vp.header_width)
        .fill_h()
        .clip()
        .scroll_y(vp.scroll_y_px)
        .bg(header_bg)
        .id("track_header_column")
        .on_scroll(|ev, app: &mut AppState| {
            app.viewport
                .pan(0.0, ev.dy, app.arrangement.tracks.len(), ev.bounds.h);
        })
        .on_middle_drag(|ev, app: &mut AppState| {
            app.viewport
                .pan(0.0, ev.dy, app.arrangement.tracks.len(), ev.bounds.h);
        })
        .children(
            state.tracks.iter().enumerate().map(|(idx, track)| {
                track_header_card(idx, track, state.is_track_audible(idx), vp.track_height)
            }),
        )
}

/// Single track header row with color accent bar, track name, mute/solo buttons, and gain indicator.
fn track_header_card<'a>(
    idx: usize,
    track: &'a DemoTrack,
    audible: bool,
    height: f32,
) -> Div<'a, AppState> {
    let card_bg = Color::srgb(32, 36, 44, 1.0);
    let card_border = Color::srgb(44, 49, 60, 1.0);
    let pill_idle = Color::srgb(44, 49, 60, 1.0);
    let pill_hover = Color::srgb(60, 67, 82, 1.0);
    let pill_active = Color::srgb(76, 84, 102, 1.0);

    let mute_bg = if track.muted {
        Color::srgb(225, 165, 58, 0.92)
    } else {
        pill_idle
    };
    let mute_hover = if track.muted {
        Color::srgb(240, 182, 74, 1.0)
    } else {
        pill_hover
    };
    let mute_fg = if track.muted {
        Color::srgb(20, 22, 27, 1.0)
    } else {
        Color::srgb(172, 180, 196, 1.0)
    };

    let solo_bg = if track.soloed {
        Color::srgb(74, 178, 238, 0.92)
    } else {
        pill_idle
    };
    let solo_hover = if track.soloed {
        Color::srgb(96, 194, 248, 1.0)
    } else {
        pill_hover
    };
    let solo_fg = if track.soloed {
        Color::srgb(20, 22, 27, 1.0)
    } else {
        Color::srgb(172, 180, 196, 1.0)
    };

    let name_color = if audible {
        Color::srgb(224, 230, 240, 1.0)
    } else {
        Color::srgb(112, 120, 136, 1.0)
    };
    let accent_alpha = if audible { 0.95 } else { 0.30 };
    let meter_alpha = if audible { 0.68 } else { 0.22 };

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
                .bg(card_bg)
                .border(1.0, card_border)
                .child(
                    div()
                        .w(5.0)
                        .fill_h()
                        .rounded(3.0)
                        .bg(track.color.with_alpha(accent_alpha)),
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
                                        .child(text(track.name).size(12.0).color(name_color)),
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
                                        .id(("track_mute", idx))
                                        .on_click(move |app: &mut AppState| {
                                            app.arrangement.tracks[idx].muted ^= true;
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
                                        .id(("track_solo", idx))
                                        .on_click(move |app: &mut AppState| {
                                            app.arrangement.tracks[idx].soloed ^= true;
                                        })
                                        .child(text("S").size(10.0).color(solo_fg)),
                                ),
                        )
                        .child(div().grow())
                        .child(
                            div()
                                .row()
                                .h(6.0)
                                .fill_w()
                                .rounded(3.0)
                                .bg(Color::srgb(20, 22, 27, 1.0))
                                .child(canvas(
                                    |_bounds, _cx| {},
                                    move |bounds, cx| {
                                        let fill_w = bounds.w * track.gain;
                                        cx.quads.rounded_rect(
                                            bounds.x,
                                            bounds.y,
                                            fill_w,
                                            bounds.h,
                                            3.0,
                                            track.color.with_alpha(meter_alpha),
                                            0.0,
                                            Color::TRANSPARENT,
                                            cx.current_clip(),
                                        );
                                    },
                                )),
                        ),
                ),
        )
}

/// Top beat/bar ruler with local playhead press and drag scrubbing.
fn ruler_canvas<'a>(state: &'a ArrangementState, vp: &'a Viewport) -> impl Element<AppState> + 'a {
    canvas(
        move |bounds, cx| {
            let id = ruler_id();
            cx.insert_hitbox(id, bounds);
            cx.on_mouse_down(id, |ev, app: &mut AppState| {
                app.arrangement.playhead_beat =
                    app.viewport.x_to_beat(ev.x, ev.bounds.x).max(0.0);
            });
            cx.on_drag(id, |ev, app: &mut AppState| {
                app.arrangement.playhead_beat =
                    app.viewport.x_to_beat(ev.x, ev.bounds.x).max(0.0);
            });
            cx.on_scroll(id, |ev, app: &mut AppState| {
                if ev.zoom_mod {
                    let factor = (1.0 + ev.dy * 0.004).clamp(0.75, 1.35);
                    app.viewport.zoom_at(ev.x, ev.bounds.x, factor);
                } else {
                    let dx = if ev.shift && ev.dx.abs() < 0.01 {
                        ev.dy
                    } else {
                        ev.dx
                    };
                    app.viewport
                        .pan(dx, 0.0, app.arrangement.tracks.len(), 0.0);
                }
            });
            cx.on_pinch(id, |ev, app: &mut AppState| {
                let factor = (1.0 + ev.delta * 1.4).clamp(0.7, 1.4);
                app.viewport.zoom_at(ev.x, ev.bounds.x, factor);
            });
        },
        move |bounds, cx| {
            let scale = cx.scale_factor;
            let px1 = 1.0 / scale;
            let clip = cx.current_clip();

            let ruler_bg = Color::srgb(28, 31, 38, 1.0);
            let playhead_color = Color::srgb(245, 118, 86, 1.0);
            let label_color = Color::srgb(156, 166, 186, 0.90);

            cx.quads
                .rect(bounds.x, bounds.y, bounds.w, bounds.h, ruler_bg, clip);

            let (vis_start, vis_end) = vp.visible_beats(bounds.w);
            let grid = GridLevels::for_zoom(vp.px_per_beat);

            // Beat ticks.
            if let Some((beat_step, alpha)) = grid.beat_step {
                let col = Color::srgb(110, 118, 136, 0.65 * alpha);
                let start_i = (vis_start / beat_step).floor() as i64;
                let end_i = (vis_end / beat_step).ceil() as i64;
                for i in start_i..=end_i {
                    let x = snap_px(bounds.x + vp.beat_to_local_x(i as f64 * beat_step), scale);
                    cx.quads.rect(x, bounds.bottom() - 7.0, px1, 7.0, col, clip);
                }
            }

            // Major bar ticks + bar numbers (1-indexed).
            let start_bar = (vis_start / grid.major_step).floor() as i64;
            let end_bar = (vis_end / grid.major_step).ceil() as i64;
            for i in start_bar..=end_bar {
                let beat = i as f64 * grid.major_step;
                let x = snap_px(bounds.x + vp.beat_to_local_x(beat), scale);
                cx.quads.rect(
                    x,
                    bounds.bottom() - 15.0,
                    px1,
                    15.0,
                    Color::srgb(156, 166, 186, 0.85),
                    clip,
                );

                let bar_number = (beat / Viewport::BEATS_PER_BAR).round() as i64 + 1;
                if bar_number >= 1 {
                    let label = bar_number.to_string();
                    cx.draw_text(x + 4.0, bounds.y + 4.0, &label, 10.5, label_color);
                }
            }

            // Playhead cap.
            let playhead_x = snap_px(bounds.x + vp.beat_to_local_x(state.playhead_beat), scale);
            let cap_color = if cx.is_active(ruler_id()) || cx.is_hovered(ruler_id()) {
                Color::srgb(255, 142, 108, 1.0)
            } else {
                playhead_color
            };
            cx.quads.rounded_rect(
                playhead_x - 5.5,
                bounds.bottom() - 12.0,
                12.0,
                12.0,
                3.0,
                cap_color,
                0.0,
                Color::TRANSPARENT,
                clip,
            );
        },
    )
}

/// Timeline canvas: track lanes, adaptive beat grid, interactive clips, playhead, and pan/zoom.
fn timeline_canvas<'a>(
    state: &'a ArrangementState,
    vp: &'a Viewport,
) -> impl Element<AppState> + 'a {
    let clip_pad_y = 4.0;

    canvas(
        move |bounds, cx| {
            // Register timeline background hitbox first so clip hitboxes sit on top for hover/click,
            // while scroll, pinch, and middle-drag bubble cleanly to the timeline.
            let bg_id = timeline_id();
            cx.insert_hitbox(bg_id, bounds);
            cx.on_scroll(bg_id, |ev, app: &mut AppState| {
                if ev.zoom_mod {
                    let factor = (1.0 + ev.dy * 0.004).clamp(0.75, 1.35);
                    app.viewport.zoom_at(ev.x, ev.bounds.x, factor);
                } else if ev.shift && ev.dx.abs() < 0.01 {
                    app.viewport
                        .pan(ev.dy, 0.0, app.arrangement.tracks.len(), ev.bounds.h);
                } else {
                    app.viewport
                        .pan(ev.dx, ev.dy, app.arrangement.tracks.len(), ev.bounds.h);
                }
            });
            cx.on_pinch(bg_id, |ev, app: &mut AppState| {
                let factor = (1.0 + ev.delta * 1.4).clamp(0.7, 1.4);
                app.viewport.zoom_at(ev.x, ev.bounds.x, factor);
            });
            cx.on_middle_drag(bg_id, |ev, app: &mut AppState| {
                app.viewport
                    .pan(ev.dx, ev.dy, app.arrangement.tracks.len(), ev.bounds.h);
            });

            for (idx, clip) in state.clips.iter().enumerate() {
                let x0 = bounds.x + vp.beat_to_local_x(clip.start_beat);
                let x1 = bounds.x + vp.beat_to_local_x(clip.start_beat + clip.length_beats);
                let y = bounds.y + vp.track_local_y(clip.track_idx) + clip_pad_y;
                let w = (x1 - x0).max(2.0);
                let h = vp.track_height - clip_pad_y * 2.0;

                if x1 < bounds.x || x0 > bounds.right() || y + h < bounds.y || y > bounds.bottom() {
                    continue;
                }
                cx.insert_hitbox(clip_id(idx), Rect::new(x0, y, w, h));
            }
        },
        move |bounds, cx| {
            let scale = cx.scale_factor;
            let px1 = 1.0 / scale;
            let clip = cx.current_clip();

            let lane_even = Color::srgb(22, 24, 29, 1.0);
            let lane_odd = Color::srgb(25, 28, 34, 1.0);
            let bar_band_tint = Color::srgb(255, 255, 255, 0.022);
            let lane_divider = Color::srgb(38, 42, 51, 1.0);
            let grid_major = Color::srgb(72, 79, 94, 0.85);
            let grid_beat = Color::srgb(52, 57, 68, 0.65);
            let grid_sub = Color::srgb(44, 48, 58, 0.45);
            let playhead_color = Color::srgb(245, 118, 86, 1.0);

            // 1. Track lanes.
            for idx in 0..state.tracks.len() {
                let y = bounds.y + vp.track_local_y(idx);
                if y + vp.track_height < bounds.y || y > bounds.bottom() {
                    continue;
                }
                let bg = if idx % 2 == 0 { lane_even } else { lane_odd };
                cx.quads
                    .rect(bounds.x, y, bounds.w, vp.track_height, bg, clip);
                cx.quads.rect(
                    bounds.x,
                    snap_px(y + vp.track_height - px1, scale),
                    bounds.w,
                    px1,
                    lane_divider,
                    clip,
                );
            }

            // 2. Alternating 4-bar phrase tinting.
            let (vis_start, vis_end) = vp.visible_beats(bounds.w);
            let grid = GridLevels::for_zoom(vp.px_per_beat);
            let phrase_beats = grid.major_step * 4.0;
            let first_phrase = (vis_start / phrase_beats).floor() as i64;
            let last_phrase = (vis_end / phrase_beats).ceil() as i64;
            for p in first_phrase..=last_phrase {
                if p % 2 != 0 {
                    let x0 = bounds.x + vp.beat_to_local_x(p as f64 * phrase_beats);
                    let x1 = bounds.x + vp.beat_to_local_x((p + 1) as f64 * phrase_beats);
                    cx.quads
                        .rect(x0, bounds.y, x1 - x0, bounds.h, bar_band_tint, clip);
                }
            }

            // 3. Adaptive vertical musical grid lines.
            if let Some((sub_step, alpha)) = grid.sub_step {
                let col = grid_sub.with_alpha(grid_sub.a * alpha);
                let start_i = (vis_start / sub_step).floor() as i64;
                let end_i = (vis_end / sub_step).ceil() as i64;
                for i in start_i..=end_i {
                    let x = snap_px(bounds.x + vp.beat_to_local_x(i as f64 * sub_step), scale);
                    cx.quads.rect(x, bounds.y, px1, bounds.h, col, clip);
                }
            }

            if let Some((beat_step, alpha)) = grid.beat_step {
                let col = grid_beat.with_alpha(grid_beat.a * alpha);
                let start_i = (vis_start / beat_step).floor() as i64;
                let end_i = (vis_end / beat_step).ceil() as i64;
                for i in start_i..=end_i {
                    let x = snap_px(bounds.x + vp.beat_to_local_x(i as f64 * beat_step), scale);
                    cx.quads.rect(x, bounds.y, px1, bounds.h, col, clip);
                }
            }

            let start_bar = (vis_start / grid.major_step).floor() as i64;
            let end_bar = (vis_end / grid.major_step).ceil() as i64;
            for i in start_bar..=end_bar {
                let x = snap_px(
                    bounds.x + vp.beat_to_local_x(i as f64 * grid.major_step),
                    scale,
                );
                cx.quads.rect(x, bounds.y, px1, bounds.h, grid_major, clip);
            }

            // 4. Clips.
            let clip_header_h = 16.0;
            for (idx, item) in state.clips.iter().enumerate() {
                let Some(track) = state.tracks.get(item.track_idx) else {
                    continue;
                };
                let x0 = bounds.x + vp.beat_to_local_x(item.start_beat);
                let x1 = bounds.x + vp.beat_to_local_x(item.start_beat + item.length_beats);
                let y = bounds.y + vp.track_local_y(item.track_idx) + clip_pad_y;
                let w = (x1 - x0).max(2.0);
                let h = vp.track_height - clip_pad_y * 2.0;

                if x1 < bounds.x || x0 > bounds.right() || y + h < bounds.y || y > bounds.bottom() {
                    continue;
                }

                let id = clip_id(idx);
                let hovered = cx.is_hovered(id);
                let audible = state.is_track_audible(item.track_idx);

                let body_alpha = if !audible {
                    0.12
                } else if hovered {
                    0.34
                } else {
                    0.25
                };
                let header_alpha = if !audible {
                    0.26
                } else if hovered {
                    0.95
                } else {
                    0.80
                };
                let border_alpha = if hovered {
                    0.95
                } else if !audible {
                    0.28
                } else {
                    0.55
                };

                cx.quads.rounded_rect(
                    x0 + 0.5,
                    y,
                    (w - 1.0).max(1.0),
                    h,
                    5.0,
                    track.color.with_alpha(body_alpha),
                    1.0,
                    track.color.with_alpha(border_alpha),
                    clip,
                );

                let header_clip_inner =
                    ClipRect::new(x0 + 1.5, y, (w - 3.0).max(0.0), clip_header_h).intersect(clip);
                if !header_clip_inner.is_empty() {
                    cx.quads.rounded_rect(
                        x0 + 1.5,
                        y + 1.0,
                        (w - 3.0).max(0.0),
                        clip_header_h + 4.0,
                        4.0,
                        track.color.with_alpha(header_alpha),
                        0.0,
                        Color::TRANSPARENT,
                        header_clip_inner,
                    );

                    if w > 18.0 {
                        let title_color = if audible {
                            Color::srgb(16, 18, 24, 0.95)
                        } else {
                            Color::srgb(190, 198, 212, 0.65)
                        };
                        let text_clip =
                            ClipRect::new(x0 + 5.0, y, (w - 9.0).max(0.0), clip_header_h)
                                .intersect(clip);
                        if !text_clip.is_empty() {
                            cx.draw_text_clipped(
                                x0 + 5.0,
                                y + 1.5,
                                item.name,
                                10.5,
                                title_color,
                                text_clip,
                            );
                        }
                    }
                }

                // Subtle waveform center baseline.
                let center_y = snap_px(y + clip_header_h + (h - clip_header_h) * 0.5, scale);
                cx.quads.rect(
                    x0 + 2.0,
                    center_y,
                    (w - 4.0).max(0.0),
                    px1,
                    track.color.with_alpha(if audible { 0.22 } else { 0.10 }),
                    clip,
                );
            }

            // 5. Playhead vertical line.
            let playhead_x = snap_px(bounds.x + vp.beat_to_local_x(state.playhead_beat), scale);
            cx.quads.rect(
                playhead_x,
                bounds.y,
                px1.max(1.5),
                bounds.h,
                playhead_color,
                clip,
            );
        },
    )
}

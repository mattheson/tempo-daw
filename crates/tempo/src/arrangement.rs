use std::path::Path;
use std::sync::Arc;

use tempo_model::{
    AudioData, ClipId, ColorRgb, Command, CommandOutcome, MIN_CLIP_LENGTH, Project, Tick, Track,
    TrackId,
};

use crate::quad::{ClipRect, Color};
use crate::ui::{
    Align, CursorHint, Div, Edges, Element, ElementId, Modifiers, Rect, canvas, div, text,
};
use crate::viewport::{GridLevels, Viewport};

#[derive(Clone, Copy, Debug)]
enum DragKind {
    Move { orig_start: Tick },
    TrimLeft { orig_start: Tick },
    TrimRight { orig_start: Tick, orig_length: Tick },
}

#[derive(Clone, Copy, Debug)]
struct ClipDrag {
    clip_id: ClipId,
    start_cursor_x: f32,
    kind: DragKind,
}

/// Application state passed mutably into element event handlers.
pub struct AppState {
    pub project: Project,
    pub viewport: Viewport,
    pub selected_clip: Option<ClipId>,
    drag: Option<ClipDrag>,
}

impl AppState {
    pub fn demo() -> Self {
        Self {
            project: Project::demo(),
            viewport: Viewport::new(),
            selected_clip: None,
            drag: None,
        }
    }

    pub fn on_resize(&mut self, logical_h: f32, scale: f32) {
        let timeline_h = (logical_h - self.viewport.ruler_height - 1.0 / scale).max(0.0);
        self.viewport
            .clamp_scroll(self.project.tracks.len(), timeline_h);
    }

    pub fn delete_selected_clip(&mut self) -> bool {
        let Some(clip_id) = self.selected_clip.take() else {
            return false;
        };
        self.drag = None;
        self.project.apply(Command::DeleteClip(clip_id)) != CommandOutcome::NoOp
    }

    pub fn duplicate_selected_clip(&mut self) -> bool {
        let Some(clip_id) = self.selected_clip else {
            return false;
        };
        let Some(clip) = self.project.clip(clip_id) else {
            return false;
        };
        let track_id = clip.track_id;
        let next_start = clip.end();
        if let CommandOutcome::CreatedClip(new_id) = self.project.apply(Command::DuplicateClip {
            clip_id,
            track_id,
            start: next_start,
        }) {
            self.selected_clip = Some(new_id);
            true
        } else {
            false
        }
    }

    pub fn clear_selection(&mut self) -> bool {
        let had = self.selected_clip.is_some();
        self.selected_clip = None;
        had
    }

    pub fn drop_audio_file(&mut self, path: &Path, cursor: Option<(f32, f32)>, scale: f32) -> bool {
        let audio = match AudioData::decode_file(path) {
            Ok(data) => Arc::new(data),
            Err(err) => {
                eprintln!("failed to load audio file: {err}");
                return false;
            }
        };

        if self.project.tracks.is_empty() {
            return false;
        }

        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("audio")
            .to_string();
        let duration_ticks = self
            .project
            .tempo
            .seconds_to_tick(audio.duration_seconds())
            .max(MIN_CLIP_LENGTH);
        let asset_id = self.project.register_asset(audio);

        let timeline_x = self.viewport.header_width + 1.0 / scale;
        let timeline_y = self.viewport.ruler_height + 1.0 / scale;

        let (track_idx, start_tick) = if let Some((cx, cy)) = cursor {
            if cx >= timeline_x && cy >= timeline_y {
                let row = (((cy - timeline_y + self.viewport.scroll_y_px)
                    / self.viewport.track_height)
                    .floor() as isize)
                    .clamp(0, (self.project.tracks.len() - 1) as isize)
                    as usize;
                let beat = self.viewport.x_to_beat(cx, timeline_x).max(0.0);
                let snap =
                    Tick::from_beats(GridLevels::for_zoom(self.viewport.px_per_beat).snap_beats());
                (row, Tick::from_beats(beat).snap_to(snap))
            } else {
                (0, self.project.playhead)
            }
        } else {
            (0, self.project.playhead)
        };

        let track_id = self.project.tracks[track_idx].id;
        if let CommandOutcome::CreatedClip(clip_id) = self.project.apply(Command::AddAudioClip {
            track_id,
            name,
            asset_id,
            start: start_tick,
            length: duration_ticks,
        }) {
            self.selected_clip = Some(clip_id);
            true
        } else {
            false
        }
    }

    pub fn handle_char_key(
        &mut self,
        key: &str,
        modifiers: Modifiers,
        cursor: Option<(f32, f32)>,
        logical_w: f32,
        scale: f32,
    ) -> bool {
        if (modifiers.super_key || modifiers.ctrl) && key.eq_ignore_ascii_case("d") {
            return self.duplicate_selected_clip();
        }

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

fn color_from_rgb(rgb: ColorRgb, alpha: f32) -> Color {
    Color::srgb(rgb.r, rgb.g, rgb.b, alpha)
}

fn ruler_id() -> ElementId {
    ElementId::new("arrangement_ruler")
}

fn timeline_id() -> ElementId {
    ElementId::new("arrangement_timeline")
}

fn track_gain_id(track_id: TrackId) -> ElementId {
    ElementId::new(("track_gain", track_id))
}

fn clip_body_id(clip_id: ClipId) -> ElementId {
    ElementId::new(("clip_body", clip_id))
}

fn clip_trim_left_id(clip_id: ClipId) -> ElementId {
    ElementId::new(("clip_trim_left", clip_id))
}

fn clip_trim_right_id(clip_id: ClipId) -> ElementId {
    ElementId::new(("clip_trim_right", clip_id))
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
    let project = &app.project;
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
                            text(format!("{:.0} BPM", project.tempo.bpm))
                                .size(11.0)
                                .color(Color::srgb(132, 142, 162, 1.0)),
                        ),
                )
                .child(div().w(px1).fill_h().bg(panel_divider))
                .child(ruler_canvas(project, vp)),
        )
        // Horizontal separator below the ruler.
        .child(div().h(px1).fill_w().bg(panel_divider))
        // Main body: scrollable track header column + divider + timeline canvas.
        .child(
            div()
                .row()
                .grow()
                .child(track_header_column(project, vp))
                .child(div().w(px1).fill_h().bg(panel_divider))
                .child(timeline_canvas(project, vp, app.selected_clip)),
        )
}

/// Scrollable, clipped column of track header cards.
fn track_header_column<'a>(project: &'a Project, vp: &'a Viewport) -> Div<'a, AppState> {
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
                .pan(0.0, ev.dy, app.project.tracks.len(), ev.bounds.h);
        })
        .on_middle_drag(|ev, app: &mut AppState| {
            app.viewport
                .pan(0.0, ev.dy, app.project.tracks.len(), ev.bounds.h);
        })
        .children(project.tracks.iter().map(|track| {
            track_header_card(track, project.is_track_audible(track.id), vp.track_height)
        }))
}

/// Single track header row with color accent bar, track name, mute/solo buttons, and draggable gain bar.
fn track_header_card<'a>(track: &'a Track, audible: bool, height: f32) -> Div<'a, AppState> {
    let track_id = track.id;
    let track_color = color_from_rgb(track.color, 1.0);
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
    let meter_alpha: f32 = if audible { 0.68 } else { 0.22 };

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
                                            app.project.apply(Command::ToggleTrackMute(track_id));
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
                                            app.project.apply(Command::ToggleTrackSolo(track_id));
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
                                            let gain = ((ev.x - ev.bounds.x) / ev.bounds.w.max(1.0))
                                                .clamp(0.0, 1.0);
                                            app.project.apply(Command::SetTrackGain {
                                                track_id,
                                                gain,
                                            });
                                        });
                                        cx.on_drag(id, move |ev, app: &mut AppState| {
                                            let gain = ((ev.x - ev.bounds.x) / ev.bounds.w.max(1.0))
                                                .clamp(0.0, 1.0);
                                            app.project.apply(Command::SetTrackGain {
                                                track_id,
                                                gain,
                                            });
                                        });
                                    },
                                    move |bounds, cx| {
                                        let id = track_gain_id(track_id);
                                        let fill_w = bounds.w * track.gain;
                                        let alpha = if cx.is_active(id) || cx.is_hovered(id) {
                                            (meter_alpha + 0.22).min(1.0)
                                        } else {
                                            meter_alpha
                                        };
                                        cx.quads.rounded_rect(
                                            bounds.x,
                                            bounds.y,
                                            fill_w,
                                            bounds.h,
                                            4.0,
                                            track_color.with_alpha(alpha),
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
fn ruler_canvas<'a>(project: &'a Project, vp: &'a Viewport) -> impl Element<AppState> + 'a {
    canvas(
        move |bounds, cx| {
            let id = ruler_id();
            cx.insert_hitbox(id, bounds);
            cx.set_cursor(id, CursorHint::Pointer);
            cx.on_mouse_down(id, |ev, app: &mut AppState| {
                let beat = app.viewport.x_to_beat(ev.x, ev.bounds.x).max(0.0);
                app.project
                    .apply(Command::SetPlayhead(Tick::from_beats(beat)));
            });
            cx.on_drag(id, |ev, app: &mut AppState| {
                let beat = app.viewport.x_to_beat(ev.x, ev.bounds.x).max(0.0);
                app.project
                    .apply(Command::SetPlayhead(Tick::from_beats(beat)));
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
                    app.viewport.pan(dx, 0.0, app.project.tracks.len(), 0.0);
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
            let playhead_x = snap_px(
                bounds.x + vp.beat_to_local_x(project.playhead.to_beats()),
                scale,
            );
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

/// Timeline canvas: track lanes, adaptive beat grid, interactive clip editing, and pan/zoom.
fn timeline_canvas<'a>(
    project: &'a Project,
    vp: &'a Viewport,
    selected_clip: Option<ClipId>,
) -> impl Element<AppState> + 'a {
    let clip_pad_y = 4.0;
    let trim_handle_w = 7.0;

    canvas(
        move |bounds, cx| {
            // Register timeline background hitbox first so clip hitboxes sit on top for click/drag,
            // while scroll, pinch, and middle-drag bubble cleanly to the timeline.
            let bg_id = timeline_id();
            cx.insert_hitbox(bg_id, bounds);
            cx.on_mouse_down(bg_id, |_ev, app: &mut AppState| {
                app.selected_clip = None;
                app.drag = None;
            });
            cx.on_scroll(bg_id, |ev, app: &mut AppState| {
                if ev.zoom_mod {
                    let factor = (1.0 + ev.dy * 0.004).clamp(0.75, 1.35);
                    app.viewport.zoom_at(ev.x, ev.bounds.x, factor);
                } else if ev.shift && ev.dx.abs() < 0.01 {
                    app.viewport
                        .pan(ev.dy, 0.0, app.project.tracks.len(), ev.bounds.h);
                } else {
                    app.viewport
                        .pan(ev.dx, ev.dy, app.project.tracks.len(), ev.bounds.h);
                }
            });
            cx.on_pinch(bg_id, |ev, app: &mut AppState| {
                let factor = (1.0 + ev.delta * 1.4).clamp(0.7, 1.4);
                app.viewport.zoom_at(ev.x, ev.bounds.x, factor);
            });
            cx.on_middle_drag(bg_id, |ev, app: &mut AppState| {
                app.viewport
                    .pan(ev.dx, ev.dy, app.project.tracks.len(), ev.bounds.h);
            });

            let timeline_y = bounds.y;
            for item in &project.clips {
                let Some(track_idx) = project.track_index(item.track_id) else {
                    continue;
                };
                let x0 = bounds.x + vp.beat_to_local_x(item.start.to_beats());
                let x1 = bounds.x + vp.beat_to_local_x(item.end().to_beats());
                let y = bounds.y + vp.track_local_y(track_idx) + clip_pad_y;
                let w = (x1 - x0).max(2.0);
                let h = vp.track_height - clip_pad_y * 2.0;

                if x1 < bounds.x || x0 > bounds.right() || y + h < bounds.y || y > bounds.bottom() {
                    continue;
                }

                let cid = item.id;
                let body_id = clip_body_id(cid);
                cx.insert_hitbox(body_id, Rect::new(x0, y, w, h));
                cx.on_mouse_down(body_id, move |ev, app: &mut AppState| {
                    let Some(clip) = app.project.clip(cid) else {
                        return;
                    };
                    let orig_start = clip.start;
                    let orig_track = clip.track_id;

                    // Option/Alt-drag duplicates the clip in place and drags the copy.
                    let target_id = if ev.modifiers.alt {
                        if let CommandOutcome::CreatedClip(new_id) =
                            app.project.apply(Command::DuplicateClip {
                                clip_id: cid,
                                track_id: orig_track,
                                start: orig_start,
                            })
                        {
                            new_id
                        } else {
                            cid
                        }
                    } else {
                        cid
                    };

                    app.selected_clip = Some(target_id);
                    app.drag = Some(ClipDrag {
                        clip_id: target_id,
                        start_cursor_x: ev.x,
                        kind: DragKind::Move { orig_start },
                    });
                });
                cx.on_drag(body_id, move |ev, app: &mut AppState| {
                    let Some(drag) = app.drag else {
                        return;
                    };
                    let DragKind::Move { orig_start } = drag.kind else {
                        return;
                    };
                    let delta_beats =
                        (ev.x - drag.start_cursor_x) as f64 / app.viewport.px_per_beat as f64;
                    let raw_start = orig_start + Tick::from_beats(delta_beats);
                    let target_start = if ev.modifiers.super_key {
                        raw_start
                    } else {
                        let snap = Tick::from_beats(
                            GridLevels::for_zoom(app.viewport.px_per_beat).snap_beats(),
                        );
                        raw_start.snap_to(snap)
                    };

                    let track_count = app.project.tracks.len();
                    if track_count == 0 {
                        return;
                    }
                    let row = (((ev.y - timeline_y + app.viewport.scroll_y_px)
                        / app.viewport.track_height)
                        .floor() as isize)
                        .clamp(0, (track_count - 1) as isize) as usize;
                    let target_track = app.project.tracks[row].id;

                    app.project.apply(Command::MoveClip {
                        clip_id: drag.clip_id,
                        track_id: target_track,
                        start: target_start,
                    });
                });
                cx.on_mouse_up(body_id, |app: &mut AppState| {
                    app.drag = None;
                });

                // Only expose edge trim handles when the clip is wide enough to leave a center grab zone.
                if w >= trim_handle_w * 3.0 {
                    let left_id = clip_trim_left_id(cid);
                    cx.insert_hitbox(left_id, Rect::new(x0, y, trim_handle_w, h));
                    cx.set_cursor(left_id, CursorHint::EwResize);
                    cx.on_mouse_down(left_id, move |ev, app: &mut AppState| {
                        let Some(clip) = app.project.clip(cid) else {
                            return;
                        };
                        app.selected_clip = Some(cid);
                        app.drag = Some(ClipDrag {
                            clip_id: cid,
                            start_cursor_x: ev.x,
                            kind: DragKind::TrimLeft {
                                orig_start: clip.start,
                            },
                        });
                    });
                    cx.on_drag(left_id, move |ev, app: &mut AppState| {
                        let Some(drag) = app.drag else {
                            return;
                        };
                        let DragKind::TrimLeft { orig_start } = drag.kind else {
                            return;
                        };
                        let delta_beats =
                            (ev.x - drag.start_cursor_x) as f64 / app.viewport.px_per_beat as f64;
                        let raw_start = orig_start + Tick::from_beats(delta_beats);
                        let new_start = if ev.modifiers.super_key {
                            raw_start
                        } else {
                            let snap = Tick::from_beats(
                                GridLevels::for_zoom(app.viewport.px_per_beat).snap_beats(),
                            );
                            raw_start.snap_to(snap)
                        };
                        app.project.apply(Command::TrimClipLeft {
                            clip_id: drag.clip_id,
                            new_start,
                        });
                    });
                    cx.on_mouse_up(left_id, |app: &mut AppState| {
                        app.drag = None;
                    });

                    let right_id = clip_trim_right_id(cid);
                    cx.insert_hitbox(
                        right_id,
                        Rect::new(x0 + w - trim_handle_w, y, trim_handle_w, h),
                    );
                    cx.set_cursor(right_id, CursorHint::EwResize);
                    cx.on_mouse_down(right_id, move |ev, app: &mut AppState| {
                        let Some(clip) = app.project.clip(cid) else {
                            return;
                        };
                        app.selected_clip = Some(cid);
                        app.drag = Some(ClipDrag {
                            clip_id: cid,
                            start_cursor_x: ev.x,
                            kind: DragKind::TrimRight {
                                orig_start: clip.start,
                                orig_length: clip.length,
                            },
                        });
                    });
                    cx.on_drag(right_id, move |ev, app: &mut AppState| {
                        let Some(drag) = app.drag else {
                            return;
                        };
                        let DragKind::TrimRight {
                            orig_start,
                            orig_length,
                        } = drag.kind
                        else {
                            return;
                        };
                        let delta_beats =
                            (ev.x - drag.start_cursor_x) as f64 / app.viewport.px_per_beat as f64;
                        let raw_end = orig_start + orig_length + Tick::from_beats(delta_beats);
                        let target_end = if ev.modifiers.super_key {
                            raw_end
                        } else {
                            let snap = Tick::from_beats(
                                GridLevels::for_zoom(app.viewport.px_per_beat).snap_beats(),
                            );
                            raw_end.snap_to(snap)
                        };
                        let new_length = (target_end - orig_start).max(MIN_CLIP_LENGTH);
                        app.project.apply(Command::TrimClipRight {
                            clip_id: drag.clip_id,
                            new_length,
                        });
                    });
                    cx.on_mouse_up(right_id, |app: &mut AppState| {
                        app.drag = None;
                    });
                }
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
            for idx in 0..project.tracks.len() {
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
            for item in &project.clips {
                let Some(track_idx) = project.track_index(item.track_id) else {
                    continue;
                };
                let track = &project.tracks[track_idx];
                let track_color = color_from_rgb(track.color, 1.0);
                let x0 = bounds.x + vp.beat_to_local_x(item.start.to_beats());
                let x1 = bounds.x + vp.beat_to_local_x(item.end().to_beats());
                let y = bounds.y + vp.track_local_y(track_idx) + clip_pad_y;
                let w = (x1 - x0).max(2.0);
                let h = vp.track_height - clip_pad_y * 2.0;

                if x1 < bounds.x || x0 > bounds.right() || y + h < bounds.y || y > bounds.bottom() {
                    continue;
                }

                let cid = item.id;
                let body_id = clip_body_id(cid);
                let left_id = clip_trim_left_id(cid);
                let right_id = clip_trim_right_id(cid);

                let selected = selected_clip == Some(cid);
                let trim_left_hot = cx.is_hovered(left_id) || cx.is_active(left_id);
                let trim_right_hot = cx.is_hovered(right_id) || cx.is_active(right_id);
                let hovered =
                    cx.is_hovered(body_id) || cx.is_active(body_id) || trim_left_hot || trim_right_hot;
                let audible = project.is_track_audible(item.track_id);

                let body_alpha = if !audible {
                    0.12
                } else if selected {
                    0.38
                } else if hovered {
                    0.32
                } else {
                    0.24
                };
                let header_alpha = if !audible {
                    0.26
                } else if selected || hovered {
                    0.96
                } else {
                    0.80
                };
                let (border_width, border_color) = if selected {
                    (1.5, Color::srgb(245, 248, 255, 0.95))
                } else if hovered {
                    (1.0, track_color.with_alpha(0.95))
                } else if !audible {
                    (1.0, track_color.with_alpha(0.28))
                } else {
                    (1.0, track_color.with_alpha(0.55))
                };

                cx.quads.rounded_rect(
                    x0 + 0.5,
                    y,
                    (w - 1.0).max(1.0),
                    h,
                    5.0,
                    track_color.with_alpha(body_alpha),
                    border_width,
                    border_color,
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
                        track_color.with_alpha(header_alpha),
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
                                &item.name,
                                10.5,
                                title_color,
                                text_clip,
                            );
                        }
                    }
                }

                // Subtle waveform center baseline + GPU mipmap waveform when an audio asset is attached.
                let body_y = y + clip_header_h + 2.0;
                let body_h = (h - clip_header_h - 4.0).max(0.0);
                let center_y = snap_px(body_y + body_h * 0.5, scale);
                cx.quads.rect(
                    x0 + 2.0,
                    center_y,
                    (w - 4.0).max(0.0),
                    px1,
                    track_color.with_alpha(if audible { 0.22 } else { 0.10 }),
                    clip,
                );

                if let Some(asset_id) = item.asset_id {
                    if let Some(asset) = project.asset(asset_id) {
                        let wf_x = x0 + 2.0;
                        let wf_w = (w - 4.0).max(0.0);
                        let wf_clip = ClipRect::new(wf_x, body_y, wf_w, body_h).intersect(clip);
                        if !wf_clip.is_empty() {
                            let samples_per_beat =
                                asset.sample_rate as f64 * (60.0 / project.tempo.bpm);
                            let spp_logical = (samples_per_beat / vp.px_per_beat as f64) as f32;
                            let wf_color = if audible {
                                Color::srgb(
                                    ((track.color.r as u16 + 255) / 2) as u8,
                                    ((track.color.g as u16 + 255) / 2) as u8,
                                    ((track.color.b as u16 + 255) / 2) as u8,
                                    0.88,
                                )
                            } else {
                                Color::srgb(160, 168, 184, 0.35)
                            };
                            cx.waveforms.push(
                                asset_id,
                                Arc::clone(asset),
                                wf_x,
                                body_y,
                                wf_w,
                                body_h,
                                wf_color,
                                wf_clip,
                                item.source_offset_samples as f32,
                                spp_logical,
                                item.gain,
                            );
                        }
                    }
                }

                // Visual edge trim handle highlights.
                if trim_left_hot {
                    cx.quads.rounded_rect(
                        x0 + 1.5,
                        y + 4.0,
                        2.5,
                        h - 8.0,
                        1.5,
                        Color::srgb(245, 248, 255, 0.95),
                        0.0,
                        Color::TRANSPARENT,
                        clip,
                    );
                }
                if trim_right_hot {
                    cx.quads.rounded_rect(
                        x0 + w - 4.0,
                        y + 4.0,
                        2.5,
                        h - 8.0,
                        1.5,
                        Color::srgb(245, 248, 255, 0.95),
                        0.0,
                        Color::TRANSPARENT,
                        clip,
                    );
                }
            }

            // 5. Playhead vertical line.
            let playhead_x = snap_px(
                bounds.x + vp.beat_to_local_x(project.playhead.to_beats()),
                scale,
            );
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

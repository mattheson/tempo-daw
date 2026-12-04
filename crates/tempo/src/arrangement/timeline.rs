use std::sync::Arc;

use tempo_model::{AudioClip, ClipId, Command, CommandOutcome, MIN_CLIP_LENGTH, TrimAnchor};

use crate::app::{AppState, ClipDrag, DragKind};
use crate::arrangement::theme::{Theme, color_from_rgb};
use crate::arrangement::{snap_px, timeline_id};
use crate::quad::{ClipRect, Color};
use crate::ui::{CursorHint, Element, ElementId, FontFace, Rect, canvas};
use crate::viewport::{GridLevels, Viewport};

const CLIP_PAD_Y: f32 = 3.0;
const CLIP_HEADER_H: f32 = 16.0;
const CLIP_HEADER_MIN_TRACK_H: f32 = 40.0;
const MAX_TRIM_HANDLE_W: f32 = 7.0;

fn display_clip_name(name: &str) -> &str {
    for ext in [".wav", ".mp3", ".flac", ".ogg", ".aif", ".aiff"] {
        if name.len() > ext.len()
            && name[name.len() - ext.len()..].eq_ignore_ascii_case(ext)
        {
            return &name[..name.len() - ext.len()];
        }
    }
    name
}

fn clip_header_id(clip_id: ClipId) -> ElementId {
    ElementId::new(("clip_header", clip_id))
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

/// Compute screen-space clip bounds if the clip overlaps the visible timeline rect.
fn visible_clip_rect(
    clip: &AudioClip,
    track_idx: usize,
    bounds: Rect,
    vp: &Viewport,
) -> Option<Rect> {
    let x0 = bounds.x + vp.beat_to_local_x(clip.start.to_beats());
    let x1 = bounds.x + vp.beat_to_local_x(clip.end().to_beats());
    let y = bounds.y + vp.track_local_y(track_idx) + CLIP_PAD_Y;
    let w = (x1 - x0).max(2.0);
    let h = vp.track_height - CLIP_PAD_Y * 2.0;

    if x1 < bounds.x || x0 > bounds.right() || y + h < bounds.y || y > bounds.bottom() {
        None
    } else {
        Some(Rect::new(x0, y, w, h))
    }
}

/// Timeline canvas: track lanes, adaptive beat grid, interactive clip editing, and pan/zoom.
pub(crate) fn timeline_canvas<'a>(app: &'a AppState) -> impl Element<AppState> + 'a {
    let project = app.project();
    let vp = &app.viewport;
    let selected_clip = app.selected_clip;
    let playhead = app.playhead();
    let insert_marker = app.insert_marker();
    canvas(
        move |bounds, cx| {
            let bg_id = timeline_id();
            let timeline_origin_x = bounds.x;
            let timeline_origin_y = bounds.y;
            cx.insert_hitbox(bg_id, bounds);
            cx.set_cursor(bg_id, CursorHint::IBeam);
            cx.on_mouse_down(bg_id, move |ev, app: &mut AppState| {
                app.selected_clip = None;
                app.clear_clip_drag();
                let beat = app.viewport.x_to_beat(ev.x, timeline_origin_x);
                let bypass_snap = ev.modifiers.super_key || ev.modifiers.ctrl;
                let tick = app.viewport.snap_tick(beat, bypass_snap);
                app.place_insert_marker(tick);
            });
            cx.on_scroll(bg_id, |ev, app: &mut AppState| {
                if ev.zoom_mod {
                    let factor = (1.0 + ev.dy * 0.004).clamp(0.75, 1.35);
                    app.viewport.zoom_at(ev.x, ev.bounds.x, factor);
                } else if ev.shift && ev.dx.abs() < 0.01 {
                    let count = app.project().tracks.len();
                    app.viewport.pan(ev.dy, 0.0, count, ev.bounds.h);
                } else {
                    let count = app.project().tracks.len();
                    app.viewport.pan(ev.dx, ev.dy, count, ev.bounds.h);
                }
            });
            cx.on_pinch(bg_id, |ev, app: &mut AppState| {
                let factor = (1.0 + ev.delta * 1.4).clamp(0.7, 1.4);
                app.viewport.zoom_at(ev.x, ev.bounds.x, factor);
            });
            cx.on_middle_drag(bg_id, |ev, app: &mut AppState| {
                let count = app.project().tracks.len();
                app.viewport.pan(ev.dx, ev.dy, count, ev.bounds.h);
            });

            for item in &project.clips {
                let Some(track_idx) = project.track_index(item.track_id) else {
                    continue;
                };
                let Some(rect) = visible_clip_rect(item, track_idx, bounds, vp) else {
                    continue;
                };

                let cid = item.id;
                let header_h = if vp.track_height >= CLIP_HEADER_MIN_TRACK_H {
                    CLIP_HEADER_H.min(rect.h)
                } else {
                    rect.h
                };
                let body_h = (rect.h - header_h).max(0.0);

                // Lower waveform body: clicking selects the clip and places the insert marker inside it.
                if body_h > 0.0 {
                    let body_id = clip_body_id(cid);
                    cx.insert_hitbox(body_id, Rect::new(rect.x, rect.y + header_h, rect.w, body_h));
                    cx.set_cursor(body_id, CursorHint::IBeam);
                    cx.on_mouse_down(body_id, move |ev, app: &mut AppState| {
                        app.selected_clip = Some(cid);
                        app.clear_clip_drag();
                        let beat = app.viewport.x_to_beat(ev.x, timeline_origin_x);
                        let bypass_snap = ev.modifiers.super_key || ev.modifiers.ctrl;
                        let tick = app.viewport.snap_tick(beat, bypass_snap);
                        app.place_insert_marker(tick);
                    });
                }

                // Top title bar: clicking selects the clip and dragging moves (or Alt-duplicates) it.
                let header_id = clip_header_id(cid);
                cx.insert_hitbox(header_id, Rect::new(rect.x, rect.y, rect.w, header_h));
                cx.on_mouse_down(header_id, move |ev, app: &mut AppState| {
                    let Some(clip) = app.project().clip(cid) else {
                        return;
                    };
                    let orig_start = clip.start;
                    let grab_beat = app.viewport.x_to_beat(ev.x, timeline_origin_x);
                    app.selected_clip = Some(cid);
                    app.begin_undo_gesture();
                    app.set_clip_drag(ClipDrag {
                        clip_id: cid,
                        grab_beat,
                        kind: DragKind::Move {
                            orig_start,
                            alt_duplicate_pending: ev.modifiers.alt,
                        },
                    });
                });
                cx.on_drag(header_id, move |ev, app: &mut AppState| {
                    let Some(mut drag) = app.clip_drag() else {
                        return;
                    };
                    let DragKind::Move {
                        orig_start,
                        alt_duplicate_pending,
                    } = drag.kind
                    else {
                        return;
                    };

                    // Defer Alt-duplication until actual drag begins so accidental Alt-clicks don't duplicate.
                    if alt_duplicate_pending {
                        let orig_track = app.project().clip(drag.clip_id).map(|c| c.track_id);
                        if let Some(track_id) = orig_track {
                            if let CommandOutcome::CreatedClip(new_id) =
                                app.apply(Command::DuplicateClip {
                                    clip_id: drag.clip_id,
                                    track_id,
                                    start: orig_start,
                                })
                            {
                                drag.clip_id = new_id;
                                app.selected_clip = Some(new_id);
                            }
                        }
                        drag.kind = DragKind::Move {
                            orig_start,
                            alt_duplicate_pending: false,
                        };
                        app.set_clip_drag(drag);
                    }

                    let delta_beats =
                        app.viewport.x_to_beat(ev.x, timeline_origin_x) - drag.grab_beat;
                    let bypass_snap = ev.modifiers.super_key || ev.modifiers.ctrl;
                    let target_start = app
                        .viewport
                        .snap_tick(orig_start.to_beats() + delta_beats, bypass_snap);

                    let track_count = app.project().tracks.len();
                    let Some(row) =
                        app.viewport
                            .track_row_at_y(ev.y, timeline_origin_y, track_count)
                    else {
                        return;
                    };
                    let target_track = app.project().tracks[row].id;

                    app.apply(Command::MoveClip {
                        clip_id: drag.clip_id,
                        track_id: target_track,
                        start: target_start,
                    });
                });
                cx.on_mouse_up(header_id, |app: &mut AppState| {
                    app.end_drag();
                });

                // Adaptive trim handle width keeps narrow clips trimmable without forcing zoom-in.
                if rect.w >= 6.0 {
                    let handle_w = (rect.w * 0.25).min(MAX_TRIM_HANDLE_W).max(2.0);
                    let left_id = clip_trim_left_id(cid);
                    cx.insert_hitbox(left_id, Rect::new(rect.x, rect.y, handle_w, rect.h));
                    cx.set_cursor(left_id, CursorHint::EwResize);
                    cx.on_mouse_down(left_id, move |ev, app: &mut AppState| {
                        let Some(clip) = app.project().clip(cid) else {
                            return;
                        };
                        let orig_start = clip.start;
                        let orig_source_offset = clip.source_offset_samples;
                        let grab_beat = app.viewport.x_to_beat(ev.x, timeline_origin_x);
                        app.selected_clip = Some(cid);
                        app.begin_undo_gesture();
                        app.set_clip_drag(ClipDrag {
                            clip_id: cid,
                            grab_beat,
                            kind: DragKind::TrimLeft {
                                orig_start,
                                orig_source_offset,
                            },
                        });
                    });
                    cx.on_drag(left_id, move |ev, app: &mut AppState| {
                        let Some(drag) = app.clip_drag() else {
                            return;
                        };
                        let DragKind::TrimLeft {
                            orig_start,
                            orig_source_offset,
                        } = drag.kind
                        else {
                            return;
                        };
                        let delta_beats =
                            app.viewport.x_to_beat(ev.x, timeline_origin_x) - drag.grab_beat;
                        let bypass_snap = ev.modifiers.super_key || ev.modifiers.ctrl;
                        let new_start = app
                            .viewport
                            .snap_tick(orig_start.to_beats() + delta_beats, bypass_snap);

                        app.apply(Command::TrimClipLeft {
                            clip_id: drag.clip_id,
                            new_start,
                            anchor: Some(TrimAnchor {
                                start: orig_start,
                                source_offset_samples: orig_source_offset,
                            }),
                        });
                    });
                    cx.on_mouse_up(left_id, |app: &mut AppState| {
                        app.end_drag();
                    });

                    let right_id = clip_trim_right_id(cid);
                    cx.insert_hitbox(
                        right_id,
                        Rect::new(rect.right() - handle_w, rect.y, handle_w, rect.h),
                    );
                    cx.set_cursor(right_id, CursorHint::EwResize);
                    cx.on_mouse_down(right_id, move |ev, app: &mut AppState| {
                        let Some(clip) = app.project().clip(cid) else {
                            return;
                        };
                        let orig_start = clip.start;
                        let orig_length = clip.length;
                        let grab_beat = app.viewport.x_to_beat(ev.x, timeline_origin_x);
                        app.selected_clip = Some(cid);
                        app.begin_undo_gesture();
                        app.set_clip_drag(ClipDrag {
                            clip_id: cid,
                            grab_beat,
                            kind: DragKind::TrimRight {
                                orig_start,
                                orig_length,
                            },
                        });
                    });
                    cx.on_drag(right_id, move |ev, app: &mut AppState| {
                        let Some(drag) = app.clip_drag() else {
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
                            app.viewport.x_to_beat(ev.x, timeline_origin_x) - drag.grab_beat;
                        let bypass_snap = ev.modifiers.super_key || ev.modifiers.ctrl;
                        let target_end = app.viewport.snap_tick(
                            (orig_start + orig_length).to_beats() + delta_beats,
                            bypass_snap,
                        );
                        let new_length = (target_end - orig_start).max(MIN_CLIP_LENGTH);
                        app.apply(Command::TrimClipRight {
                            clip_id: drag.clip_id,
                            new_length,
                        });
                    });
                    cx.on_mouse_up(right_id, |app: &mut AppState| {
                        app.end_drag();
                    });
                }
            }
        },
        move |bounds, cx| {
            let scale = cx.scale_factor;
            let px1 = 1.0 / scale;
            let clip = cx.current_clip();
            let any_solo = project.any_solo();

            // 1. Uniform lane surface + horizontal track dividers.
            cx.rect(bounds.x, bounds.y, bounds.w, bounds.h, Theme::lane());
            for idx in 0..project.tracks.len() {
                let y = bounds.y + vp.track_local_y(idx);
                if y + vp.track_height < bounds.y || y > bounds.bottom() {
                    continue;
                }
                cx.rect(
                    bounds.x,
                    snap_px(y + vp.track_height - px1, scale),
                    bounds.w,
                    px1,
                    Theme::lane_divider(),
                );
            }

            // 2. Adaptive vertical musical grid lines (drawn under clips).
            let (vis_start, vis_end) = vp.visible_beats(bounds.w);
            let grid = GridLevels::for_zoom(vp.px_per_beat);
            if let Some((sub_step, alpha)) = grid.sub_step {
                let col = Theme::grid_sub().with_alpha(Theme::grid_sub().a * alpha);
                let start_i = (vis_start / sub_step).floor() as i64;
                let end_i = (vis_end / sub_step).ceil() as i64;
                for i in start_i..=end_i {
                    let x = snap_px(bounds.x + vp.beat_to_local_x(i as f64 * sub_step), scale);
                    cx.rect(x, bounds.y, px1, bounds.h, col);
                }
            }

            if let Some((beat_step, alpha)) = grid.beat_step {
                let col = Theme::grid_beat().with_alpha(Theme::grid_beat().a * alpha);
                let start_i = (vis_start / beat_step).floor() as i64;
                let end_i = (vis_end / beat_step).ceil() as i64;
                for i in start_i..=end_i {
                    let x = snap_px(bounds.x + vp.beat_to_local_x(i as f64 * beat_step), scale);
                    cx.rect(x, bounds.y, px1, bounds.h, col);
                }
            }

            let start_bar = (vis_start / grid.major_step).floor() as i64;
            let end_bar = (vis_end / grid.major_step).ceil() as i64;
            for i in start_bar..=end_bar {
                let x = snap_px(
                    bounds.x + vp.beat_to_local_x(i as f64 * grid.major_step),
                    scale,
                );
                cx.rect(x, bounds.y, px1, bounds.h, Theme::grid_major());
            }

            // 3. Active loop region subtle lane tint (under clips; boundary lines drawn after clips).
            let loop_span = if project.loop_region.enabled
                && project.loop_region.end > project.loop_region.start
            {
                let lx0 = bounds.x + vp.beat_to_local_x(project.loop_region.start.to_beats());
                let lx1 = bounds.x + vp.beat_to_local_x(project.loop_region.end.to_beats());
                if lx1 > bounds.x && lx0 < bounds.right() {
                    let x0 = lx0.max(bounds.x);
                    let x1 = lx1.min(bounds.right());
                    cx.rect(x0, bounds.y, x1 - x0, bounds.h, Theme::loop_region_tint());
                    Some((lx0, lx1))
                } else {
                    None
                }
            } else {
                None
            };

            // 4. Clips using OKLab tint recipe (preserved 16px header strip for drag vs. IBeam).
            let lane_bg = Theme::lane();
            let show_header = vp.track_height >= CLIP_HEADER_MIN_TRACK_H;
            for item in &project.clips {
                let Some(track_idx) = project.track_index(item.track_id) else {
                    continue;
                };
                let Some(rect) = visible_clip_rect(item, track_idx, bounds, vp) else {
                    continue;
                };
                let track = &project.tracks[track_idx];
                let raw_hue = color_from_rgb(track.color, 1.0);
                let (x0, y, w, h) = (rect.x, rect.y, rect.w, rect.h);

                let cid = item.id;
                let header_id = clip_header_id(cid);
                let body_id = clip_body_id(cid);
                let left_id = clip_trim_left_id(cid);
                let right_id = clip_trim_right_id(cid);

                let selected = selected_clip == Some(cid);
                let header_hot = cx.is_hovered(header_id) || cx.is_active(header_id);
                let trim_left_hot = cx.is_hovered(left_id) || cx.is_active(left_id);
                let trim_right_hot = cx.is_hovered(right_id) || cx.is_active(right_id);
                let hovered = header_hot
                    || cx.is_hovered(body_id)
                    || cx.is_active(body_id)
                    || trim_left_hot
                    || trim_right_hot;
                let audible = track.is_audible(any_solo);

                // Desaturate muted tracks heavily toward neutral graphite so audible audio leads.
                let hue = if audible {
                    raw_hue
                } else {
                    raw_hue.mix_oklab(Theme::text_tertiary(), 0.88)
                };

                let fill_ratio = if !audible {
                    if selected {
                        0.20
                    } else {
                        0.12
                    }
                } else if selected {
                    0.38
                } else if hovered {
                    0.29
                } else {
                    0.21
                };
                let body_fill = lane_bg.mix_oklab(hue, fill_ratio);

                let border_color = if selected {
                    Theme::clip_selected_border()
                } else if !audible {
                    lane_bg.mix_oklab(hue, 0.26)
                } else if hovered {
                    lane_bg.mix_oklab(hue, 0.56)
                } else {
                    lane_bg.mix_oklab(hue, 0.42)
                };

                let ink = if audible {
                    hue.mix_oklab(Color::WHITE, 0.18)
                } else {
                    Theme::text_secondary().with_alpha(0.55)
                };

                cx.rounded_rect(
                    x0 + 0.5,
                    y,
                    (w - 1.0).max(1.0),
                    h,
                    4.0,
                    body_fill,
                    1.0,
                    border_color,
                );

                // Subtle tinted header strip preserving drag-to-move affordance without a loud block.
                let header_h = if show_header { CLIP_HEADER_H } else { 0.0 };
                if show_header {
                    let header_ratio = if !audible {
                        if selected { 0.28 } else { 0.18 }
                    } else if selected {
                        0.48
                    } else if header_hot {
                        0.40
                    } else if hovered {
                        0.35
                    } else {
                        0.29
                    };
                    let header_fill = lane_bg.mix_oklab(hue, header_ratio);
                    let header_clip_inner =
                        ClipRect::new(x0 + 1.5, y + 1.0, (w - 3.0).max(0.0), CLIP_HEADER_H - 1.0)
                            .intersect(clip);
                    if !header_clip_inner.is_empty() {
                        cx.rounded_rect_clipped(
                            x0 + 1.5,
                            y + 1.0,
                            (w - 3.0).max(0.0),
                            CLIP_HEADER_H + 4.0,
                            3.0,
                            header_fill,
                            0.0,
                            Color::TRANSPARENT,
                            header_clip_inner,
                        );
                        cx.rect(
                            x0 + 1.5,
                            snap_px(y + CLIP_HEADER_H - px1, scale),
                            (w - 3.0).max(0.0),
                            px1,
                            border_color.with_alpha(if selected { 0.35 } else { 0.55 }),
                        );

                        if w > 18.0 {
                            let label = display_clip_name(&item.name);
                            let text_clip =
                                ClipRect::new(x0 + 6.0, y, (w - 10.0).max(0.0), CLIP_HEADER_H)
                                    .intersect(clip);
                            if !text_clip.is_empty() {
                                cx.draw_text_clipped(
                                    x0 + 6.0,
                                    y + 1.5,
                                    label,
                                    10.5,
                                    FontFace::UiMedium,
                                    ink,
                                    text_clip,
                                );
                            }
                        }
                    }
                }

                // Center baseline + GPU mipmap waveform aligned exactly to clip start `x0`
                // while visually clipped inside the 2px inner padding.
                let body_y = y + header_h + 1.0;
                let body_h = (h - header_h - 3.0).max(0.0);
                let center_y = snap_px(body_y + body_h * 0.5, scale);
                cx.rect(
                    x0 + 2.0,
                    center_y,
                    (w - 4.0).max(0.0),
                    px1,
                    ink.with_alpha(if audible { 0.14 } else { 0.08 }),
                );

                if let Some(asset_id) = item.asset_id {
                    if let Some(asset) = project.asset(asset_id) {
                        let wf_clip = ClipRect::new(x0 + 2.0, body_y, (w - 4.0).max(0.0), body_h)
                            .intersect(clip);
                        if !wf_clip.is_empty() {
                            let samples_per_beat =
                                asset.sample_rate as f64 * (60.0 / project.tempo.bpm);
                            let spp_logical = (samples_per_beat / vp.px_per_beat as f64) as f32;
                            cx.draw_waveform(
                                asset_id,
                                Arc::clone(asset),
                                x0,
                                body_y,
                                w,
                                body_h,
                                ink,
                                wf_clip,
                                item.source_offset_samples as f64,
                                spp_logical,
                                item.gain,
                            );
                        }
                    }
                }

                // Hover trim handles: show 4px ink bars at both edges on clip hover; brighten active edge.
                if hovered && w > 12.0 {
                    let left_col = if trim_left_hot {
                        Theme::text_primary()
                    } else {
                        ink.with_alpha(0.55)
                    };
                    let right_col = if trim_right_hot {
                        Theme::text_primary()
                    } else {
                        ink.with_alpha(0.55)
                    };
                    cx.rect(x0 + 1.0, y + 1.0, 3.0, (h - 2.0).max(0.0), left_col);
                    cx.rect(x0 + w - 4.0, y + 1.0, 3.0, (h - 2.0).max(0.0), right_col);
                }
            }

            // 4b. Active loop 1px side borders over lanes.
            if let Some((lx0, lx1)) = loop_span {
                cx.rect(
                    snap_px(lx0, scale),
                    bounds.y,
                    px1,
                    bounds.h,
                    Theme::loop_boundary(),
                );
                cx.rect(
                    snap_px(lx1, scale),
                    bounds.y,
                    px1,
                    bounds.h,
                    Theme::loop_boundary(),
                );
            }

            // 5. Stationary insert marker + live playhead line (always on top of clips & waveforms).
            if insert_marker != playhead {
                let marker_x = snap_px(
                    bounds.x + vp.beat_to_local_x(insert_marker.to_beats()),
                    scale,
                );
                cx.rect(
                    marker_x,
                    bounds.y,
                    px1.max(1.0),
                    bounds.h,
                    Theme::insert_marker(),
                );
            }

            let playhead_x = snap_px(bounds.x + vp.beat_to_local_x(playhead.to_beats()), scale);
            cx.rect(
                playhead_x,
                bounds.y,
                px1.max(1.5),
                bounds.h,
                Theme::playhead(),
            );
        },
    )
}

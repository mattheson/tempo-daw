use tempo_model::{Command, MIN_CLIP_LENGTH, Tick};

use crate::app::{AppState, LoopDrag, LoopDragKind};
use crate::arrangement::snap_px;
use crate::arrangement::theme::Theme;
use crate::quad::Color;
use crate::ui::{CursorHint, Element, ElementId, Rect, canvas};
use crate::viewport::{GridLevels, Viewport};

const LOOP_BRACE_TOP: f32 = 2.0;
const LOOP_BRACE_H: f32 = 10.0;
const LOOP_HANDLE_W: f32 = 8.0;

fn ruler_id() -> ElementId {
    ElementId::new("arrangement_ruler")
}

fn loop_body_id() -> ElementId {
    ElementId::new("arrangement_loop_body")
}

fn loop_left_id() -> ElementId {
    ElementId::new("arrangement_loop_left")
}

fn loop_right_id() -> ElementId {
    ElementId::new("arrangement_loop_right")
}

/// Top beat/bar ruler with draggable loop brace and playhead scrubbing.
pub(crate) fn ruler_canvas<'a>(app: &'a AppState) -> impl Element<AppState> + 'a {
    let project = app.project();
    let vp = &app.viewport;
    let playhead = app.playhead();
    let insert_marker = app.insert_marker();
    canvas(
        move |bounds, cx| {
            let id = ruler_id();
            let ruler_origin_x = bounds.x;
            cx.insert_hitbox(id, bounds);
            cx.set_cursor(id, CursorHint::Pointer);
            cx.on_mouse_down(id, |ev, app: &mut AppState| {
                let beat = app.viewport.x_to_beat(ev.x, ev.bounds.x);
                let bypass_snap = ev.modifiers.super_key || ev.modifiers.ctrl;
                let tick = app.viewport.snap_tick(beat, bypass_snap);
                app.seek_ruler(tick);
            });
            cx.on_drag(id, |ev, app: &mut AppState| {
                let beat = app.viewport.x_to_beat(ev.x, ev.bounds.x);
                let bypass_snap = ev.modifiers.super_key || ev.modifiers.ctrl;
                let tick = app.viewport.snap_tick(beat, bypass_snap);
                app.seek_ruler(tick);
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
                    app.viewport.pan_horizontal(dx);
                }
            });
            cx.on_pinch(id, |ev, app: &mut AppState| {
                let factor = (1.0 + ev.delta * 1.4).clamp(0.7, 1.4);
                app.viewport.zoom_at(ev.x, ev.bounds.x, factor);
            });

            // Loop brace hitboxes sit along the top band of the ruler above the bar ticks.
            let lx0 = bounds.x + vp.beat_to_local_x(project.loop_region.start.to_beats());
            let lx1 = bounds.x + vp.beat_to_local_x(project.loop_region.end.to_beats());
            let lw = (lx1 - lx0).max(8.0);
            let brace_y = bounds.y + LOOP_BRACE_TOP;

            if lx1 >= bounds.x && lx0 <= bounds.right() {
                let body_id = loop_body_id();
                cx.insert_hitbox(body_id, Rect::new(lx0, brace_y, lw, LOOP_BRACE_H));
                cx.set_cursor(body_id, CursorHint::Pointer);
                cx.on_mouse_down(body_id, move |ev, app: &mut AppState| {
                    let lr = &app.project().loop_region;
                    let grab_beat = app.viewport.x_to_beat(ev.x, ruler_origin_x);
                    let orig_start = lr.start;
                    let orig_end = lr.end;
                    app.begin_undo_gesture();
                    app.set_loop_drag(LoopDrag {
                        grab_beat,
                        kind: LoopDragKind::Move {
                            orig_start,
                            orig_end,
                        },
                    });
                });
                cx.on_drag(body_id, move |ev, app: &mut AppState| {
                    let Some(drag) = app.loop_drag() else {
                        return;
                    };
                    let LoopDragKind::Move {
                        orig_start,
                        orig_end,
                    } = drag.kind
                    else {
                        return;
                    };
                    let len = orig_end - orig_start;
                    let delta_beats = app.viewport.x_to_beat(ev.x, ruler_origin_x) - drag.grab_beat;
                    let bypass_snap = ev.modifiers.super_key || ev.modifiers.ctrl;
                    let new_start = app
                        .viewport
                        .snap_tick(orig_start.to_beats() + delta_beats, bypass_snap);
                    app.apply(Command::SetLoopRegion {
                        start: new_start,
                        end: new_start + len,
                        enabled: None,
                    });
                });
                cx.on_click(body_id, |app: &mut AppState| {
                    app.toggle_loop();
                });

                let handle_w = (lw * 0.25).min(LOOP_HANDLE_W).max(3.0);
                let left_id = loop_left_id();
                cx.insert_hitbox(left_id, Rect::new(lx0, brace_y, handle_w, LOOP_BRACE_H));
                cx.set_cursor(left_id, CursorHint::EwResize);
                cx.on_mouse_down(left_id, move |ev, app: &mut AppState| {
                    let lr = &app.project().loop_region;
                    let grab_beat = app.viewport.x_to_beat(ev.x, ruler_origin_x);
                    let orig_start = lr.start;
                    let orig_end = lr.end;
                    app.begin_undo_gesture();
                    app.set_loop_drag(LoopDrag {
                        grab_beat,
                        kind: LoopDragKind::ResizeLeft {
                            orig_start,
                            orig_end,
                        },
                    });
                });
                cx.on_drag(left_id, move |ev, app: &mut AppState| {
                    let Some(drag) = app.loop_drag() else {
                        return;
                    };
                    let LoopDragKind::ResizeLeft {
                        orig_start,
                        orig_end,
                    } = drag.kind
                    else {
                        return;
                    };
                    let delta_beats = app.viewport.x_to_beat(ev.x, ruler_origin_x) - drag.grab_beat;
                    let bypass_snap = ev.modifiers.super_key || ev.modifiers.ctrl;
                    let raw_start = app
                        .viewport
                        .snap_tick(orig_start.to_beats() + delta_beats, bypass_snap);
                    let max_start = (orig_end - MIN_CLIP_LENGTH).max(Tick::ZERO);
                    let new_start = raw_start.min(max_start);
                    app.apply(Command::SetLoopRegion {
                        start: new_start,
                        end: orig_end,
                        enabled: None,
                    });
                });

                let right_id = loop_right_id();
                cx.insert_hitbox(
                    right_id,
                    Rect::new(lx0 + lw - handle_w, brace_y, handle_w, LOOP_BRACE_H),
                );
                cx.set_cursor(right_id, CursorHint::EwResize);
                cx.on_mouse_down(right_id, move |ev, app: &mut AppState| {
                    let lr = &app.project().loop_region;
                    let grab_beat = app.viewport.x_to_beat(ev.x, ruler_origin_x);
                    let orig_start = lr.start;
                    let orig_end = lr.end;
                    app.begin_undo_gesture();
                    app.set_loop_drag(LoopDrag {
                        grab_beat,
                        kind: LoopDragKind::ResizeRight {
                            orig_start,
                            orig_end,
                        },
                    });
                });
                cx.on_drag(right_id, move |ev, app: &mut AppState| {
                    let Some(drag) = app.loop_drag() else {
                        return;
                    };
                    let LoopDragKind::ResizeRight {
                        orig_start,
                        orig_end,
                    } = drag.kind
                    else {
                        return;
                    };
                    let delta_beats = app.viewport.x_to_beat(ev.x, ruler_origin_x) - drag.grab_beat;
                    let bypass_snap = ev.modifiers.super_key || ev.modifiers.ctrl;
                    let raw_end = app
                        .viewport
                        .snap_tick(orig_end.to_beats() + delta_beats, bypass_snap);
                    let new_end = raw_end.max(orig_start + MIN_CLIP_LENGTH);
                    app.apply(Command::SetLoopRegion {
                        start: orig_start,
                        end: new_end,
                        enabled: None,
                    });
                });
            }
        },
        move |bounds, cx| {
            let scale = cx.scale_factor;
            let px1 = 1.0 / scale;

            cx.rect(bounds.x, bounds.y, bounds.w, bounds.h, Theme::ruler_bg());

            // Subtle loop-lane background strip along the top of the ruler.
            cx.rect(
                bounds.x,
                bounds.y,
                bounds.w,
                LOOP_BRACE_TOP + LOOP_BRACE_H + 2.0,
                Color::srgb(22, 25, 31, 1.0),
            );

            // Loop brace.
            let lr = &project.loop_region;
            let lx0 = bounds.x + vp.beat_to_local_x(lr.start.to_beats());
            let lx1 = bounds.x + vp.beat_to_local_x(lr.end.to_beats());
            let lw = (lx1 - lx0).max(8.0);
            let brace_y = bounds.y + LOOP_BRACE_TOP;

            if lx1 >= bounds.x && lx0 <= bounds.right() {
                let body_hot = cx.is_hovered(loop_body_id()) || cx.is_active(loop_body_id());
                let left_hot = cx.is_hovered(loop_left_id()) || cx.is_active(loop_left_id());
                let right_hot = cx.is_hovered(loop_right_id()) || cx.is_active(loop_right_id());
                let any_hot = body_hot || left_hot || right_hot;

                let fill = match (lr.enabled, any_hot) {
                    (true, true) => Theme::loop_active_hover(),
                    (true, false) => Theme::loop_active(),
                    (false, true) => Theme::loop_inactive_hover(),
                    (false, false) => Theme::loop_inactive(),
                };
                cx.rounded_rect(lx0, brace_y, lw, LOOP_BRACE_H, 3.0, fill, 0.0, Color::TRANSPARENT);

                let cap_col = if left_hot {
                    Theme::clip_selected_border()
                } else if lr.enabled {
                    Color::srgb(255, 224, 150, 0.95)
                } else {
                    Color::srgb(156, 166, 186, 0.7)
                };
                cx.rounded_rect(lx0, brace_y, 3.0, LOOP_BRACE_H, 2.0, cap_col, 0.0, Color::TRANSPARENT);

                let rcap_col = if right_hot {
                    Theme::clip_selected_border()
                } else if lr.enabled {
                    Color::srgb(255, 224, 150, 0.95)
                } else {
                    Color::srgb(156, 166, 186, 0.7)
                };
                cx.rounded_rect(
                    lx0 + lw - 3.0,
                    brace_y,
                    3.0,
                    LOOP_BRACE_H,
                    2.0,
                    rcap_col,
                    0.0,
                    Color::TRANSPARENT,
                );
            }

            let (vis_start, vis_end) = vp.visible_beats(bounds.w);
            let grid = GridLevels::for_zoom(vp.px_per_beat);

            // Beat ticks.
            if let Some((beat_step, alpha)) = grid.beat_step {
                let col = Color::srgb(110, 118, 136, 0.65 * alpha);
                let start_i = (vis_start / beat_step).floor() as i64;
                let end_i = (vis_end / beat_step).ceil() as i64;
                for i in start_i..=end_i {
                    let x = snap_px(bounds.x + vp.beat_to_local_x(i as f64 * beat_step), scale);
                    cx.rect(x, bounds.bottom() - 6.0, px1, 6.0, col);
                }
            }

            // Major bar ticks + bar numbers (1-indexed).
            let start_bar = (vis_start / grid.major_step).floor() as i64;
            let end_bar = (vis_end / grid.major_step).ceil() as i64;
            for i in start_bar..=end_bar {
                let beat = i as f64 * grid.major_step;
                let x = snap_px(bounds.x + vp.beat_to_local_x(beat), scale);
                cx.rect(
                    x,
                    bounds.bottom() - 14.0,
                    px1,
                    14.0,
                    Color::srgb(156, 166, 186, 0.85),
                );
                if i >= 0 {
                    let bar_num = (beat / Viewport::BEATS_PER_BAR).round() as i64 + 1;
                    cx.draw_text(
                        x + 4.0,
                        bounds.y + LOOP_BRACE_TOP + LOOP_BRACE_H + 3.0,
                        &bar_num.to_string(),
                        10.5,
                        Theme::ruler_label(),
                    );
                }
            }

            // Stationary insert marker cap on the ruler (visible alongside moving playhead).
            if insert_marker != playhead {
                let marker_x = snap_px(
                    bounds.x + vp.beat_to_local_x(insert_marker.to_beats()),
                    scale,
                );
                cx.rounded_rect(
                    marker_x - 3.5,
                    bounds.bottom() - 8.0,
                    7.0,
                    8.0,
                    2.0,
                    Theme::insert_marker(),
                    0.0,
                    Color::TRANSPARENT,
                );
            }

            // Playhead cap on the ruler.
            let playhead_x = snap_px(bounds.x + vp.beat_to_local_x(playhead.to_beats()), scale);
            cx.rounded_rect(
                playhead_x - 5.0,
                bounds.bottom() - 10.0,
                11.0,
                10.0,
                3.0,
                Theme::playhead(),
                0.0,
                Color::TRANSPARENT,
            );
        },
    )
}

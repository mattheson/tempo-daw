//! Top beat/bar ruler canvas with playhead scrubbing, draggable loop brace, and insert-marker notch.

use tempo_core::{Command, MIN_CLIP_LENGTH, Project, Tick};

use crate::app::{AppState, LoopDrag, LoopDragKind, SessionKind};
use crate::arrangement::{for_each_grid_line, snap_px, zoom_from_pinch, zoom_from_scroll};
use crate::arrangement::theme::Theme;
use crate::quad::Direction;
use crate::ui::{CursorHint, Element, ElementId, FontFace, PaintCx, PrepaintCx, Rect, canvas};
use crate::viewport::{GridLevels, Viewport};

const LOOP_STRIP_H: f32 = 4.0;
const LOOP_HOOK_W: f32 = 2.0;
const LOOP_HOOK_H: f32 = 11.0;
const LOOP_BODY_HIT_H: f32 = 10.0;
const LOOP_HANDLE_HIT_W: f32 = 8.0;
const LOOP_HANDLE_HIT_H: f32 = 13.0;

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

/// Build the interactive beat/bar ruler [`Element`] (playhead scrub, pan/zoom, loop brace, and cursor flags).
pub(crate) fn ruler_canvas<'a>(app: &'a AppState) -> impl Element<AppState> + 'a {
    let project = app.project();
    let vp = &app.viewport;
    let playhead = app.playhead();
    let insert_marker = app.insert_marker();

    canvas(
        move |bounds, cx| {
            prepaint_ruler_bg(bounds, cx);
            prepaint_loop_brace(bounds, project, vp, cx);
        },
        move |bounds, cx| {
            paint_ruler_grid(bounds, vp, cx);
            paint_loop_brace(bounds, project, vp, cx);
            paint_ruler_cursors(bounds, vp, playhead, insert_marker, cx);
        },
    )
}

fn prepaint_ruler_bg(bounds: Rect, cx: &mut PrepaintCx<AppState>) {
    let id = ruler_id();
    cx.insert_hitbox(id, bounds);
    cx.set_cursor(id, CursorHint::Pointer);
    cx.on_mouse_down(id, |ev, app: &mut AppState| {
        let beat = app.viewport.x_to_beat(ev.x, ev.bounds.x);
        let tick = app.viewport.snap_tick(beat, ev.modifiers.command());
        app.seek_ruler(tick);
    });
    cx.on_drag(id, |ev, app: &mut AppState| {
        let beat = app.viewport.x_to_beat(ev.x, ev.bounds.x);
        let tick = app.viewport.snap_tick(beat, ev.modifiers.command());
        app.seek_ruler(tick);
    });
    cx.on_scroll(id, |ev, app: &mut AppState| {
        if ev.zoom_mod {
            zoom_from_scroll(&mut app.viewport, ev.x, ev.bounds.x, ev.dy);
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
        zoom_from_pinch(&mut app.viewport, ev.x, ev.bounds.x, ev.delta);
    });
}

fn register_loop_handle(
    id: ElementId,
    rect: Rect,
    cursor: CursorHint,
    ruler_origin_x: f32,
    kind: LoopDragKind,
    cx: &mut PrepaintCx<AppState>,
) {
    cx.insert_hitbox(id, rect);
    cx.set_cursor(id, cursor);
    cx.on_mouse_down(id, move |ev, app: &mut AppState| {
        let lr = &app.project().loop_region;
        let grab_beat = app.viewport.x_to_beat(ev.x, ruler_origin_x);
        app.begin_session(SessionKind::Loop(LoopDrag {
            grab_beat,
            orig_start: lr.start,
            orig_end: lr.end,
            kind,
        }));
    });
    cx.on_drag(id, move |ev, app: &mut AppState| {
        let Some(drag) = app.loop_drag() else {
            return;
        };
        let delta_beats = app.viewport.x_to_beat(ev.x, ruler_origin_x) - drag.grab_beat;
        let bypass_snap = ev.modifiers.command();
        let (start, end) = match drag.kind {
            LoopDragKind::Move => {
                let len = drag.orig_end - drag.orig_start;
                let new_start = app
                    .viewport
                    .snap_tick(drag.orig_start.to_beats() + delta_beats, bypass_snap);
                (new_start, new_start + len)
            }
            LoopDragKind::ResizeLeft => {
                let raw_start = app
                    .viewport
                    .snap_tick(drag.orig_start.to_beats() + delta_beats, bypass_snap);
                let max_start = (drag.orig_end - MIN_CLIP_LENGTH).max(Tick::ZERO);
                (raw_start.min(max_start), drag.orig_end)
            }
            LoopDragKind::ResizeRight => {
                let raw_end = app
                    .viewport
                    .snap_tick(drag.orig_end.to_beats() + delta_beats, bypass_snap);
                (drag.orig_start, raw_end.max(drag.orig_start + MIN_CLIP_LENGTH))
            }
        };
        app.apply_session_command(Command::SetLoopRegion {
            start,
            end,
            enabled: None,
        });
    });
}

fn prepaint_loop_brace(
    bounds: Rect,
    project: &Project,
    vp: &Viewport,
    cx: &mut PrepaintCx<AppState>,
) {
    let ruler_origin_x = bounds.x;
    let lx0 = vp.beat_to_x(project.loop_region.start.to_beats(), bounds.x);
    let lx1 = vp.beat_to_x(project.loop_region.end.to_beats(), bounds.x);
    let lw = (lx1 - lx0).max(8.0);
    if lx0 + lw < bounds.x || lx0 > bounds.right() {
        return;
    }

    // Dragging the loop brace adjusts bounds without toggling loop enabled state.
    register_loop_handle(
        loop_body_id(),
        Rect::new(lx0, bounds.y, lw, LOOP_BODY_HIT_H),
        CursorHint::Pointer,
        ruler_origin_x,
        LoopDragKind::Move,
        cx,
    );

    // Register edge handles after the body so reverse paint-order hit-testing gives edge resize
    // priority, scaling handle width down on narrow loops to keep the body draggable.
    let handle_w = (lw * 0.25).min(LOOP_HANDLE_HIT_W).max(4.0);
    register_loop_handle(
        loop_left_id(),
        Rect::new(lx0 - handle_w * 0.5, bounds.y, handle_w, LOOP_HANDLE_HIT_H),
        CursorHint::EwResize,
        ruler_origin_x,
        LoopDragKind::ResizeLeft,
        cx,
    );
    register_loop_handle(
        loop_right_id(),
        Rect::new(
            lx0 + lw - handle_w * 0.5,
            bounds.y,
            handle_w,
            LOOP_HANDLE_HIT_H,
        ),
        CursorHint::EwResize,
        ruler_origin_x,
        LoopDragKind::ResizeRight,
        cx,
    );
}

fn paint_ruler_grid(bounds: Rect, vp: &Viewport, cx: &mut PaintCx) {
    let scale = cx.scale_factor;
    let px1 = 1.0 / scale;

    cx.rect(bounds.x, bounds.y, bounds.w, bounds.h, Theme::panel());

    let (vis_start, vis_end) = vp.visible_beats(bounds.w);
    let grid = GridLevels::for_zoom(vp.px_per_beat);

    // Skip major bar lines so beat ticks don't alpha-stack over bar dividers.
    if let Some((beat_step, alpha)) = grid.beat_step {
        let col = Theme::line2().with_alpha(Theme::line2().a * alpha);
        for_each_grid_line(vis_start, vis_end, beat_step, Some(grid.major_step), |_, beat| {
            let x = snap_px(vp.beat_to_x(beat, bounds.x), scale);
            cx.rect(x, bounds.bottom() - 5.0, px1, 5.0, col);
        });
    }

    for_each_grid_line(vis_start, vis_end, grid.major_step, None, |i, beat| {
        let x = snap_px(vp.beat_to_x(beat, bounds.x), scale);
        cx.rect(x, bounds.y, px1, bounds.h, Theme::line3());
        if i >= 0 {
            let bar_num = (beat / Viewport::BEATS_PER_BAR).round() as i64 + 1;
            cx.draw_text(
                x + 6.0,
                bounds.y + 7.0,
                &bar_num.to_string(),
                10.5,
                FontFace::MonoRegular,
                Theme::text_secondary(),
            );
        }
    });
}

fn paint_loop_brace(bounds: Rect, project: &Project, vp: &Viewport, cx: &mut PaintCx) {
    let lr = &project.loop_region;
    let lx0 = vp.beat_to_x(lr.start.to_beats(), bounds.x);
    let lx1 = vp.beat_to_x(lr.end.to_beats(), bounds.x);
    let lw = (lx1 - lx0).max(8.0);
    if lx0 + lw < bounds.x || lx0 > bounds.right() {
        return;
    }

    let body_hot = cx.is_hovered(loop_body_id()) || cx.is_active(loop_body_id());
    let left_hot = cx.is_hovered(loop_left_id()) || cx.is_active(loop_left_id());
    let right_hot = cx.is_hovered(loop_right_id()) || cx.is_active(loop_right_id());
    let any_hot = body_hot || left_hot || right_hot;

    let bar_color = match (lr.enabled, any_hot) {
        (true, true) => Theme::hover_tint(Theme::accent()),
        (true, false) => Theme::accent(),
        (false, true) => Theme::text_tertiary(),
        (false, false) => Theme::text_disabled(),
    };
    let left_color = if left_hot {
        Theme::text_primary()
    } else {
        bar_color
    };
    let right_color = if right_hot {
        Theme::text_primary()
    } else {
        bar_color
    };

    cx.rect(lx0, bounds.y, lw, LOOP_STRIP_H, bar_color);
    cx.fill_rounded_rect(lx0, bounds.y, LOOP_HOOK_W, LOOP_HOOK_H, 1.0, left_color);
    cx.fill_rounded_rect(
        lx0 + lw - LOOP_HOOK_W,
        bounds.y,
        LOOP_HOOK_W,
        LOOP_HOOK_H,
        1.0,
        right_color,
    );
}

fn paint_ruler_cursors(
    bounds: Rect,
    vp: &Viewport,
    playhead: Tick,
    insert_marker: Tick,
    cx: &mut PaintCx,
) {
    let scale = cx.scale_factor;

    if insert_marker != playhead {
        let marker_x = snap_px(vp.beat_to_x(insert_marker.to_beats(), bounds.x), scale);
        cx.triangle(
            marker_x - 3.0,
            bounds.bottom() - 5.0,
            7.0,
            5.0,
            Direction::Down,
            Theme::insert_marker(),
        );
    }

    // Overlap the rectangular cap and downward triangle by 0.5 pt to prevent seam cracks on fractional scales.
    let playhead_x = snap_px(vp.beat_to_x(playhead.to_beats(), bounds.x), scale);
    let flag_x = playhead_x - 4.75;
    let flag_top = bounds.bottom() - 13.0;
    let rect_h = 7.5;
    let tri_h = 5.5;
    cx.rect(flag_x, flag_top, 11.0, rect_h + 0.5, Theme::accent());
    cx.triangle(
        flag_x,
        flag_top + rect_h,
        11.0,
        tri_h,
        Direction::Down,
        Theme::accent(),
    );
}

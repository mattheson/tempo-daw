use tempo_model::{Project, Tick};

use crate::app::AppState;
use crate::arrangement::clip::{paint_clip, prepaint_clip, visible_clip_rect};
use crate::arrangement::theme::Theme;
use crate::arrangement::{snap_px, timeline_id, zoom_from_pinch, zoom_from_scroll};
use crate::ui::{CursorHint, Element, PaintCx, PrepaintCx, Rect, canvas};
use crate::viewport::{GridLevels, Viewport};

/// Timeline canvas: track lanes, adaptive beat grid, interactive clip editing, and pan/zoom.
pub(crate) fn timeline_canvas<'a>(app: &'a AppState) -> impl Element<AppState> + 'a {
    let project = app.project();
    let assets = app.assets();
    let vp = &app.viewport;
    let selected_clip = app.selected_clip;
    let active_drag_clip = app.clip_drag().map(|d| d.clip_id);
    let playhead = app.playhead();
    let insert_marker = app.insert_marker();

    canvas(
        move |bounds, cx| {
            prepaint_background(bounds, cx);
            // Prepaint selected clip last so it wins hit-testing when clips overlap.
            for item in project.clips.iter().filter(|c| selected_clip != Some(c.id)) {
                let Some(track_idx) = project.track_index(item.track_id) else {
                    continue;
                };
                if let Some(rect) = visible_clip_rect(item, track_idx, bounds, vp) {
                    prepaint_clip(item.id, rect, bounds, vp.track_height, cx);
                }
            }
            if let Some(item) = selected_clip.and_then(|id| project.clip(id)) {
                if let Some(track_idx) = project.track_index(item.track_id) {
                    if let Some(rect) = visible_clip_rect(item, track_idx, bounds, vp) {
                        prepaint_clip(item.id, rect, bounds, vp.track_height, cx);
                    }
                }
            }
        },
        move |bounds, cx| {
            let outer_clip = cx.current_clip();
            let any_solo = project.any_solo();

            paint_lanes_and_grid(bounds, project, vp, cx);
            let loop_span = paint_loop_tint(bounds, project, vp, cx);

            // Paint selected clip last so dragged/selected clips never duck beneath other clips.
            for item in project.clips.iter().filter(|c| selected_clip != Some(c.id)) {
                let Some(track_idx) = project.track_index(item.track_id) else {
                    continue;
                };
                if let Some(rect) = visible_clip_rect(item, track_idx, bounds, vp) {
                    let track = &project.tracks[track_idx];
                    paint_clip(
                        item,
                        track,
                        rect,
                        project,
                        assets,
                        vp,
                        false,
                        active_drag_clip,
                        track.is_audible(any_solo),
                        outer_clip,
                        cx,
                    );
                }
            }
            if let Some(item) = selected_clip.and_then(|id| project.clip(id)) {
                if let Some(track_idx) = project.track_index(item.track_id) {
                    if let Some(rect) = visible_clip_rect(item, track_idx, bounds, vp) {
                        let track = &project.tracks[track_idx];
                        paint_clip(
                            item,
                            track,
                            rect,
                            project,
                            assets,
                            vp,
                            true,
                            active_drag_clip,
                            track.is_audible(any_solo),
                            outer_clip,
                            cx,
                        );
                    }
                }
            }

            paint_cursors(bounds, vp, loop_span, playhead, insert_marker, cx);
        },
    )
}

fn prepaint_background(bounds: Rect, cx: &mut PrepaintCx<AppState>) {
    let bg_id = timeline_id();
    let timeline_origin_x = bounds.x;
    cx.insert_hitbox(bg_id, bounds);
    cx.set_cursor(bg_id, CursorHint::IBeam);
    cx.on_mouse_down(bg_id, move |ev, app: &mut AppState| {
        app.selected_clip = None;
        app.clear_clip_drag();
        let beat = app.viewport.x_to_beat(ev.x, timeline_origin_x);
        let bypass_snap = ev.modifiers.command();
        let tick = app.viewport.snap_tick(beat, bypass_snap);
        app.place_insert_marker(tick);
    });
    cx.on_scroll(bg_id, |ev, app: &mut AppState| {
        if ev.zoom_mod {
            zoom_from_scroll(&mut app.viewport, ev.x, ev.bounds.x, ev.dy);
        } else if ev.shift && ev.dx.abs() < 0.01 {
            let count = app.project().tracks.len();
            app.viewport.pan(ev.dy, 0.0, count, ev.bounds.h);
        } else {
            let count = app.project().tracks.len();
            app.viewport.pan(ev.dx, ev.dy, count, ev.bounds.h);
        }
    });
    cx.on_pinch(bg_id, |ev, app: &mut AppState| {
        zoom_from_pinch(&mut app.viewport, ev.x, ev.bounds.x, ev.delta);
    });
    cx.on_middle_drag(bg_id, |ev, app: &mut AppState| {
        let count = app.project().tracks.len();
        app.viewport.pan(ev.dx, ev.dy, count, ev.bounds.h);
    });
}

fn paint_lanes_and_grid(bounds: Rect, project: &Project, vp: &Viewport, cx: &mut PaintCx) {
    let scale = cx.scale_factor;
    let px1 = 1.0 / scale;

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

    let (vis_start, vis_end) = vp.visible_beats(bounds.w);
    let grid = GridLevels::for_zoom(vp.px_per_beat);

    if let Some((sub_step, alpha)) = grid.sub_step {
        let col = Theme::grid_sub().with_alpha(Theme::grid_sub().a * alpha);
        let parent_step = grid.beat_step.map_or(grid.major_step, |(b, _)| b);
        let parent_ratio = (parent_step / sub_step).round() as i64;
        let start_i = (vis_start / sub_step).floor() as i64;
        let end_i = (vis_end / sub_step).ceil() as i64;
        for i in start_i..=end_i {
            if parent_ratio > 0 && i.rem_euclid(parent_ratio) == 0 {
                continue;
            }
            let x = snap_px(vp.beat_to_x(i as f64 * sub_step, bounds.x), scale);
            cx.rect(x, bounds.y, px1, bounds.h, col);
        }
    }

    if let Some((beat_step, alpha)) = grid.beat_step {
        let col = Theme::grid_beat().with_alpha(Theme::grid_beat().a * alpha);
        let major_ratio = (grid.major_step / beat_step).round() as i64;
        let start_i = (vis_start / beat_step).floor() as i64;
        let end_i = (vis_end / beat_step).ceil() as i64;
        for i in start_i..=end_i {
            if major_ratio > 0 && i.rem_euclid(major_ratio) == 0 {
                continue;
            }
            let x = snap_px(vp.beat_to_x(i as f64 * beat_step, bounds.x), scale);
            cx.rect(x, bounds.y, px1, bounds.h, col);
        }
    }

    let start_bar = (vis_start / grid.major_step).floor() as i64;
    let end_bar = (vis_end / grid.major_step).ceil() as i64;
    for i in start_bar..=end_bar {
        let x = snap_px(vp.beat_to_x(i as f64 * grid.major_step, bounds.x), scale);
        cx.rect(x, bounds.y, px1, bounds.h, Theme::grid_major());
    }
}

fn paint_loop_tint(
    bounds: Rect,
    project: &Project,
    vp: &Viewport,
    cx: &mut PaintCx,
) -> Option<(f32, f32)> {
    if !project.loop_region.enabled || project.loop_region.end <= project.loop_region.start {
        return None;
    }
    let lx0 = vp.beat_to_x(project.loop_region.start.to_beats(), bounds.x);
    let lx1 = vp.beat_to_x(project.loop_region.end.to_beats(), bounds.x);
    if lx1 <= bounds.x || lx0 >= bounds.right() {
        return None;
    }
    let x0 = lx0.max(bounds.x);
    let x1 = lx1.min(bounds.right());
    cx.rect(x0, bounds.y, x1 - x0, bounds.h, Theme::loop_region_tint());
    Some((lx0, lx1))
}

fn paint_cursors(
    bounds: Rect,
    vp: &Viewport,
    loop_span: Option<(f32, f32)>,
    playhead: Tick,
    insert_marker: Tick,
    cx: &mut PaintCx,
) {
    let scale = cx.scale_factor;
    let px1 = 1.0 / scale;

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

    if insert_marker != playhead {
        let marker_x = snap_px(vp.beat_to_x(insert_marker.to_beats(), bounds.x), scale);
        cx.rect(marker_x, bounds.y, 1.0, bounds.h, Theme::insert_marker());
    }

    let playhead_x = snap_px(vp.beat_to_x(playhead.to_beats(), bounds.x), scale);
    cx.rect(playhead_x, bounds.y, 1.5, bounds.h, Theme::playhead());
}

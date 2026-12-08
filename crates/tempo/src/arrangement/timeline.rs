//! Arrangement timeline canvas: track lanes, adaptive beat grid, clip layering, and cursors.

use tempo_core::{AudioClip, ClipId, Project, Tick};

use crate::app::AppState;
use crate::arrangement::clip::{
    ClipPaintCx, paint_clip, paint_import_overlay, prepaint_clip, visible_clip_rect,
};
use crate::arrangement::theme::Theme;
use crate::arrangement::{for_each_grid_line, snap_px, timeline_id, zoom_from_pinch, zoom_from_scroll};
use crate::ui::{CursorHint, Element, PaintCx, PrepaintCx, Rect, canvas};
use crate::viewport::{GridLevels, Viewport};

/// Yield `(clip, track_index, is_selected)` with the selected clip last so it paints on top and wins reverse-order hit-testing.
fn clips_selected_last<'a>(
    project: &'a Project,
    selected_clip: Option<ClipId>,
) -> impl Iterator<Item = (&'a AudioClip, usize, bool)> + 'a {
    let unselected = project
        .clips
        .iter()
        .filter(move |c| selected_clip != Some(c.id))
        .filter_map(|c| project.track_index(c.track_id).map(|ti| (c, ti, false)));
    let selected = selected_clip
        .and_then(|id| project.clip(id))
        .and_then(|c| project.track_index(c.track_id).map(|ti| (c, ti, true)))
        .into_iter();
    unselected.chain(selected)
}

/// Build the timeline [`Element`]: track lanes, adaptive grid, interactive clips, import overlays, and pan/zoom.
pub(crate) fn timeline_canvas<'a>(app: &'a AppState) -> impl Element<AppState> + 'a {
    let project = app.project();
    let assets = app.assets();
    let vp = &app.viewport;
    let selected_clip = app.selected_clip;
    let active_drag_clip = app.clip_drag().map(|d| d.clip_id);
    let playhead = app.playhead();
    let insert_marker = app.insert_marker();
    let import_overlays = app.import_overlays();

    canvas(
        move |bounds, cx| {
            prepaint_background(bounds, cx);
            for (item, track_idx, _) in clips_selected_last(project, selected_clip) {
                if let Some(rect) = visible_clip_rect(item, track_idx, bounds, vp) {
                    prepaint_clip(item.id, rect, bounds, vp.track_height, cx);
                }
            }
        },
        move |bounds, cx| {
            let clip_ctx = ClipPaintCx {
                project,
                assets,
                vp,
                active_drag_clip,
                any_solo: project.any_solo(),
                outer_clip: cx.current_clip(),
            };

            paint_lanes_and_grid(bounds, project, vp, cx);
            let loop_span = paint_loop_tint(bounds, project, vp, cx);

            for (item, track_idx, selected) in clips_selected_last(project, selected_clip) {
                if let Some(rect) = visible_clip_rect(item, track_idx, bounds, vp) {
                    paint_clip(
                        item,
                        &project.tracks[track_idx],
                        rect,
                        selected,
                        &clip_ctx,
                        cx,
                    );
                }
            }

            for overlay in &import_overlays {
                paint_import_overlay(overlay, bounds, &clip_ctx, cx);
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
        app.commit_session();
        let beat = app.viewport.x_to_beat(ev.x, timeline_origin_x);
        let bypass_snap = ev.modifiers.command();
        let tick = app.viewport.snap_tick(beat, bypass_snap);
        app.place_insert_marker(tick);
    });
    cx.on_scroll(bg_id, |ev, app: &mut AppState| {
        if ev.zoom_mod {
            zoom_from_scroll(&mut app.viewport, ev.x, ev.bounds.x, ev.dy);
        } else if ev.shift && ev.dx.abs() < 0.01 {
            // Map Shift + vertical mouse wheel to horizontal pan when no native dx is reported.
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
            Theme::line(),
        );
    }

    let (vis_start, vis_end) = vp.visible_beats(bounds.w);
    let grid = GridLevels::for_zoom(vp.px_per_beat);

    if let Some((sub_step, alpha)) = grid.sub_step {
        let col = Theme::grid_sub().with_alpha(Theme::grid_sub().a * alpha);
        let parent_step = grid.beat_step.map_or(grid.major_step, |(b, _)| b);
        for_each_grid_line(vis_start, vis_end, sub_step, Some(parent_step), |_, beat| {
            let x = snap_px(vp.beat_to_x(beat, bounds.x), scale);
            cx.rect(x, bounds.y, px1, bounds.h, col);
        });
    }

    if let Some((beat_step, alpha)) = grid.beat_step {
        let col = Theme::line().with_alpha(Theme::line().a * alpha);
        for_each_grid_line(vis_start, vis_end, beat_step, Some(grid.major_step), |_, beat| {
            let x = snap_px(vp.beat_to_x(beat, bounds.x), scale);
            cx.rect(x, bounds.y, px1, bounds.h, col);
        });
    }

    for_each_grid_line(vis_start, vis_end, grid.major_step, None, |_, beat| {
        let x = snap_px(vp.beat_to_x(beat, bounds.x), scale);
        cx.rect(x, bounds.y, px1, bounds.h, Theme::line2());
    });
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
    cx.rect(playhead_x, bounds.y, 1.5, bounds.h, Theme::accent());
}

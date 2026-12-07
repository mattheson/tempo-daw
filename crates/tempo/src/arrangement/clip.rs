use std::sync::Arc;

use tempo_core::{
    AssetStore, AudioClip, ClipId, Command, CommandOutcome, MIN_CLIP_LENGTH, Project, Track,
    TrimAnchor,
};

use crate::app::{
    AppState, ClipDrag, DragKind, IMPORT_ERROR_SECS, ImportOverlay, ImportVisual, SessionKind,
};
use crate::arrangement::{COMPACT_TRACK_HEIGHT, snap_px};
use crate::arrangement::theme::{Theme, color_from_rgb};
use crate::quad::{ClipRect, Color};
use crate::ui::{CursorHint, ElementId, FontFace, Modifiers, PaintCx, PrepaintCx, Rect};
use crate::viewport::Viewport;

const CLIP_PAD_Y: f32 = 3.0;
const CLIP_HEADER_H: f32 = 16.0;
const MAX_TRIM_HANDLE_W: f32 = 7.0;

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

pub(crate) fn display_clip_name(name: &str) -> &str {
    let bytes = name.as_bytes();
    for ext in [".wav", ".mp3", ".flac", ".ogg", ".aif", ".aiff"] {
        let ext_bytes = ext.as_bytes();
        // Matching an ASCII suffix guarantees `name.len() - ext.len()` is a UTF-8 char boundary.
        if bytes.len() > ext_bytes.len()
            && bytes[bytes.len() - ext_bytes.len()..].eq_ignore_ascii_case(ext_bytes)
        {
            return &name[..name.len() - ext.len()];
        }
    }
    name
}

/// Compute screen-space clip bounds if the clip overlaps the visible timeline rect.
pub(crate) fn visible_clip_rect(
    clip: &AudioClip,
    track_idx: usize,
    bounds: Rect,
    vp: &Viewport,
) -> Option<Rect> {
    let x0 = vp.beat_to_x(clip.start.to_beats(), bounds.x);
    let x1 = vp.beat_to_x(clip.end().to_beats(), bounds.x);
    let y = bounds.y + vp.track_local_y(track_idx) + CLIP_PAD_Y;
    let w = (x1 - x0).max(2.0);
    let h = vp.track_height - CLIP_PAD_Y * 2.0;

    if x0 + w < bounds.x || x0 > bounds.right() || y + h < bounds.y || y > bounds.bottom() {
        None
    } else {
        Some(Rect::new(x0, y, w, h))
    }
}

/// Register clip hitboxes and interaction handlers (body cursor placement, header move/Alt-dup, edge trims).
pub(crate) fn prepaint_clip(
    cid: ClipId,
    rect: Rect,
    timeline_bounds: Rect,
    track_height: f32,
    cx: &mut PrepaintCx<AppState>,
) {
    let header_h = if track_height >= COMPACT_TRACK_HEIGHT {
        CLIP_HEADER_H.min(rect.h)
    } else {
        rect.h
    };
    let body_h = (rect.h - header_h).max(0.0);

    if body_h > 0.0 {
        prepaint_clip_body(
            cid,
            Rect::new(rect.x, rect.y + header_h, rect.w, body_h),
            timeline_bounds.x,
            cx,
        );
    }
    register_clip_drag_handle(
        clip_header_id(cid),
        Rect::new(rect.x, rect.y, rect.w, header_h),
        None,
        cid,
        timeline_bounds,
        |_, mods| DragKind::Move {
            alt_duplicate_pending: mods.alt,
        },
        cx,
    );
    if rect.w >= 6.0 {
        // Adaptive handle width keeps narrow clips trimmable without forcing zoom-in.
        let handle_w = (rect.w * 0.25).min(MAX_TRIM_HANDLE_W).max(2.0);
        register_clip_drag_handle(
            clip_trim_left_id(cid),
            Rect::new(rect.x, rect.y, handle_w, rect.h),
            Some(CursorHint::EwResize),
            cid,
            timeline_bounds,
            |clip, _| DragKind::TrimLeft {
                orig_source_offset: clip.source_offset_samples,
            },
            cx,
        );
        register_clip_drag_handle(
            clip_trim_right_id(cid),
            Rect::new(rect.right() - handle_w, rect.y, handle_w, rect.h),
            Some(CursorHint::EwResize),
            cid,
            timeline_bounds,
            |clip, _| DragKind::TrimRight {
                orig_length: clip.length,
            },
            cx,
        );
    }
}

fn prepaint_clip_body(
    cid: ClipId,
    body_rect: Rect,
    timeline_origin_x: f32,
    cx: &mut PrepaintCx<AppState>,
) {
    let body_id = clip_body_id(cid);
    cx.insert_hitbox(body_id, body_rect);
    cx.set_cursor(body_id, CursorHint::IBeam);
    cx.on_mouse_down(body_id, move |ev, app: &mut AppState| {
        app.selected_clip = Some(cid);
        app.commit_session();
        let beat = app.viewport.x_to_beat(ev.x, timeline_origin_x);
        let tick = app.viewport.snap_tick(beat, ev.modifiers.command());
        app.place_insert_marker(tick);
    });
}

fn register_clip_drag_handle(
    id: ElementId,
    rect: Rect,
    cursor: Option<CursorHint>,
    cid: ClipId,
    timeline_bounds: Rect,
    make_kind: fn(&AudioClip, Modifiers) -> DragKind,
    cx: &mut PrepaintCx<AppState>,
) {
    let timeline_origin_x = timeline_bounds.x;
    let timeline_origin_y = timeline_bounds.y;
    cx.insert_hitbox(id, rect);
    if let Some(cursor) = cursor {
        cx.set_cursor(id, cursor);
    }
    cx.on_mouse_down(id, move |ev, app: &mut AppState| {
        let Some(clip) = app.project().clip(cid) else {
            return;
        };
        let orig_start = clip.start;
        let kind = make_kind(clip, ev.modifiers);
        let grab_beat = app.viewport.x_to_beat(ev.x, timeline_origin_x);
        app.selected_clip = Some(cid);
        app.begin_session(SessionKind::Clip(ClipDrag {
            clip_id: cid,
            grab_beat,
            orig_start,
            kind,
        }));
    });
    cx.on_drag(id, move |ev, app: &mut AppState| {
        let Some(mut drag) = app.clip_drag() else {
            return;
        };
        let delta_beats = app.viewport.x_to_beat(ev.x, timeline_origin_x) - drag.grab_beat;
        let bypass_snap = ev.modifiers.command();

        match drag.kind {
            DragKind::Move {
                alt_duplicate_pending,
            } => {
                let target_start = app
                    .viewport
                    .snap_tick(drag.orig_start.to_beats() + delta_beats, bypass_snap);
                let track_count = app.project().tracks.len();
                let Some(row) = app
                    .viewport
                    .track_row_at_y(ev.y, timeline_origin_y, track_count)
                else {
                    return;
                };
                let target_track = app.project().tracks[row].id;

                // Defer Alt-duplication until the pointer reaches a valid, distinct slot so accidental
                // Alt-clicks, tiny snapped drags, or off-track drags never create a no-op duplicate.
                if alt_duplicate_pending {
                    let Some(orig_track) = app.project().clip(drag.clip_id).map(|c| c.track_id)
                    else {
                        return;
                    };
                    if target_track == orig_track && target_start == drag.orig_start {
                        return;
                    }
                    if let CommandOutcome::CreatedClip(new_id) =
                        app.apply_session_command(Command::DuplicateClip {
                            clip_id: drag.clip_id,
                            track_id: target_track,
                            start: target_start,
                        })
                    {
                        drag.clip_id = new_id;
                        app.selected_clip = Some(new_id);
                        drag.kind = DragKind::Move {
                            alt_duplicate_pending: false,
                        };
                        app.update_clip_drag(drag);
                    }
                    return;
                }

                app.apply_session_command(Command::MoveClip {
                    clip_id: drag.clip_id,
                    track_id: target_track,
                    start: target_start,
                });
            }
            DragKind::TrimLeft { orig_source_offset } => {
                let new_start = app
                    .viewport
                    .snap_tick(drag.orig_start.to_beats() + delta_beats, bypass_snap);
                app.apply_session_command(Command::TrimClipLeft {
                    clip_id: drag.clip_id,
                    new_start,
                    anchor: Some(TrimAnchor {
                        start: drag.orig_start,
                        source_offset_samples: orig_source_offset,
                    }),
                });
            }
            DragKind::TrimRight { orig_length } => {
                let target_end = app.viewport.snap_tick(
                    (drag.orig_start + orig_length).to_beats() + delta_beats,
                    bypass_snap,
                );
                let new_length = (target_end - drag.orig_start).max(MIN_CLIP_LENGTH);
                app.apply_session_command(Command::TrimClipRight {
                    clip_id: drag.clip_id,
                    new_length,
                });
            }
        }
    });
}

/// Shared read-only context passed when painting clips in a timeline frame.
pub(crate) struct ClipPaintCx<'a> {
    pub project: &'a Project,
    pub assets: &'a AssetStore,
    pub vp: &'a Viewport,
    pub active_drag_clip: Option<ClipId>,
    pub any_solo: bool,
    pub outer_clip: ClipRect,
}

/// Paint one clip using the OKLab tint recipe, subtle 16px header strip, waveform, and hover trim edges.
pub(crate) fn paint_clip(
    item: &AudioClip,
    track: &Track,
    rect: Rect,
    selected: bool,
    ctx: &ClipPaintCx<'_>,
    cx: &mut PaintCx,
) {
    let cid = item.id;
    let audible = track.is_audible(ctx.any_solo);
    let is_drag_target = ctx.active_drag_clip == Some(cid);
    let suppress_orig_active = ctx.active_drag_clip.is_some() && !is_drag_target;
    let header_hot = cx.is_hovered(clip_header_id(cid))
        || (!suppress_orig_active && cx.is_active(clip_header_id(cid)))
        || is_drag_target;
    let trim_left_hot = cx.is_hovered(clip_trim_left_id(cid))
        || (!suppress_orig_active && cx.is_active(clip_trim_left_id(cid)));
    let trim_right_hot = cx.is_hovered(clip_trim_right_id(cid))
        || (!suppress_orig_active && cx.is_active(clip_trim_right_id(cid)));
    let hovered = header_hot
        || cx.is_hovered(clip_body_id(cid))
        || cx.is_active(clip_body_id(cid))
        || trim_left_hot
        || trim_right_hot;

    let lane_bg = Theme::lane();
    let raw_hue = color_from_rgb(track.color, 1.0);
    let hue = if audible {
        raw_hue
    } else {
        raw_hue.mix_oklab(Theme::text_tertiary(), 0.88)
    };

    let fill_ratio = if !audible {
        if selected { 0.20 } else { 0.12 }
    } else if selected {
        0.38
    } else if hovered {
        0.29
    } else {
        0.21
    };
    let body_fill = lane_bg.mix_oklab(hue, fill_ratio);

    let border_color = if selected {
        Theme::text_primary()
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
        rect.x + 0.5,
        rect.y,
        (rect.w - 1.0).max(1.0),
        rect.h,
        4.0,
        body_fill,
        1.0,
        border_color,
    );

    let show_header = ctx.vp.track_height >= COMPACT_TRACK_HEIGHT;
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
        paint_clip_header(
            rect,
            display_clip_name(&item.name),
            lane_bg.mix_oklab(hue, header_ratio),
            border_color.with_alpha(if selected { 0.35 } else { 0.55 }),
            ink,
            ctx.outer_clip,
            cx,
        );
    }

    paint_clip_waveform(item, rect, header_h, audible, ink, ctx, cx);

    if hovered && rect.w > 12.0 {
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
        cx.rect(
            rect.x + 1.0,
            rect.y + 1.0,
            3.0,
            (rect.h - 2.0).max(0.0),
            left_col,
        );
        cx.rect(
            rect.x + rect.w - 4.0,
            rect.y + 1.0,
            3.0,
            (rect.h - 2.0).max(0.0),
            right_col,
        );
    }
}

fn paint_clip_header(
    rect: Rect,
    label: &str,
    fill: Color,
    divider_color: Color,
    ink: Color,
    outer_clip: ClipRect,
    cx: &mut PaintCx,
) {
    let scale = cx.scale_factor;
    let px1 = 1.0 / scale;
    let header_clip_inner = ClipRect::new(
        rect.x + 1.5,
        rect.y + 1.0,
        (rect.w - 3.0).max(0.0),
        CLIP_HEADER_H - 1.0,
    )
    .intersect(outer_clip);
    if header_clip_inner.is_empty() {
        return;
    }

    cx.rounded_rect_clipped(
        rect.x + 1.5,
        rect.y + 1.0,
        (rect.w - 3.0).max(0.0),
        CLIP_HEADER_H + 4.0,
        3.0,
        fill,
        0.0,
        Color::TRANSPARENT,
        header_clip_inner,
    );
    cx.rect(
        rect.x + 1.5,
        snap_px(rect.y + CLIP_HEADER_H - px1, scale),
        (rect.w - 3.0).max(0.0),
        px1,
        divider_color,
    );

    if rect.w > 18.0 {
        let text_clip =
            ClipRect::new(rect.x + 6.0, rect.y, (rect.w - 10.0).max(0.0), CLIP_HEADER_H)
                .intersect(outer_clip);
        if !text_clip.is_empty() {
            cx.draw_text_clipped(
                rect.x + 6.0,
                rect.y + 1.5,
                label,
                10.5,
                FontFace::UiMedium,
                ink,
                text_clip,
            );
        }
    }
}

fn paint_clip_waveform(
    item: &AudioClip,
    rect: Rect,
    header_h: f32,
    audible: bool,
    ink: Color,
    ctx: &ClipPaintCx<'_>,
    cx: &mut PaintCx,
) {
    let scale = cx.scale_factor;
    let px1 = 1.0 / scale;
    let body_y = rect.y + header_h + 1.0;
    let body_h = (rect.h - header_h - 3.0).max(0.0);
    let center_y = snap_px(body_y + body_h * 0.5, scale);
    cx.rect(
        rect.x + 2.0,
        center_y,
        (rect.w - 4.0).max(0.0),
        px1,
        ink.with_alpha(if audible { 0.14 } else { 0.08 }),
    );

    let Some(asset_id) = item.asset_id else {
        return;
    };
    let wf_clip = ClipRect::new(rect.x + 2.0, body_y, (rect.w - 4.0).max(0.0), body_h)
        .intersect(ctx.outer_clip);
    if wf_clip.is_empty() {
        return;
    }
    let Some(asset) = ctx.assets.get(asset_id) else {
        return;
    };

    let samples_per_beat = ctx.project.tempo.samples_per_beat(asset.sample_rate);
    let spp_logical = (samples_per_beat / ctx.vp.px_per_beat as f64) as f32;
    cx.draw_waveform(
        asset_id,
        Arc::clone(asset),
        rect.x,
        body_y,
        rect.w,
        body_h,
        ink,
        wf_clip,
        item.source_offset_samples as f64,
        spp_logical,
        item.gain,
    );
}

/// Paint an in-flight audio import overlay:
/// - `Loading`: thick track-colored insertion beacon + filename pill with animated progress bar
/// - `GhostClip`: translucent real-length clip preview with live GPU waveform
/// - `Failed`: red insertion beacon + compact error badge (fades out cleanly after drop)
pub(crate) fn paint_import_overlay(
    overlay: &ImportOverlay<'_>,
    bounds: Rect,
    ctx: &ClipPaintCx<'_>,
    cx: &mut PaintCx,
) {
    let Some(track_idx) = ctx.project.track_index(overlay.track_id) else {
        return;
    };
    let track = &ctx.project.tracks[track_idx];
    let y = bounds.y + ctx.vp.track_local_y(track_idx) + CLIP_PAD_Y;
    let h = (ctx.vp.track_height - CLIP_PAD_Y * 2.0).max(4.0);
    if y + h < bounds.y || y > bounds.bottom() {
        return;
    }

    let x = ctx.vp.beat_to_x(overlay.start.to_beats(), bounds.x);
    let hue = color_from_rgb(track.color, 1.0);
    let label = display_clip_name(overlay.name);

    match &overlay.visual {
        ImportVisual::GhostClip { asset_id, audio } => {
            let duration = ctx
                .project
                .tempo
                .seconds_to_tick(audio.duration_seconds())
                .max(MIN_CLIP_LENGTH);
            let x1 = ctx.vp.beat_to_x((overlay.start + duration).to_beats(), bounds.x);
            let w = (x1 - x).max(2.0);
            if x + w < bounds.x || x > bounds.right() {
                return;
            }
            let rect = Rect::new(x, y, w, h);
            let lane_bg = Theme::lane();
            let accent = hue.mix_oklab(Color::WHITE, 0.22);

            cx.rounded_rect(
                rect.x + 0.5,
                rect.y,
                (rect.w - 1.0).max(1.0),
                rect.h,
                4.0,
                lane_bg.mix_oklab(hue, 0.30).with_alpha(0.76),
                1.0,
                accent.with_alpha(0.90),
            );

            let show_header = ctx.vp.track_height >= COMPACT_TRACK_HEIGHT;
            let header_h = if show_header { CLIP_HEADER_H } else { 0.0 };
            if show_header {
                paint_clip_header(
                    rect,
                    label,
                    lane_bg.mix_oklab(hue, 0.42).with_alpha(0.84),
                    accent.with_alpha(0.45),
                    accent,
                    ctx.outer_clip,
                    cx,
                );
            }

            let body_y = rect.y + header_h + 1.0;
            let body_h = (rect.h - header_h - 3.0).max(0.0);
            let wf_clip =
                ClipRect::new(rect.x + 2.0, body_y, (rect.w - 4.0).max(0.0), body_h)
                    .intersect(ctx.outer_clip);
            if !wf_clip.is_empty() {
                let samples_per_beat = ctx.project.tempo.samples_per_beat(audio.sample_rate);
                let spp_logical = (samples_per_beat / ctx.vp.px_per_beat as f64) as f32;
                cx.draw_waveform(
                    *asset_id,
                    Arc::clone(audio),
                    rect.x,
                    body_y,
                    rect.w,
                    body_h,
                    accent.with_alpha(0.88),
                    wf_clip,
                    0.0,
                    spp_logical,
                    1.0,
                );
            }

            // Crisp left snap edge so the exact drop beat stays unmistakable.
            cx.fill_rounded_rect(x - 1.0, y, 2.5, h, 1.25, accent);
        }
        ImportVisual::Loading { started_at } => {
            if x + 2.0 < bounds.x || x - 2.0 > bounds.right() {
                return;
            }
            let accent = hue.mix_oklab(Color::WHITE, 0.25);
            cx.fill_rounded_rect(x - 1.25, y, 2.5, h, 1.25, accent);

            let (text_w, _) =
                cx.fonts
                    .measure_text(label, 10.5, FontFace::UiMedium, cx.scale_factor);
            let pill_w = (text_w + 18.0).clamp(80.0, 180.0);
            let pill_h = 26.0_f32.min(h);
            let pill_y = y + (h - pill_h) * 0.5;
            let pill_x = place_beacon_pill_x(x, pill_w, bounds);

            cx.rounded_rect(
                pill_x,
                pill_y,
                pill_w,
                pill_h,
                5.0,
                Theme::raised().with_alpha(0.95),
                1.0,
                accent.with_alpha(0.70),
            );
            cx.draw_text_ellipsis(
                pill_x + 8.0,
                pill_y + 4.0,
                pill_w - 16.0,
                label,
                10.5,
                FontFace::UiMedium,
                Theme::text_primary(),
            );

            // Indeterminate sweeping loading bar along the bottom edge of the pill.
            let bar_x = pill_x + 8.0;
            let bar_w = (pill_w - 16.0).max(8.0);
            let bar_y = pill_y + pill_h - 5.0;
            cx.fill_rounded_rect(bar_x, bar_y, bar_w, 2.0, 1.0, Theme::line2());
            let phase = ((started_at.elapsed().as_secs_f32() * 4.2).sin() + 1.0) * 0.5;
            let seg_w = (bar_w * 0.36).max(12.0).min(bar_w);
            let seg_x = bar_x + (bar_w - seg_w) * phase;
            cx.fill_rounded_rect(seg_x, bar_y, seg_w, 2.0, 1.0, accent);
        }
        ImportVisual::Failed {
            reason,
            elapsed_secs,
            transient,
        } => {
            if x + 2.0 < bounds.x || x - 2.0 > bounds.right() {
                return;
            }
            let fade = if *transient {
                ((IMPORT_ERROR_SECS - elapsed_secs) / 0.45).clamp(0.0, 1.0)
            } else {
                1.0
            };
            if fade <= 0.0 {
                return;
            }
            let rec = Theme::rec();
            cx.fill_rounded_rect(x - 1.25, y, 2.5, h, 1.25, rec.with_alpha(fade));

            // Lead with the failure reason so long filenames never truncate away why it failed.
            let msg = format!("{reason} · {label}");
            let (text_w, _) =
                cx.fonts
                    .measure_text(&msg, 10.5, FontFace::UiMedium, cx.scale_factor);
            let (pill_w, text_max_w) = error_badge_widths(text_w);
            let pill_h = 24.0_f32.min(h);
            let pill_y = y + (h - pill_h) * 0.5;
            let pill_x = place_beacon_pill_x(x, pill_w, bounds);

            cx.rounded_rect(
                pill_x,
                pill_y,
                pill_w,
                pill_h,
                5.0,
                Theme::raised().mix_oklab(rec, 0.16).with_alpha(0.95 * fade),
                1.0,
                rec.with_alpha(0.85 * fade),
            );
            cx.fill_rounded_rect(
                pill_x + 8.0,
                pill_y + (pill_h - 6.0) * 0.5,
                6.0,
                6.0,
                3.0,
                rec.with_alpha(fade),
            );
            cx.draw_text_ellipsis(
                pill_x + 19.0,
                pill_y + (pill_h - 13.0) * 0.5,
                text_max_w,
                &msg,
                10.5,
                FontFace::UiMedium,
                Theme::text_primary().with_alpha(fade),
            );
        }
    }
}

/// Compute `(pill_w, text_max_w)` for the inline error badge (`19px` left chrome + `8px` right pad).
fn error_badge_widths(text_w: f32) -> (f32, f32) {
    let pill_w = (text_w + 30.0).clamp(112.0, 224.0);
    (pill_w, pill_w - 27.0)
}

fn place_beacon_pill_x(anchor_x: f32, pill_w: f32, bounds: Rect) -> f32 {
    let gap = 6.0;
    if anchor_x + gap + pill_w <= bounds.right() - 4.0 {
        (anchor_x + gap).max(bounds.x + 4.0)
    } else {
        (anchor_x - gap - pill_w).max(bounds.x + 4.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempo_core::{Tick, TrackId};

    #[test]
    fn display_clip_name_handles_utf8_and_case_insensitive_extensions() {
        assert_eq!(display_clip_name("café.ogg"), "café");
        assert_eq!(display_clip_name("日本語.flac"), "日本語");
        assert_eq!(display_clip_name("808_kick.WAV"), "808_kick");
        assert_eq!(display_clip_name("loop.Aiff"), "loop");
        assert_eq!(display_clip_name("noext"), "noext");
        assert_eq!(display_clip_name(".wav"), ".wav");
        assert_eq!(display_clip_name("café"), "café");
    }

    #[test]
    fn visible_clip_rect_respects_clamped_min_width_at_left_edge() {
        let mut vp = Viewport::new();
        vp.px_per_beat = 4.0;
        vp.scroll_x_beats = 10.0;
        let bounds = Rect::new(100.0, 0.0, 400.0, 200.0);
        // Clip starts 1px left of bounds.x with raw width 0.25px, clamped to 2.0px -> overlaps bounds.x.
        let clip = AudioClip {
            id: ClipId(1),
            track_id: TrackId(1),
            name: "tiny".to_string(),
            asset_id: None,
            start: Tick::from_beats(9.75),
            length: Tick::from_beats(0.0625),
            source_offset_samples: 0,
            gain: 1.0,
        };
        let rect = visible_clip_rect(&clip, 0, bounds, &vp);
        assert!(rect.is_some(), "min-width clip overlapping left edge should stay visible");
    }

    #[test]
    fn error_badge_fits_normal_text_without_truncating_reason() {
        let fonts = crate::text::FontSystem::new();
        for scale in [1.0f32, 2.0f32] {
            let normal = "Unsupported · notes.txt";
            let (tw, _) = fonts.measure_text(normal, 10.5, FontFace::UiMedium, scale);
            let (_, max_w) = error_badge_widths(tw);
            assert_eq!(
                fonts.fit_text_with_ellipsis(normal, max_w, 10.5, FontFace::UiMedium, scale),
                normal
            );

            let long = "Unsupported · very_long_filename_that_should_truncate_tail_only_2026_final_v3.pdf";
            let (ltw, _) = fonts.measure_text(long, 10.5, FontFace::UiMedium, scale);
            let (_, lmax_w) = error_badge_widths(ltw);
            let fitted = fonts.fit_text_with_ellipsis(long, lmax_w, 10.5, FontFace::UiMedium, scale);
            assert!(fitted.starts_with("Unsupported · "), "reason truncated: {fitted}");
            assert!(fitted.ends_with('…'));
        }
    }
}

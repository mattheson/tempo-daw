use std::sync::Arc;

use tempo_model::{
    AssetStore, AudioClip, ClipId, Command, CommandOutcome, MIN_CLIP_LENGTH, Project, Track,
    TrimAnchor,
};

use crate::app::{AppState, ClipDrag, DragKind, SessionKind};
use crate::arrangement::{COMPACT_TRACK_HEIGHT, snap_px};
use crate::arrangement::theme::{Theme, color_from_rgb};
use crate::quad::{ClipRect, Color};
use crate::ui::{CursorHint, ElementId, FontFace, PaintCx, PrepaintCx, Rect};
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
    prepaint_clip_header(
        cid,
        Rect::new(rect.x, rect.y, rect.w, header_h),
        timeline_bounds,
        cx,
    );
    if rect.w >= 6.0 {
        prepaint_clip_trim_handles(cid, rect, timeline_bounds.x, cx);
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
        let bypass_snap = ev.modifiers.command();
        let tick = app.viewport.snap_tick(beat, bypass_snap);
        app.place_insert_marker(tick);
    });
}

fn prepaint_clip_header(
    cid: ClipId,
    header_rect: Rect,
    timeline_bounds: Rect,
    cx: &mut PrepaintCx<AppState>,
) {
    let timeline_origin_x = timeline_bounds.x;
    let timeline_origin_y = timeline_bounds.y;
    let header_id = clip_header_id(cid);
    cx.insert_hitbox(header_id, header_rect);
    cx.on_mouse_down(header_id, move |ev, app: &mut AppState| {
        let Some(clip) = app.project().clip(cid) else {
            return;
        };
        let orig_start = clip.start;
        let grab_beat = app.viewport.x_to_beat(ev.x, timeline_origin_x);
        app.selected_clip = Some(cid);
        app.begin_session(SessionKind::Clip(ClipDrag {
            clip_id: cid,
            grab_beat,
            kind: DragKind::Move {
                orig_start,
                alt_duplicate_pending: ev.modifiers.alt,
            },
        }));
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

        let delta_beats = app.viewport.x_to_beat(ev.x, timeline_origin_x) - drag.grab_beat;
        let bypass_snap = ev.modifiers.command();
        let target_start = app
            .viewport
            .snap_tick(orig_start.to_beats() + delta_beats, bypass_snap);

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
            let Some(orig_track) = app.project().clip(drag.clip_id).map(|c| c.track_id) else {
                return;
            };
            if target_track == orig_track && target_start == orig_start {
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
                    orig_start,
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
    });
    cx.on_mouse_up(header_id, |app: &mut AppState| {
        app.commit_session();
    });
}

fn prepaint_clip_trim_handles(
    cid: ClipId,
    rect: Rect,
    timeline_origin_x: f32,
    cx: &mut PrepaintCx<AppState>,
) {
    // Adaptive handle width keeps narrow clips trimmable without forcing zoom-in.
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
        app.begin_session(SessionKind::Clip(ClipDrag {
            clip_id: cid,
            grab_beat,
            kind: DragKind::TrimLeft {
                orig_start,
                orig_source_offset,
            },
        }));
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
        let delta_beats = app.viewport.x_to_beat(ev.x, timeline_origin_x) - drag.grab_beat;
        let bypass_snap = ev.modifiers.command();
        let new_start = app
            .viewport
            .snap_tick(orig_start.to_beats() + delta_beats, bypass_snap);

        app.apply_session_command(Command::TrimClipLeft {
            clip_id: drag.clip_id,
            new_start,
            anchor: Some(TrimAnchor {
                start: orig_start,
                source_offset_samples: orig_source_offset,
            }),
        });
    });
    cx.on_mouse_up(left_id, |app: &mut AppState| {
        app.commit_session();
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
        app.begin_session(SessionKind::Clip(ClipDrag {
            clip_id: cid,
            grab_beat,
            kind: DragKind::TrimRight {
                orig_start,
                orig_length,
            },
        }));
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
        let delta_beats = app.viewport.x_to_beat(ev.x, timeline_origin_x) - drag.grab_beat;
        let bypass_snap = ev.modifiers.command();
        let target_end = app.viewport.snap_tick(
            (orig_start + orig_length).to_beats() + delta_beats,
            bypass_snap,
        );
        let new_length = (target_end - orig_start).max(MIN_CLIP_LENGTH);
        app.apply_session_command(Command::TrimClipRight {
            clip_id: drag.clip_id,
            new_length,
        });
    });
    cx.on_mouse_up(right_id, |app: &mut AppState| {
        app.commit_session();
    });
}

/// Paint one clip using the OKLab tint recipe, subtle 16px header strip, waveform, and hover trim edges.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_clip(
    item: &AudioClip,
    track: &Track,
    rect: Rect,
    project: &Project,
    assets: &AssetStore,
    vp: &Viewport,
    selected: bool,
    active_drag_clip: Option<ClipId>,
    audible: bool,
    outer_clip: ClipRect,
    cx: &mut PaintCx,
) {
    let cid = item.id;
    let is_drag_target = active_drag_clip == Some(cid);
    let suppress_orig_active = active_drag_clip.is_some() && !is_drag_target;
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
        rect.x + 0.5,
        rect.y,
        (rect.w - 1.0).max(1.0),
        rect.h,
        4.0,
        body_fill,
        1.0,
        border_color,
    );

    let show_header = vp.track_height >= COMPACT_TRACK_HEIGHT;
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
            outer_clip,
            cx,
        );
    }

    paint_clip_waveform(
        item,
        rect,
        header_h,
        project,
        assets,
        vp,
        audible,
        ink,
        outer_clip,
        cx,
    );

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

#[allow(clippy::too_many_arguments)]
fn paint_clip_waveform(
    item: &AudioClip,
    rect: Rect,
    header_h: f32,
    project: &Project,
    assets: &AssetStore,
    vp: &Viewport,
    audible: bool,
    ink: Color,
    outer_clip: ClipRect,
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
    let wf_clip =
        ClipRect::new(rect.x + 2.0, body_y, (rect.w - 4.0).max(0.0), body_h).intersect(outer_clip);
    if wf_clip.is_empty() {
        return;
    }
    let Some(asset) = assets.get(asset_id) else {
        if assets.is_loading(asset_id) && body_h >= 12.0 && rect.w >= 44.0 {
            let label_y = (body_y + (body_h - 11.0) * 0.5).max(body_y);
            cx.draw_text_clipped(
                rect.x + 6.0,
                label_y,
                "Loading...",
                9.5,
                FontFace::MonoRegular,
                ink.with_alpha(0.55),
                wf_clip,
            );
        }
        return;
    };

    let samples_per_beat = project.tempo.samples_per_beat(asset.sample_rate);
    let spp_logical = (samples_per_beat / vp.px_per_beat as f64) as f32;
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

#[cfg(test)]
mod tests {
    use super::*;
    use tempo_model::{Tick, TrackId};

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
}

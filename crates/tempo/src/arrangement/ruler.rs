use tempo_model::{Command, Project, Tick};

use crate::app::AppState;
use crate::arrangement::snap_px;
use crate::arrangement::theme::Theme;
use crate::quad::Color;
use crate::ui::{CursorHint, Element, ElementId, canvas};
use crate::viewport::{GridLevels, Viewport};

fn ruler_id() -> ElementId {
    ElementId::new("arrangement_ruler")
}

/// Top beat/bar ruler with local playhead press and drag scrubbing.
pub(crate) fn ruler_canvas<'a>(
    project: &'a Project,
    vp: &'a Viewport,
) -> impl Element<AppState> + 'a {
    canvas(
        move |bounds, cx| {
            let id = ruler_id();
            cx.insert_hitbox(id, bounds);
            cx.set_cursor(id, CursorHint::Pointer);
            cx.on_mouse_down(id, |ev, app: &mut AppState| {
                let beat = app.viewport.x_to_beat(ev.x, ev.bounds.x).max(0.0);
                app.apply(Command::SetPlayhead(Tick::from_beats(beat)));
            });
            cx.on_drag(id, |ev, app: &mut AppState| {
                let beat = app.viewport.x_to_beat(ev.x, ev.bounds.x).max(0.0);
                app.apply(Command::SetPlayhead(Tick::from_beats(beat)));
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
        },
        move |bounds, cx| {
            let scale = cx.scale_factor;
            let px1 = 1.0 / scale;

            cx.rect(bounds.x, bounds.y, bounds.w, bounds.h, Theme::ruler_bg());

            let (vis_start, vis_end) = vp.visible_beats(bounds.w);
            let grid = GridLevels::for_zoom(vp.px_per_beat);

            // Beat ticks.
            if let Some((beat_step, alpha)) = grid.beat_step {
                let col = Color::srgb(110, 118, 136, 0.65 * alpha);
                let start_i = (vis_start / beat_step).floor() as i64;
                let end_i = (vis_end / beat_step).ceil() as i64;
                for i in start_i..=end_i {
                    let x = snap_px(bounds.x + vp.beat_to_local_x(i as f64 * beat_step), scale);
                    cx.rect(x, bounds.bottom() - 7.0, px1, 7.0, col);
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
                    bounds.bottom() - 15.0,
                    px1,
                    15.0,
                    Color::srgb(156, 166, 186, 0.85),
                );
                if i >= 0 {
                    let bar_num = (beat / Viewport::BEATS_PER_BAR).round() as i64 + 1;
                    cx.draw_text(x + 4.0, bounds.y + 4.0, &bar_num.to_string(), 10.5, Theme::ruler_label());
                }
            }

            // Playhead cap on the ruler.
            let playhead_x = snap_px(
                bounds.x + vp.beat_to_local_x(project.playhead.to_beats()),
                scale,
            );
            cx.rounded_rect(
                playhead_x - 5.0,
                bounds.bottom() - 12.0,
                11.0,
                12.0,
                3.0,
                Theme::playhead(),
                0.0,
                Color::TRANSPARENT,
            );
        },
    )
}

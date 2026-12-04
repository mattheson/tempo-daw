mod clip;
mod ruler;
mod theme;
mod timeline;
mod track_headers;

use crate::app::AppState;
use crate::transport::build_transport_bar;
use crate::ui::{Align, Div, ElementId, div, text};

use ruler::ruler_canvas;
pub(crate) use theme::Theme;
use timeline::timeline_canvas;
use track_headers::track_header_column;

pub fn timeline_id() -> ElementId {
    ElementId::new("arrangement_timeline")
}

/// Snap a logical coordinate to the nearest physical pixel edge so 1px hairlines stay crisp.
pub(crate) fn snap_px(val_logical: f32, scale: f32) -> f32 {
    (val_logical * scale).floor() / scale
}

/// Declarative root view for the Arrangement window.
pub fn build_arrangement_ui<'a>(app: &'a AppState, scale: f32) -> Div<'a, AppState> {
    let px1 = 1.0 / scale;
    let project = app.project();
    let vp = &app.viewport;
    let divider = Theme::panel_divider();

    div()
        .col()
        .fill()
        // Global top transport bar.
        .child(build_transport_bar(app))
        .child(div().h(px1).fill_w().bg(divider))
        // Ruler row: track-list header corner + divider + interactive beat ruler.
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
                        .p_xy(10.0, 0.0)
                        .align_items(Align::Center)
                        .bg(Theme::header_bg())
                        .child(text("Tracks").size(11.0).color(Theme::label_muted()))
                        .child(div().grow())
                        .child(
                            text(format!("{}", project.tracks.len()))
                                .size(10.5)
                                .mono()
                                .color(Theme::label_subtle()),
                        ),
                )
                .child(div().w(px1).fill_h().bg(divider))
                .child(ruler_canvas(app)),
        )
        // Horizontal separator below the ruler.
        .child(div().h(px1).fill_w().bg(divider))
        // Main body: scrollable track header column + divider + timeline canvas.
        .child(
            div()
                .row()
                .grow()
                .child(track_header_column(app, scale))
                .child(div().w(px1).fill_h().bg(divider))
                .child(timeline_canvas(app)),
        )
}

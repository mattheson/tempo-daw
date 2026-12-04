use tempo_model::ColorRgb;

use crate::quad::Color;

/// Centralized color palette for the arrangement workspace.
pub struct Theme;

impl Theme {
    pub fn header_bg() -> Color {
        Color::srgb(26, 29, 36, 1.0)
    }
    pub fn panel_divider() -> Color {
        Color::srgb(52, 58, 70, 1.0)
    }
    pub fn label_muted() -> Color {
        Color::srgb(126, 136, 156, 1.0)
    }
    pub fn label_subtle() -> Color {
        Color::srgb(104, 114, 134, 1.0)
    }
    pub fn card_bg() -> Color {
        Color::srgb(32, 36, 44, 1.0)
    }
    pub fn card_border() -> Color {
        Color::srgb(44, 49, 60, 1.0)
    }
    pub fn pill_idle() -> Color {
        Color::srgb(44, 49, 60, 1.0)
    }
    pub fn pill_hover() -> Color {
        Color::srgb(60, 67, 82, 1.0)
    }
    pub fn pill_active() -> Color {
        Color::srgb(76, 84, 102, 1.0)
    }
    pub fn ruler_bg() -> Color {
        Color::srgb(28, 31, 38, 1.0)
    }
    pub fn ruler_label() -> Color {
        Color::srgb(156, 166, 186, 0.90)
    }
    pub fn playhead() -> Color {
        Color::srgb(245, 118, 86, 1.0)
    }
    pub fn insert_marker() -> Color {
        Color::srgb(228, 236, 252, 0.88)
    }
    pub fn lane_even() -> Color {
        Color::srgb(22, 24, 29, 1.0)
    }
    pub fn lane_odd() -> Color {
        Color::srgb(25, 28, 34, 1.0)
    }
    pub fn lane_divider() -> Color {
        Color::srgb(38, 42, 51, 1.0)
    }
    pub fn bar_band_tint() -> Color {
        Color::srgb(255, 255, 255, 0.022)
    }
    pub fn grid_major() -> Color {
        Color::srgb(72, 79, 94, 0.85)
    }
    pub fn grid_beat() -> Color {
        Color::srgb(52, 57, 68, 0.65)
    }
    pub fn grid_sub() -> Color {
        Color::srgb(44, 48, 58, 0.45)
    }
    pub fn clip_selected_border() -> Color {
        Color::srgb(245, 248, 255, 0.95)
    }
    pub fn loop_active() -> Color {
        Color::srgb(238, 176, 62, 0.88)
    }
    pub fn loop_active_hover() -> Color {
        Color::srgb(248, 196, 86, 0.98)
    }
    pub fn loop_inactive() -> Color {
        Color::srgb(94, 104, 124, 0.42)
    }
    pub fn loop_inactive_hover() -> Color {
        Color::srgb(126, 138, 162, 0.62)
    }
    pub fn loop_region_tint() -> Color {
        Color::srgb(238, 176, 62, 0.055)
    }
    pub fn loop_boundary() -> Color {
        Color::srgb(238, 176, 62, 0.48)
    }
}

pub fn color_from_rgb(rgb: ColorRgb, alpha: f32) -> Color {
    Color::srgb(rgb.r, rgb.g, rgb.b, alpha)
}

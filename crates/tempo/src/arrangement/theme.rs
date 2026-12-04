use tempo_model::ColorRgb;

use crate::quad::Color;

/// Centralized design tokens for Tempo's neutral graphite chrome and semantic accents.
#[allow(dead_code)]
pub struct Theme;

#[allow(dead_code)]
impl Theme {
    // 6-step neutral graphite surface ramp (darkest recessed -> lightest control hover).
    pub fn well() -> Color {
        Color::srgb(11, 12, 14, 1.0) // #0B0C0E
    }
    pub fn lane() -> Color {
        Color::srgb(17, 18, 20, 1.0) // #111214
    }
    pub fn panel() -> Color {
        Color::srgb(23, 24, 27, 1.0) // #17181B
    }
    pub fn raised() -> Color {
        Color::srgb(29, 31, 35, 1.0) // #1D1F23
    }
    pub fn control() -> Color {
        Color::srgb(38, 40, 45, 1.0) // #26282D
    }
    pub fn control_hover() -> Color {
        Color::srgb(50, 53, 59, 1.0) // #32353B
    }

    // 3 white-alpha hairline strengths.
    pub fn line() -> Color {
        Color::srgb(255, 255, 255, 0.055)
    }
    pub fn line2() -> Color {
        Color::srgb(255, 255, 255, 0.10)
    }
    pub fn line3() -> Color {
        Color::srgb(255, 255, 255, 0.17)
    }

    // 4 neutral text tiers.
    pub fn text_primary() -> Color {
        Color::srgb(236, 237, 239, 1.0) // #ECEDEF
    }
    pub fn text_secondary() -> Color {
        Color::srgb(162, 166, 175, 1.0) // #A2A6AF
    }
    pub fn text_tertiary() -> Color {
        Color::srgb(107, 111, 121, 1.0) // #6B6F79
    }
    pub fn text_disabled() -> Color {
        Color::srgb(68, 71, 78, 1.0) // #44474E
    }

    // One cool accent for time (playhead, loop, engaged transport toggles) + warm states.
    pub fn accent() -> Color {
        Color::srgb(98, 200, 245, 1.0) // #62C8F5 (Ice)
    }
    pub fn accent_ink() -> Color {
        Color::srgb(7, 16, 21, 1.0) // #071015
    }
    pub fn solo() -> Color {
        Color::srgb(242, 199, 68, 1.0) // #F2C744
    }
    pub fn solo_ink() -> Color {
        Color::srgb(28, 22, 0, 1.0) // #1C1600
    }
    pub fn rec() -> Color {
        Color::srgb(242, 69, 61, 1.0) // #F2453D
    }
    pub fn hot() -> Color {
        Color::srgb(242, 169, 59, 1.0) // #F2A93B
    }

    // Semantic role accessors mapped onto the core tokens.
    pub fn header_bg() -> Color {
        Self::panel()
    }
    pub fn panel_divider() -> Color {
        Self::line2()
    }
    pub fn label_muted() -> Color {
        Self::text_tertiary()
    }
    pub fn label_subtle() -> Color {
        Self::text_disabled()
    }
    pub fn card_bg() -> Color {
        Self::raised()
    }
    pub fn card_border() -> Color {
        Self::line()
    }
    pub fn pill_idle() -> Color {
        Self::control()
    }
    pub fn pill_hover() -> Color {
        Self::control_hover()
    }
    pub fn pill_active() -> Color {
        Self::raised()
    }
    pub fn ruler_bg() -> Color {
        Self::panel()
    }
    pub fn ruler_label() -> Color {
        Self::text_secondary()
    }
    pub fn playhead() -> Color {
        Self::accent()
    }
    pub fn insert_marker() -> Color {
        Self::text_primary().with_alpha(0.60)
    }
    pub fn lane_divider() -> Color {
        Self::line()
    }
    pub fn grid_major() -> Color {
        Self::line2()
    }
    pub fn grid_beat() -> Color {
        Self::line()
    }
    pub fn grid_sub() -> Color {
        Color::srgb(255, 255, 255, 0.03)
    }
    pub fn clip_selected_border() -> Color {
        Self::text_primary()
    }
    pub fn loop_active() -> Color {
        Self::accent()
    }
    pub fn loop_active_hover() -> Color {
        Self::accent().mix_oklab(Color::WHITE, 0.14)
    }
    pub fn loop_inactive() -> Color {
        Self::text_disabled()
    }
    pub fn loop_inactive_hover() -> Color {
        Self::text_tertiary()
    }
    pub fn loop_region_tint() -> Color {
        Self::accent().with_alpha(0.06)
    }
    pub fn loop_boundary() -> Color {
        Self::accent().with_alpha(0.45)
    }
}

pub fn color_from_rgb(rgb: ColorRgb, alpha: f32) -> Color {
    Color::srgb(rgb.r, rgb.g, rgb.b, alpha)
}

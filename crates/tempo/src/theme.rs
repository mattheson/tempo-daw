//! Centralized graphite chrome palette and semantic accent tokens.
//!
//! All base tokens are authored as `const` [`Srgb`] values so OS chrome and GPU rendering share
//! one exact source of truth; call [`Srgb::opaque`] or [`Srgb::alpha`] to obtain linear [`Color`].

use crate::color::{Color, Srgb};

/// Centralized design tokens for Tempo's neutral graphite chrome and semantic accents.
pub struct Theme;

#[allow(dead_code)]
impl Theme {
    // 6-step neutral graphite surface ramp (darkest recessed -> lightest control hover).
    pub const WELL: Srgb = Srgb::from_hex(0x0B0C0E);
    pub const LANE: Srgb = Srgb::from_hex(0x111214);
    pub const PANEL: Srgb = Srgb::from_hex(0x17181B);
    pub const RAISED: Srgb = Srgb::from_hex(0x1D1F23);
    pub const CONTROL: Srgb = Srgb::from_hex(0x26282D);
    pub const CONTROL_HOVER: Srgb = Srgb::from_hex(0x32353B);

    // 4 neutral text tiers.
    pub const TEXT_PRIMARY: Srgb = Srgb::from_hex(0xECEDEF);
    pub const TEXT_SECONDARY: Srgb = Srgb::from_hex(0xA2A6AF);
    pub const TEXT_TERTIARY: Srgb = Srgb::from_hex(0x6B6F79);
    pub const TEXT_DISABLED: Srgb = Srgb::from_hex(0x44474E);

    // Semantic accents (ice blue for time/transport, warm accents for solo/hot/clip).
    pub const ACCENT: Srgb = Srgb::from_hex(0x62C8F5);
    pub const ACCENT_INK: Srgb = Srgb::from_hex(0x071015);
    pub const SOLO: Srgb = Srgb::from_hex(0xF2C744);
    pub const SOLO_INK: Srgb = Srgb::from_hex(0x1C1600);
    pub const REC: Srgb = Srgb::from_hex(0xF2453D);
    pub const HOT: Srgb = Srgb::from_hex(0xF2A93B);

    // Hairline dividers (white-alpha overlays).
    pub fn line() -> Color {
        Srgb::from_hex(0xFFFFFF).alpha(0.055)
    }
    pub fn line2() -> Color {
        Srgb::from_hex(0xFFFFFF).alpha(0.10)
    }
    pub fn line3() -> Color {
        Srgb::from_hex(0xFFFFFF).alpha(0.17)
    }
}

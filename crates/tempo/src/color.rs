//! sRGB and linear-light RGBA color types.
//!
//! Design tokens and OS window APIs speak 8-bit [`Srgb`]; GPU shaders and `wgpu` color
//! attachments operate in linear-light [`Color`].

/// 8-bit sRGB color (`0..=255` per channel) suitable for `const` palettes and OS window APIs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Srgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Srgb {
    /// Construct from a packed `0xRRGGBB` hex literal (ignoring upper 8 bits).
    pub const fn from_hex(hex: u32) -> Self {
        Self {
            r: ((hex >> 16) & 0xFF) as u8,
            g: ((hex >> 8) & 0xFF) as u8,
            b: (hex & 0xFF) as u8,
        }
    }

    /// Convert to opaque linear-light RGBA [`Color`] (`alpha = 1.0`).
    pub fn opaque(self) -> Color {
        self.alpha(1.0)
    }

    /// Convert to linear-light RGBA [`Color`] with linear alpha `a` (`0.0..=1.0`).
    pub fn alpha(self, a: f32) -> Color {
        Color {
            r: srgb_to_linear(self.r as f32 / 255.0),
            g: srgb_to_linear(self.g as f32 / 255.0),
            b: srgb_to_linear(self.b as f32 / 255.0),
            a,
        }
    }

    /// Normalized `[0.0, 1.0]` sRGB channels as `f64`.
    #[cfg(target_os = "macos")]
    pub fn to_f64(self) -> (f64, f64, f64) {
        (
            self.r as f64 / 255.0,
            self.g as f64 / 255.0,
            self.b as f64 / 255.0,
        )
    }
}

/// Linear-light RGBA color (`r, g, b, a` in `0.0..=1.0`).
#[derive(Clone, Copy, Debug, Default)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const TRANSPARENT: Self = Self {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.0,
    };

    pub fn to_array(self) -> [f32; 4] {
        [self.r, self.g, self.b, self.a]
    }
}

impl From<Color> for wgpu::Color {
    fn from(c: Color) -> Self {
        Self {
            r: c.r as f64,
            g: c.g as f64,
            b: c.b as f64,
            a: c.a as f64,
        }
    }
}

// IEC 61966-2-1 sRGB EOTF (sRGB -> linear light).
fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

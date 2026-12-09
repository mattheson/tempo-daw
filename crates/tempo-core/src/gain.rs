//! Typed linear amplitude ([`Gain`]) and decibel ([`Db`]) units with meter scaling.
//!
//! Using distinct newtypes prevents accidentally passing decibel values (e.g. `-6.0 dB`) where
//! linear multipliers (`0.501`) are expected.

/// Linear amplitude floor (`1e-6`, `-120 dBFS`) at or below which [`Gain::to_db`] yields `-inf dB`.
pub const SILENCE_FLOOR_LINEAR: f32 = 1e-6;

/// Linear amplitude multiplier (`0.0` = silence, `1.0` = unity / `0 dBFS`).
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub struct Gain(f32);

impl Default for Gain {
    fn default() -> Self {
        Self::UNITY
    }
}

impl Gain {
    pub const SILENCE: Self = Self(0.0);
    pub const UNITY: Self = Self(1.0);

    /// Construct a finite linear gain clamped to `0.0..=max`, returning `None` if non-finite.
    #[inline]
    pub fn try_clamped(linear: f32, max: f32) -> Option<Self> {
        if !linear.is_finite() || !max.is_finite() || max < 0.0 {
            return None;
        }
        Some(Self(linear.clamp(0.0, max)))
    }

    /// Construct a linear gain clamped to `0.0..=max`, falling back to [`Gain::SILENCE`] on `NaN`/`Inf`.
    #[inline]
    pub fn clamped(linear: f32, max: f32) -> Self {
        Self::try_clamped(linear, max).unwrap_or(Self::SILENCE)
    }

    /// Construct an unchecked non-negative finite gain (clamped `>= 0.0`, `0.0` on non-finite).
    #[inline]
    pub fn from_linear(linear: f32) -> Self {
        if linear.is_finite() {
            Self(linear.max(0.0))
        } else {
            Self::SILENCE
        }
    }

    #[inline]
    pub const fn as_f32(self) -> f32 {
        self.0
    }

    /// Convert linear amplitude (`>= 0.0`) to decibels relative to full scale ([`Db`]).
    ///
    /// Returns [`Db::NEG_INFINITY`] at or below [`SILENCE_FLOOR_LINEAR`].
    #[inline]
    pub fn to_db(self) -> Db {
        if !self.0.is_finite() || self.0 <= SILENCE_FLOOR_LINEAR {
            Db::NEG_INFINITY
        } else {
            Db(20.0 * self.0.log10())
        }
    }

    /// Map this linear amplitude onto `0.0..=1.0` over `[min_db, 0.0 dBFS]` (e.g. `-60.0..=0.0`).
    ///
    /// Returns `0.0` when at or below [`SILENCE_FLOOR_LINEAR`] or when `min_db` is non-finite or
    /// `>= 0.0 dB`.
    #[inline]
    pub fn to_meter_norm(self, min_db: Db) -> f32 {
        let db = self.to_db().as_f32();
        let floor = min_db.as_f32();
        if !db.is_finite() || !floor.is_finite() || floor >= 0.0 {
            return 0.0;
        }
        ((db - floor) / -floor).clamp(0.0, 1.0)
    }
}

/// Decibels relative to full scale (`dBFS`, where `0.0 dB` = [`Gain::UNITY`]).
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub struct Db(pub f32);

impl Db {
    pub const ZERO: Self = Self(0.0);
    pub const NEG_INFINITY: Self = Self(f32::NEG_INFINITY);

    #[inline]
    pub const fn as_f32(self) -> f32 {
        self.0
    }

    /// Convert decibels to a linear amplitude multiplier (`10^(db / 20)`).
    ///
    /// Returns [`Gain::SILENCE`] for `NaN` or `-inf`, and saturates positive overflow to
    /// `Gain(f32::MAX)`.
    #[inline]
    pub fn to_gain(self) -> Gain {
        if self.0.is_nan() {
            return Gain::SILENCE;
        }
        if !self.0.is_finite() {
            return if self.0.is_sign_positive() {
                Gain(f32::MAX)
            } else {
                Gain::SILENCE
            };
        }
        let lin = 10.0_f32.powf(self.0 * 0.05);
        if lin.is_finite() {
            Gain::from_linear(lin)
        } else {
            Gain(f32::MAX)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gain_db_roundtrip_and_guards() {
        assert!((Gain::UNITY.to_db().as_f32() - 0.0).abs() < 1e-6);
        assert!((Gain::from_linear(0.1).to_db().as_f32() - (-20.0)).abs() < 1e-5);
        assert_eq!(Gain::SILENCE.to_db(), Db::NEG_INFINITY);
        assert_eq!(Gain::from_linear(f32::NAN), Gain::SILENCE);
        assert!(Gain::try_clamped(f32::NAN, 1.0).is_none());

        assert!((Db::ZERO.to_gain().as_f32() - 1.0).abs() < 1e-6);
        assert!((Db(-20.0).to_gain().as_f32() - 0.1).abs() < 1e-6);
        assert_eq!(Db::NEG_INFINITY.to_gain(), Gain::SILENCE);
        assert_eq!(Db(f32::NAN).to_gain(), Gain::SILENCE);
        assert_eq!(Db(f32::INFINITY).to_gain(), Gain::from_linear(f32::MAX));
        assert_eq!(
            Gain::from_linear(f32::MAX).to_db().to_gain(),
            Gain::from_linear(f32::MAX)
        );

        for db in [-60.0_f32, -24.0, -6.0, 0.0, 6.0] {
            let back = Db(db).to_gain().to_db().as_f32();
            assert!((back - db).abs() < 1e-4, "roundtrip failed at {db} dB");
        }
    }

    #[test]
    fn meter_norm_clamps_to_unit_range() {
        let floor = Db(-60.0);
        assert_eq!(Gain::SILENCE.to_meter_norm(floor), 0.0);
        assert_eq!(Db(-60.0).to_gain().to_meter_norm(floor), 0.0);
        assert!((Db(-30.0).to_gain().to_meter_norm(floor) - 0.5).abs() < 1e-5);
        assert_eq!(Gain::UNITY.to_meter_norm(floor), 1.0);
        assert_eq!(Gain::from_linear(2.0).to_meter_norm(floor), 1.0);
        assert_eq!(Gain::from_linear(0.5).to_meter_norm(Db(f32::NAN)), 0.0);
        assert_eq!(Gain::from_linear(0.5).to_meter_norm(Db::NEG_INFINITY), 0.0);
        assert_eq!(Gain::from_linear(0.5).to_meter_norm(Db::ZERO), 0.0);
    }
}

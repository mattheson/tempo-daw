//! Linear-amplitude / dBFS conversions and normalized meter scaling.

/// Linear amplitude floor (`1e-6`, `-120 dBFS`) at or below which [`linear_to_db`] yields
/// [`f32::NEG_INFINITY`].
pub const SILENCE_FLOOR_LINEAR: f32 = 1e-6;

/// Convert a linear amplitude (`>= 0.0`) to decibels relative to full scale (`dBFS`).
///
/// Returns [`f32::NEG_INFINITY`] for non-finite values or amplitudes at or below
/// [`SILENCE_FLOOR_LINEAR`].
#[inline]
pub fn linear_to_db(linear: f32) -> f32 {
    if !linear.is_finite() || linear <= SILENCE_FLOOR_LINEAR {
        f32::NEG_INFINITY
    } else {
        20.0 * linear.log10()
    }
}

/// Convert a decibel value (`dB`) to a linear amplitude multiplier (`10^(db / 20)`).
///
/// Returns `0.0` for `NaN` or [`f32::NEG_INFINITY`], and [`f32::INFINITY`] for [`f32::INFINITY`].
#[inline]
pub fn db_to_linear(db: f32) -> f32 {
    if !db.is_finite() {
        if db.is_sign_negative() || db.is_nan() {
            0.0
        } else {
            f32::INFINITY
        }
    } else {
        10.0_f32.powf(db * 0.05)
    }
}

/// Map a linear amplitude onto `0.0..=1.0` over the dBFS range `[min_db, 0.0]` (e.g.
/// `-60.0..=0.0 dBFS`).
///
/// Returns `0.0` when `linear` is at or below [`SILENCE_FLOOR_LINEAR`] or `min_db` is non-finite
/// or `>= 0.0`.
#[inline]
pub fn linear_to_meter_norm(linear: f32, min_db: f32) -> f32 {
    let db = linear_to_db(linear);
    if !db.is_finite() || !min_db.is_finite() || min_db >= 0.0 {
        return 0.0;
    }
    ((db - min_db) / -min_db).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_db_roundtrip_and_guards() {
        assert!((linear_to_db(1.0) - 0.0).abs() < 1e-6);
        assert!((linear_to_db(0.1) - (-20.0)).abs() < 1e-5);
        assert!(linear_to_db(0.0).is_infinite() && linear_to_db(0.0).is_sign_negative());
        assert!(linear_to_db(-0.5).is_infinite());
        assert!(linear_to_db(f32::NAN).is_infinite());

        assert!((db_to_linear(0.0) - 1.0).abs() < 1e-6);
        assert!((db_to_linear(-20.0) - 0.1).abs() < 1e-6);
        assert_eq!(db_to_linear(f32::NEG_INFINITY), 0.0);
        assert_eq!(db_to_linear(f32::NAN), 0.0);

        for db in [-60.0_f32, -24.0, -6.0, 0.0, 6.0] {
            let back = linear_to_db(db_to_linear(db));
            assert!((back - db).abs() < 1e-4, "roundtrip failed at {db} dB");
        }
    }

    #[test]
    fn meter_norm_clamps_to_unit_range() {
        assert_eq!(linear_to_meter_norm(0.0, -60.0), 0.0);
        assert_eq!(linear_to_meter_norm(db_to_linear(-60.0), -60.0), 0.0);
        assert!((linear_to_meter_norm(db_to_linear(-30.0), -60.0) - 0.5).abs() < 1e-5);
        assert_eq!(linear_to_meter_norm(1.0, -60.0), 1.0);
        assert_eq!(linear_to_meter_norm(2.0, -60.0), 1.0);
        assert_eq!(linear_to_meter_norm(0.5, f32::NAN), 0.0);
        assert_eq!(linear_to_meter_norm(0.5, f32::NEG_INFINITY), 0.0);
        assert_eq!(linear_to_meter_norm(0.5, 0.0), 0.0);
    }
}

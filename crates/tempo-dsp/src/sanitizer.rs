/// Generous internal mixing headroom ceiling (`+60 dBFS`) preventing extreme corrupt floats
/// from overflowing `f32` into `Inf`/`NaN` during summing, panning, or RMS squaring.
pub const INTERNAL_SAMPLE_CEILING: f32 = 1000.0;

/// Subnormal flush threshold (`-480 dBFS`), inaudible and bit-transparent for all real audio.
const SUBNORMAL_FLOOR: f32 = 1e-24;

/// Replace non-finite values and subnormals with `0.0`, and clamp extreme values to
/// `±INTERNAL_SAMPLE_CEILING` without clipping normal `> 0 dBFS` mixing headroom.
#[inline]
pub fn sanitize_internal_sample(s: f32) -> f32 {
    if !s.is_finite() || s.abs() < SUBNORMAL_FLOOR {
        0.0
    } else if s.abs() > INTERNAL_SAMPLE_CEILING {
        s.clamp(-INTERNAL_SAMPLE_CEILING, INTERNAL_SAMPLE_CEILING)
    } else {
        s
    }
}

/// Per-track / pre-bus fault-hygiene pass: removes `NaN`/`Inf`, flushes subnormals, and clamps
/// extreme corrupt values at `±INTERNAL_SAMPLE_CEILING` while preserving track headroom.
pub fn sanitize_track_slice(samples: &mut [f32]) {
    for s in samples.iter_mut() {
        *s = sanitize_internal_sample(*s);
    }
}

/// Master output fault-hygiene pass: NaN/Inf guard, subnormal flush, and `±1.0` safety ceiling.
/// Stateless and bit-transparent for all finite samples within `[-1.0, 1.0]`.
/// Returns `true` if any sample exceeded `±1.0` and was clamped.
pub fn sanitize_slice(samples: &mut [f32]) -> bool {
    let mut clipped = false;

    for s in samples.iter_mut() {
        let mut y = *s;
        if !y.is_finite() {
            y = 0.0;
        } else if y.abs() < SUBNORMAL_FLOOR {
            // Flush subnormals to zero to prevent CPU stalls downstream.
            y = 0.0;
        } else if y.abs() > 1.0 {
            clipped = true;
            y = y.clamp(-1.0, 1.0);
        }
        *s = y;
    }

    clipped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guards_nan_inf_subnormal_and_ceiling() {
        let mut buf = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1e-30, 5.0, -5.0];
        assert!(sanitize_slice(&mut buf));
        assert_eq!(buf, [0.0, 0.0, 0.0, 0.0, 1.0, -1.0]);
    }

    #[test]
    fn bit_transparent_for_valid_audio_in_range() {
        let input = [-1.0_f32, -0.5, -1e-6, 0.0, 0.125, 0.5, 1.0];
        let mut buf = input;
        assert!(!sanitize_slice(&mut buf));
        for (a, b) in input.iter().zip(buf.iter()) {
            assert_eq!(a.to_bits(), b.to_bits());
        }
    }

    #[test]
    fn track_sanitizer_preserves_headroom_while_blocking_nan_inf_and_extreme_floats() {
        let mut buf = [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            1e-30,
            4.5,
            -12.0,
            1e35,
            -1e35,
        ];
        sanitize_track_slice(&mut buf);
        assert_eq!(buf, [0.0, 0.0, 0.0, 0.0, 4.5, -12.0, 1000.0, -1000.0]);
    }
}

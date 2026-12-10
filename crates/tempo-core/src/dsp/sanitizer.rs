//! Fault-hygiene sample sanitizers for `NaN`/`Inf` guarding, subnormal flushing, and headroom
//! clamping.

/// Generous internal mixing headroom ceiling (`1000.0`, `+60 dBFS`) preventing corrupt floats
/// from overflowing `f32` into `Inf`/`NaN` during summing, panning, or RMS squaring.
pub const INTERNAL_SAMPLE_CEILING: f32 = 1000.0;

/// Subnormal flush threshold (`1e-24`, `-480 dBFS`), inaudible and bit-transparent for normal audio.
const SUBNORMAL_FLOOR: f32 = 1e-24;

/// Sanitize one internal mixing sample while preserving `> 0 dBFS` headroom.
///
/// Replaces non-finite values, `-0.0`, and subnormals (`|s| < 1e-24`) with `+0.0`.
///
/// Clamps extreme magnitudes to `±`[`INTERNAL_SAMPLE_CEILING`].
///
/// Bit-transparent for all finite samples with `1e-24 <= |s| <= INTERNAL_SAMPLE_CEILING`.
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

/// Apply [`sanitize_internal_sample`] in place across a pre-bus audio slice (`O(samples.len())`).
pub fn sanitize_track_slice(samples: &mut [f32]) {
    for s in samples.iter_mut() {
        *s = sanitize_internal_sample(*s);
    }
}

/// Guard a master output slice against `NaN`/`Inf`, flush subnormals, and clamp to `[-1.0, 1.0]`
/// (`O(samples.len())`).
///
/// - Non-finite values, `-0.0`, and subnormals (`|s| < 1e-24`) are replaced with `+0.0`.
/// - Finite samples outside `[-1.0, 1.0]` are clamped.
/// - Finite samples with `1e-24 <= |s| <= 1.0` pass through bit-transparently.
///
/// Returns `true` if any finite sample exceeded `±1.0` and was clamped.
///
/// Non-finite faults are zeroed and do not set the clip flag on their own.
pub fn sanitize_slice(samples: &mut [f32]) -> bool {
    let mut clipped = false;

    for s in samples.iter_mut() {
        let mut y = *s;
        if !y.is_finite() {
            y = 0.0;
        } else if y.abs() < SUBNORMAL_FLOOR {
            // Flush subnormals (and -0.0) to +0.0 to avoid denormal stalls downstream.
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
    fn master_sanitizer_guards_faults_subnormals_and_ceiling() {
        let subnormal = f32::MIN_POSITIVE * 0.5;
        assert!(subnormal > 0.0 && subnormal.is_subnormal());

        let mut buf = [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            -0.0,
            subnormal,
            -subnormal,
            1e-30,
            -1e-30,
            5.0,
            -5.0,
            f32::MAX,
            f32::MIN,
        ];
        assert!(sanitize_slice(&mut buf));
        assert_eq!(
            buf,
            [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, -1.0, 1.0, -1.0]
        );
        // Confirm `-0.0` was canonicalized to `+0.0`.
        assert_eq!(buf[3].to_bits(), 0.0_f32.to_bits());

        // Second pass is idempotent and reports no further clipping.
        let prev_bits: Vec<u32> = buf.iter().map(|s| s.to_bits()).collect();
        assert!(!sanitize_slice(&mut buf));
        let next_bits: Vec<u32> = buf.iter().map(|s| s.to_bits()).collect();
        assert_eq!(prev_bits, next_bits);
    }

    #[test]
    fn master_sanitizer_distinguishes_non_finite_faults_from_clipping_and_handles_empty() {
        assert!(!sanitize_slice(&mut []));

        let mut faults_only = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1e-30];
        assert!(!sanitize_slice(&mut faults_only));
        assert_eq!(faults_only, [0.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn sanitizers_are_bit_transparent_for_in_range_audio() {
        let master_in = [
            -1.0_f32,
            -0.5,
            -1e-6,
            -SUBNORMAL_FLOOR,
            0.0,
            SUBNORMAL_FLOOR,
            0.125,
            0.5,
            1.0,
        ];
        let mut buf = master_in;
        assert!(!sanitize_slice(&mut buf));
        for (a, b) in master_in.iter().zip(buf.iter()) {
            assert_eq!(a.to_bits(), b.to_bits());
        }

        let internal_in = [
            -INTERNAL_SAMPLE_CEILING,
            -12.5,
            -SUBNORMAL_FLOOR,
            0.0,
            SUBNORMAL_FLOOR,
            4.5,
            INTERNAL_SAMPLE_CEILING,
        ];
        let mut internal_buf = internal_in;
        sanitize_track_slice(&mut internal_buf);
        for (a, b) in internal_in.iter().zip(internal_buf.iter()) {
            assert_eq!(a.to_bits(), b.to_bits());
        }
    }

    #[test]
    fn track_sanitizer_preserves_headroom_and_clamps_extremes() {
        sanitize_track_slice(&mut []);

        let mut buf = [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            -0.0,
            1e-30,
            4.5,
            -12.0,
            1e35,
            -1e35,
            f32::MAX,
            f32::MIN,
        ];
        sanitize_track_slice(&mut buf);
        assert_eq!(
            buf,
            [
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
                4.5,
                -12.0,
                INTERNAL_SAMPLE_CEILING,
                -INTERNAL_SAMPLE_CEILING,
                INTERNAL_SAMPLE_CEILING,
                -INTERNAL_SAMPLE_CEILING,
            ]
        );
        assert_eq!(buf[3].to_bits(), 0.0_f32.to_bits());
    }
}

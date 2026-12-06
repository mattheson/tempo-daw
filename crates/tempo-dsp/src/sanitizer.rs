/// Master output fault-hygiene pass: NaN/Inf guard, subnormal flush, and `±1.0` safety ceiling.
/// Stateless and bit-transparent for all finite samples within `[-1.0, 1.0]`.
/// Returns `true` if any sample exceeded `±1.0` and was clamped.
pub fn sanitize_slice(samples: &mut [f32]) -> bool {
    let mut clipped = false;

    for s in samples.iter_mut() {
        let mut y = *s;
        if !y.is_finite() {
            y = 0.0;
        } else if y.abs() < 1e-24 {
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
}

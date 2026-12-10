//! Parameter smoothing ([`Smoother`]) and clip-boundary micro-fade envelopes ([`clip_edge_fade`]).

/// Minimum smoothing time constant (`0.1` ms).
pub const MIN_SMOOTHING_TIME_MS: f32 = 0.1;

/// Maximum smoothing time constant (`60_000.0` ms = 60 s).
pub const MAX_SMOOTHING_TIME_MS: f32 = 60_000.0;

const DEFAULT_SMOOTHER_SAMPLE_RATE: f32 = 48_000.0;
const MIN_SMOOTHER_SAMPLE_RATE: f32 = 1.0;
const MAX_SMOOTHER_SAMPLE_RATE: f32 = 1_000_000.0;

/// Absolute distance (`1e-6`, ~`-120 dBFS`) below which [`Smoother::next`] snaps to its target.
const SETTLE_EPSILON: f64 = 1e-6;

/// One-pole exponential parameter smoother eliminating zipper noise on gain, pan, and mute changes.
///
/// Accumulates internally in `f64` and rounds to `f32` at the output boundary, so long time
/// constants at high sample rates never stall or jump below half an `f32` ULP.
///
/// Finite parameter values are preserved verbatim except `-0.0`, which is canonicalized to `+0.0`.
#[derive(Clone, Copy, Debug)]
pub struct Smoother {
    current: f64,
    target: f64,
    alpha: f64,
}

#[inline]
fn normalize_param(value: f32) -> f64 {
    if !value.is_finite() || value == 0.0 {
        0.0
    } else {
        value as f64
    }
}

impl Smoother {
    /// Create a smoother initialized at `initial` with time constant `time_ms` at `sample_rate` Hz.
    ///
    /// - `initial`: non-finite values fall back to `0.0`.
    /// - `sample_rate`: non-finite falls back to `48_000.0` Hz; clamped to `1.0..=1_000_000.0` Hz.
    /// - `time_ms`: `NaN` falls back to [`MIN_SMOOTHING_TIME_MS`]; clamped to
    ///   `[MIN_SMOOTHING_TIME_MS, MAX_SMOOTHING_TIME_MS]`.
    /// - Effective time constant in samples is floored at `1.0` sample (`alpha <= 1 - 1/e ≈ 0.6321`)
    ///   to prevent sub-sample time constants at very low sample rates.
    pub fn new(sample_rate: f32, time_ms: f32, initial: f32) -> Self {
        let initial = normalize_param(initial);
        let sr = if sample_rate.is_finite() {
            sample_rate.clamp(MIN_SMOOTHER_SAMPLE_RATE, MAX_SMOOTHER_SAMPLE_RATE) as f64
        } else {
            DEFAULT_SMOOTHER_SAMPLE_RATE as f64
        };
        let ms = if time_ms.is_nan() {
            MIN_SMOOTHING_TIME_MS as f64
        } else {
            time_ms.clamp(MIN_SMOOTHING_TIME_MS, MAX_SMOOTHING_TIME_MS) as f64
        };

        let samples = (ms * 0.001 * sr).max(1.0);
        // `1 - exp(-1/N) = -expm1(-1/N)` preserves full f64 precision for large `samples`.
        let alpha = -(-1.0_f64 / samples).exp_m1();

        Self {
            current: initial,
            target: initial,
            alpha,
        }
    }

    /// Set the target value, ignoring non-finite inputs so internal state cannot be poisoned.
    pub fn set_target(&mut self, target: f32) {
        if target.is_finite() {
            self.target = normalize_param(target);
        }
    }

    /// Jump immediately to `value` without smoothing (non-finite falls back to `0.0`).
    pub fn reset(&mut self, value: f32) {
        let v = normalize_param(value);
        self.current = v;
        self.target = v;
    }

    #[inline]
    pub const fn current(&self) -> f32 {
        self.current as f32
    }

    #[inline]
    pub const fn target(&self) -> f32 {
        self.target as f32
    }

    #[inline]
    pub fn is_settled(&self) -> bool {
        self.current == self.target
    }

    /// Advance one sample toward the target and return the new value.
    ///
    /// Snaps once within `1e-6` or below half an `f64` ULP, guaranteeing [`Smoother::is_settled`]
    /// converges in finite steps without premature `f32`-ULP jumps.
    #[inline]
    pub fn next(&mut self) -> f32 {
        let diff = self.target - self.current;
        if diff.abs() < SETTLE_EPSILON {
            self.current = self.target;
        } else {
            let next = self.current + diff * self.alpha;
            // Snap only if the f64 accumulator itself stalls below half an f64 ULP.
            self.current = if !next.is_finite() || next == self.current {
                self.target
            } else {
                next
            };
        }
        self.current as f32
    }
}

/// Linear micro-fade gain (`0.0..=1.0`) at clip start and end boundaries to prevent clicks on
/// trimmed audio.
///
/// All arguments are measured in output-device sample frames:
/// - Out-of-range frames (`frame_in_clip >= clip_len_frames`, including `clip_len_frames == 0`)
///   return `0.0`.
/// - In-range frames return `1.0` when `fade_frames == 0` or `clip_len_frames <= 1`.
/// - Otherwise `fade_frames` is capped at `clip_len_frames / 2` so fade-in and fade-out ramps
///   never overlap and remain symmetric around the clip midpoint.
#[inline]
pub fn clip_edge_fade(frame_in_clip: u64, clip_len_frames: u64, fade_frames: u64) -> f32 {
    if frame_in_clip >= clip_len_frames {
        return 0.0;
    }
    if fade_frames == 0 || clip_len_frames <= 1 {
        return 1.0;
    }
    let effective_fade = fade_frames.min(clip_len_frames / 2).max(1);
    let fade_in = if frame_in_clip < effective_fade {
        (frame_in_clip as f64 / effective_fade as f64) as f32
    } else {
        1.0
    };
    let remaining = (clip_len_frames - 1) - frame_in_clip;
    let fade_out = if remaining < effective_fade {
        (remaining as f64 / effective_fade as f64) as f32
    } else {
        1.0
    };
    fade_in.min(fade_out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smoother_converges_monotonically_without_overshoot() {
        for &(sr, time_ms, start, end, max_steps) in &[
            (44_100.0_f32, 5.0_f32, 0.0_f32, 1.0_f32, 5_000_usize),
            (48_000.0, 5.0, 0.0, 1.0, 5_000),
            (192_000.0, 5.0, 0.0, -1.0, 20_000),
            (48_000.0, 10.0, 1.0, 0.0, 10_000),
        ] {
            let mut s = Smoother::new(sr, time_ms, start);
            assert!(s.is_settled());
            assert_eq!(s.current(), start);
            assert_eq!(s.target(), start);

            s.set_target(end);
            assert!(!s.is_settled());
            let mut prev = start;
            for _ in 0..max_steps {
                let v = s.next();
                if end >= start {
                    assert!(v >= prev && v <= end, "overshoot/regression: {prev} -> {v} (target {end})");
                } else {
                    assert!(v <= prev && v >= end, "overshoot/regression: {prev} -> {v} (target {end})");
                }
                prev = v;
            }
            assert!(s.is_settled(), "smoother stalled at {} (target {end})", s.current());
            assert_eq!(s.current(), end);

            // Steady-state re-runs remain bit-identical.
            let settled_bits = s.current().to_bits();
            for _ in 0..32 {
                assert_eq!(s.next().to_bits(), settled_bits);
                assert!(s.is_settled());
            }
        }
    }

    #[test]
    fn smoother_handles_adversarial_parameters_and_extreme_values() {
        // Non-finite initial/sample_rate/time_ms never poison state.
        let mut s = Smoother::new(f32::NAN, f32::NAN, f32::NAN);
        assert_eq!(s.current(), 0.0);
        assert!(s.is_settled());

        s.set_target(f32::NAN);
        s.set_target(f32::INFINITY);
        s.set_target(f32::NEG_INFINITY);
        assert_eq!(s.target(), 0.0);
        assert!(s.next().is_finite());

        s.reset(f32::INFINITY);
        assert_eq!(s.current(), 0.0);
        s.reset(0.5);
        assert_eq!(s.current(), 0.5);
        assert!(s.is_settled());

        // Huge or +Inf time_ms clamps to MAX_SMOOTHING_TIME_MS and does NOT teleport in 1 step
        // (regression guard against f32 `1.0 - exp(-1/N)` rounding `alpha` to 0.0).
        for huge_ms in [MAX_SMOOTHING_TIME_MS, 1e30, f32::INFINITY] {
            let mut slow = Smoother::new(192_000.0, huge_ms, 0.0);
            slow.set_target(1.0);
            let first = slow.next();
            assert!(
                first > 0.0 && first < 0.01,
                "huge time_ms ({huge_ms}) should step gradually, got {first}"
            );
            assert!(!slow.is_settled());
        }

        // Negative / zero sample_rate and time_ms clamp cleanly without NaN or Inf.
        let mut fast = Smoother::new(-100.0, -5.0, 0.0);
        fast.set_target(1.0);
        assert!(fast.next().is_finite());

        // Extreme opposite-sign finite values never overflow `target - current` to Inf/NaN.
        let mut ext = Smoother::new(48_000.0, 5.0, -3.0e38);
        ext.set_target(3.0e38);
        let mut prev = ext.current();
        for _ in 0..16 {
            let v = ext.next();
            assert!(v.is_finite());
            assert!(v >= prev && v <= 3.0e38);
            prev = v;
        }

        // Tiny target below SETTLE_EPSILON snaps immediately.
        let mut tiny = Smoother::new(48_000.0, 5.0, 0.0);
        tiny.set_target(1e-8);
        assert_eq!(tiny.next(), 1e-8);
        assert!(tiny.is_settled());

        // Signed zero `-0.0` is canonicalized to `+0.0` across new, set_target, and reset.
        let mut zero = Smoother::new(48_000.0, 5.0, -0.0);
        assert_eq!(zero.current().to_bits(), 0.0_f32.to_bits());
        zero.set_target(-0.0);
        assert!(zero.is_settled());
        assert_eq!(zero.next().to_bits(), 0.0_f32.to_bits());
        zero.reset(-0.0);
        assert_eq!(zero.current().to_bits(), 0.0_f32.to_bits());

        // One-sample floor at very low sample rates: 1 kHz * 0.1 ms = 0.1 samples -> clamped to 1.0.
        let mut floored = Smoother::new(1_000.0, MIN_SMOOTHING_TIME_MS, 0.0);
        floored.set_target(1.0);
        let expected_floor_step = -(-1.0_f64).exp_m1() as f32;
        assert!((floored.next() - expected_floor_step).abs() < 1e-6);
    }

    #[test]
    fn smoother_tracks_exponential_curve_without_f32_ulp_jumps() {
        // 192 kHz, 60 s downward ramp: per-sample delta is smaller than half an f32 ULP at 1.0,
        // so an f32 accumulator would teleport immediately to 0.75 on the first sample.
        let sr = 192_000.0_f64;
        let tau_samples = 60.0 * sr;
        let mut down = Smoother::new(sr as f32, MAX_SMOOTHING_TIME_MS, 1.0);
        down.set_target(0.75);
        let first = down.next();
        assert!(!down.is_settled());
        assert!(
            (first - 1.0).abs() < 1e-6,
            "60 s downward ramp jumped prematurely to {first}"
        );
        let steps = 10_000_usize;
        let mut v = first;
        for _ in 1..steps {
            v = down.next();
        }
        let expected_down = (0.75 + 0.25 * (-(steps as f64) / tau_samples).exp()) as f32;
        assert!(
            (v - expected_down).abs() < 1e-6,
            "downward ramp drifted: got {v}, expected {expected_down}"
        );

        // Mid-ramp regression (192 kHz, 60 s from 0.65667725 -> 1.0) must not jump to 1.0.
        let mid_start = 0.656_677_25_f32;
        let mut mid = Smoother::new(sr as f32, MAX_SMOOTHING_TIME_MS, mid_start);
        mid.set_target(1.0);
        let mut mv = mid_start;
        for _ in 0..steps {
            mv = mid.next();
        }
        assert!(!mid.is_settled());
        let expected_mid =
            (1.0 + (mid_start as f64 - 1.0) * (-(steps as f64) / tau_samples).exp()) as f32;
        assert!(
            (mv - expected_mid).abs() < 1e-6,
            "mid-ramp jumped/drifted: got {mv}, expected {expected_mid}"
        );

        // Verify value after exactly one time constant equals `1 - 1/e` within tight tolerance.
        let mut one_tc = Smoother::new(48_000.0, 100.0, 0.0);
        one_tc.set_target(1.0);
        let mut val = 0.0;
        for _ in 0..4_800 {
            val = one_tc.next();
        }
        let analytic = (1.0 - (-1.0_f64).exp()) as f32;
        assert!(
            (val - analytic).abs() < 1e-5,
            "one-time-constant value {val} diverged from analytic {analytic}"
        );
    }

    #[test]
    fn clip_edge_fade_bounds_symmetry_and_monotonicity() {
        // Out-of-range frames always return 0.0 (even when fade_frames == 0 or len <= 1).
        assert_eq!(clip_edge_fade(0, 0, 0), 0.0);
        assert_eq!(clip_edge_fade(0, 0, 64), 0.0);
        assert_eq!(clip_edge_fade(1, 1, 0), 0.0);
        assert_eq!(clip_edge_fade(5, 1, 64), 0.0);
        assert_eq!(clip_edge_fade(10, 10, 0), 0.0);
        assert_eq!(clip_edge_fade(u64::MAX, u64::MAX, 64), 0.0);

        // Zero fade or 1-frame clip returns 1.0 for in-range frames.
        assert_eq!(clip_edge_fade(0, 1, 0), 1.0);
        assert_eq!(clip_edge_fade(0, 1, 64), 1.0);
        assert_eq!(clip_edge_fade(0, 10, 0), 1.0);
        assert_eq!(clip_edge_fade(9, 10, 0), 1.0);

        // Explicit capped shapes for short even/odd clips (`effective_fade = len / 2`).
        let capped = |len: u64| -> Vec<f32> {
            (0..len).map(|i| clip_edge_fade(i, len, u64::MAX)).collect()
        };
        assert_eq!(capped(2), vec![0.0, 0.0]);
        assert_eq!(capped(3), vec![0.0, 1.0, 0.0]);
        assert_eq!(capped(4), vec![0.0, 0.5, 0.5, 0.0]);

        // Symmetry, exact endpoint zeros, and ramp monotonicity across lengths and fade sizes.
        for &len in &[2_u64, 3, 4, 5, 16, 17, 100] {
            for &fade in &[1_u64, 2, 5, 10, 50, u64::MAX] {
                assert_eq!(clip_edge_fade(0, len, fade), 0.0);
                assert_eq!(clip_edge_fade(len - 1, len, fade), 0.0);

                let mid = len / 2;
                let mut prev = 0.0_f32;
                for i in 0..len {
                    let g = clip_edge_fade(i, len, fade);
                    assert!((0.0..=1.0).contains(&g));
                    let mirror = clip_edge_fade(len - 1 - i, len, fade);
                    assert_eq!(g, mirror, "asymmetry at i={i}, len={len}, fade={fade}");
                    if i <= mid {
                        assert!(g >= prev, "non-monotonic fade-in at i={i}, len={len}, fade={fade}");
                        prev = g;
                    }
                }
            }
        }

        // Interior plateau reaches 1.0 when fade < len / 2.
        assert_eq!(clip_edge_fade(4, 20, 4), 1.0);
        assert_eq!(clip_edge_fade(15, 20, 4), 1.0);
        assert!((clip_edge_fade(2, 20, 4) - 0.5).abs() < 1e-6);
        assert!((clip_edge_fade(17, 20, 4) - 0.5).abs() < 1e-6);

        // Huge clip lengths near u64::MAX do not overflow.
        let huge = u64::MAX;
        assert_eq!(clip_edge_fade(0, huge, 128), 0.0);
        assert_eq!(clip_edge_fade(128, huge, 128), 1.0);
        assert_eq!(clip_edge_fade(huge - 1, huge, 128), 0.0);
        assert!((clip_edge_fade(huge - 1 - 64, huge, 128) - 0.5).abs() < 1e-6);
    }
}

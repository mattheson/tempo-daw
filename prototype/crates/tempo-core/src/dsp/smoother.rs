//! Parameter smoothing ([`Smoother`]) and clip-boundary micro-fade envelopes ([`clip_edge_fade`]).

/// One-pole exponential parameter smoother eliminating zipper noise on gain, pan, and mute changes.
#[derive(Clone, Copy, Debug)]
pub struct Smoother {
    current: f32,
    target: f32,
    alpha: f32,
}

impl Smoother {
    /// Create a smoother initialized at `initial` (non-finite falls back to `0.0`) with an
    /// exponential time constant of `time_ms` ms at `sample_rate` Hz (clamped to `>= 0.1` ms and
    /// `>= 1.0` Hz).
    pub fn new(sample_rate: f32, time_ms: f32, initial: f32) -> Self {
        let initial = if initial.is_finite() { initial } else { 0.0 };
        let samples = (time_ms.max(0.1) * 0.001 * sample_rate.max(1.0)).max(1.0);
        let alpha = 1.0 - (-1.0 / samples).exp();
        Self {
            current: initial,
            target: initial,
            alpha,
        }
    }

    /// Set the target value, ignoring non-finite inputs so state cannot be poisoned.
    pub fn set_target(&mut self, target: f32) {
        if target.is_finite() {
            self.target = target;
        }
    }

    /// Jump immediately to `value` without smoothing (non-finite falls back to `0.0`).
    pub fn reset(&mut self, value: f32) {
        let v = if value.is_finite() { value } else { 0.0 };
        self.current = v;
        self.target = v;
    }

    pub fn current(&self) -> f32 {
        self.current
    }

    #[inline]
    pub fn is_settled(&self) -> bool {
        self.current == self.target
    }

    /// Advance one sample toward the target, snapping exactly once within `1e-6` or below one
    /// `f32` ULP so [`Smoother::is_settled`] is guaranteed to converge.
    #[inline]
    pub fn next(&mut self) -> f32 {
        // Compute in `f64` so extreme opposite-sign finite values cannot overflow `target - current` to `Inf`/`NaN`.
        let diff = self.target as f64 - self.current as f64;
        if diff.abs() < 1e-6 {
            self.current = self.target;
        } else {
            let next = (self.current as f64 + diff * self.alpha as f64) as f32;
            // Snap once `diff * alpha` drops below half an `f32` ULP so `is_settled()` always converges.
            self.current = if !next.is_finite() || next == self.current {
                self.target
            } else {
                next
            };
        }
        self.current
    }
}

/// Linear micro-fade gain (`0.0..=1.0`) at clip start and end boundaries to prevent clicks on
/// trimmed audio.
///
/// `frame_in_clip`, `clip_len_frames`, and `fade_frames` are measured in output-device frames.
/// `fade_frames` is capped at `clip_len_frames / 2` so fade-in and fade-out ramps never overlap;
/// returns `1.0` when `fade_frames == 0` or `clip_len_frames <= 1`.
#[inline]
pub fn clip_edge_fade(frame_in_clip: u64, clip_len_frames: u64, fade_frames: u64) -> f32 {
    if fade_frames == 0 || clip_len_frames <= 1 {
        return 1.0;
    }
    let effective_fade = fade_frames.min(clip_len_frames / 2).max(1);
    let fade_in = if frame_in_clip < effective_fade {
        frame_in_clip as f32 / effective_fade as f32
    } else {
        1.0
    };
    let remaining = (clip_len_frames - 1).saturating_sub(frame_in_clip);
    let fade_out = if remaining < effective_fade {
        remaining as f32 / effective_fade as f32
    } else {
        1.0
    };
    fade_in.min(fade_out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smoother_converges_without_overshoot() {
        let mut s = Smoother::new(48_000.0, 5.0, 0.0);
        s.set_target(1.0);
        let mut prev = 0.0;
        for _ in 0..4800 {
            let v = s.next();
            assert!(v >= prev && v <= 1.0);
            prev = v;
        }
        assert!(s.is_settled(), "smoother stalled at {}", s.current());
        assert_eq!(s.current(), 1.0);

        // Also verify exact settling at high sample rates (192 kHz) and negative targets.
        let mut s_hi = Smoother::new(192_000.0, 5.0, 0.0);
        s_hi.set_target(-1.0);
        for _ in 0..20_000 {
            let _ = s_hi.next();
        }
        assert!(s_hi.is_settled(), "192 kHz smoother stalled at {}", s_hi.current());
        assert_eq!(s_hi.current(), -1.0);

        // Non-finite targets must be ignored without poisoning state.
        s.set_target(f32::NAN);
        assert!(s.next().is_finite());

        // Extreme opposite-sign finite values must not overflow `target - current` into NaN.
        let mut s_ext = Smoother::new(48_000.0, 5.0, -3.0e38);
        s_ext.set_target(3.0e38);
        for _ in 0..8 {
            assert!(s_ext.next().is_finite());
        }
    }
}

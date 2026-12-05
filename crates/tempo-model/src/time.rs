use std::ops::{Add, Sub};

/// High-resolution pulses per quarter note.
/// Divides evenly by 2, 3, 4, 5, 6, 8, 12, 16, 32, and standard sample rates at 120 BPM.
pub const PPQN: i64 = 960_000;

/// Musical time position or duration measured in integer ticks (`PPQN` per quarter note).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Tick(pub i64);

impl Tick {
    pub const ZERO: Self = Self(0);
    pub const BEAT: Self = Self(PPQN);
    pub const BAR_4_4: Self = Self(PPQN * 4);

    pub fn from_beats(beats: f64) -> Self {
        Self((beats * PPQN as f64).round() as i64)
    }

    pub fn to_beats(self) -> f64 {
        self.0 as f64 / PPQN as f64
    }

    pub fn max(self, other: Self) -> Self {
        Self(self.0.max(other.0))
    }

    pub fn min(self, other: Self) -> Self {
        Self(self.0.min(other.0))
    }

    /// 1-indexed `(bar, beat, sixteenth)` position in 4/4 time (e.g. `Tick::ZERO` → `(1, 1, 1)`).
    pub fn bar_beat_sixteenth(self) -> (u32, u32, u32) {
        let ticks = self.0.max(0);
        let sixteenth_ticks = PPQN / 4;
        let total_sixteenths = (ticks / sixteenth_ticks) as u64;
        let bar = (total_sixteenths / 16) as u32 + 1;
        let beat = ((total_sixteenths / 4) % 4) as u32 + 1;
        let sixteenth = (total_sixteenths % 4) as u32 + 1;
        (bar, beat, sixteenth)
    }

    /// Snap this tick to the nearest multiple of `step` (if `step > 0`).
    pub fn snap_to(self, step: Tick) -> Self {
        if step.0 <= 0 {
            return self;
        }
        let half = step.0 / 2;
        let snapped = if self.0 >= 0 {
            ((self.0 + half) / step.0) * step.0
        } else {
            ((self.0 - half) / step.0) * step.0
        };
        Self(snapped)
    }
}

impl Add for Tick {
    type Output = Self;

    fn add(self, rhs: Self) -> Self {
        Self(self.0.saturating_add(rhs.0))
    }
}

impl Sub for Tick {
    type Output = Self;

    fn sub(self, rhs: Self) -> Self {
        Self(self.0.saturating_sub(rhs.0))
    }
}

/// Converts between musical ticks and wall-clock seconds / audio samples.
#[derive(Clone, Debug)]
pub struct TempoMap {
    pub bpm: f64,
}

impl TempoMap {
    pub fn constant(bpm: f64) -> Self {
        let bpm = if bpm.is_finite() {
            bpm.clamp(20.0, 400.0)
        } else {
            120.0
        };
        Self { bpm }
    }

    pub fn tick_to_seconds(&self, tick: Tick) -> f64 {
        tick.to_beats() * (60.0 / self.bpm)
    }

    pub fn seconds_between_ticks(&self, start: Tick, end: Tick) -> f64 {
        self.tick_to_seconds(end) - self.tick_to_seconds(start)
    }

    pub fn seconds_to_tick(&self, seconds: f64) -> Tick {
        Tick::from_beats(seconds * (self.bpm / 60.0))
    }

    pub fn samples_per_beat(&self, sample_rate: u32) -> f64 {
        sample_rate as f64 * (60.0 / self.bpm)
    }

    pub fn tick_to_samples(&self, tick: Tick, sample_rate: u32) -> u64 {
        (self.tick_to_seconds(tick).max(0.0) * sample_rate as f64).round() as u64
    }

    pub fn samples_to_tick(&self, samples: u64, sample_rate: u32) -> Tick {
        self.seconds_to_tick(samples as f64 / sample_rate.max(1) as f64)
    }

    /// Signed sample difference between two quantized absolute timeline positions.
    /// Telescopes across repeated splits and trims at fixed tempo and sample rate.
    pub fn samples_between_ticks(&self, start: Tick, end: Tick, sample_rate: u32) -> i128 {
        let s0 = self.tick_to_samples(start, sample_rate);
        let s1 = self.tick_to_samples(end, sample_rate);
        i128::from(s1) - i128::from(s0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beat_and_snap_roundtrip() {
        let t = Tick::from_beats(2.38);
        assert_eq!(t.snap_to(Tick::from_beats(0.25)), Tick::from_beats(2.5));
        assert_eq!(t.snap_to(Tick::BEAT), Tick::from_beats(2.0));
        assert_eq!(Tick::from_beats(0.12).snap_to(Tick::from_beats(0.25)), Tick::ZERO);
    }

    #[test]
    fn tempo_map_sample_conversion() {
        let tm = TempoMap::constant(120.0);
        // At 120 BPM, 2 beats = 1.0 second = 48,000 samples at 48 kHz.
        assert_eq!(tm.tick_to_samples(Tick::from_beats(2.0), 48_000), 48_000);
        assert_eq!(tm.samples_to_tick(48_000, 48_000), Tick::from_beats(2.0));
        assert!((tm.samples_per_beat(48_000) - 24_000.0).abs() < 1e-6);
        assert!((tm.seconds_between_ticks(Tick::BEAT, Tick::from_beats(3.0)) - 1.0).abs() < 1e-9);
        assert_eq!(
            tm.samples_between_ticks(Tick::from_beats(2.0), Tick::BEAT, 48_000),
            -24_000
        );
    }

    #[test]
    fn endpoint_deltas_compose_without_rounding_drift() {
        let tm = TempoMap::constant(123.0);
        let a = Tick::ZERO;
        let b = Tick::from_beats(0.25);
        let c = Tick::from_beats(0.5);
        assert_eq!(tm.samples_between_ticks(a, b, 48_000), 5_854);
        assert_eq!(tm.samples_between_ticks(b, c, 48_000), 5_853);
        assert_eq!(tm.samples_between_ticks(a, c, 48_000), 11_707);
    }
}

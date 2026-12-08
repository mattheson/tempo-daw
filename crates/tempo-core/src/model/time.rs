//! Musical tick timebase ([`PPQN`], [`Tick`]) and tempo-to-sample conversions ([`TempoMap`]).

use std::ops::{Add, Sub};

/// High-resolution pulses per quarter note (`960_000`).
///
/// Divides evenly by 2, 3, 4, 5, 6, 8, 12, 16, 32, and standard audio sample rates at 120 BPM.
pub const PPQN: i64 = 960_000;

/// Signed musical time position or duration in integer ticks ([`PPQN`] per quarter note).
///
/// [`Add`] and [`Sub`] saturate rather than overflow.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Tick(pub i64);

impl Tick {
    pub const ZERO: Self = Self(0);
    pub const BEAT: Self = Self(PPQN);

    /// Convert quarter-note beats to the nearest [`Tick`].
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

    /// Return the 1-indexed `(bar, beat, sixteenth)` position in 4/4 time.
    ///
    /// Negative ticks clamp to [`Tick::ZERO`] (`(1, 1, 1)`).
    pub fn bar_beat_sixteenth(self) -> (u32, u32, u32) {
        let ticks = self.0.max(0);
        let sixteenth_ticks = PPQN / 4;
        let total_sixteenths = (ticks / sixteenth_ticks) as u64;
        let bar = (total_sixteenths / 16) as u32 + 1;
        let beat = ((total_sixteenths / 4) % 4) as u32 + 1;
        let sixteenth = (total_sixteenths % 4) as u32 + 1;
        (bar, beat, sixteenth)
    }

    /// Snap this tick to the nearest multiple of `step` (halfway ties round away from zero).
    ///
    /// Returns `self` unchanged if `step <= Tick::ZERO`.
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

/// Converts between musical [`Tick`]s, wall-clock seconds, and audio sample counts.
#[derive(Clone, Debug)]
pub struct TempoMap {
    /// Tempo in beats per minute (`20.0..=400.0` when constructed via [`TempoMap::constant`]).
    pub bpm: f64,
}

impl TempoMap {
    /// Create a constant-tempo map, clamping finite values to `20.0..=400.0` BPM.
    ///
    /// Non-finite inputs fall back to `120.0` BPM.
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

    /// Convert a musical position to a rounded sample index (`u64`) at `sample_rate` Hz.
    ///
    /// Negative ticks clamp to `0`.
    pub fn tick_to_samples(&self, tick: Tick, sample_rate: u32) -> u64 {
        (self.tick_to_seconds(tick).max(0.0) * sample_rate as f64).round() as u64
    }

    /// Convert a sample count at `sample_rate` Hz (clamped to `>= 1`) to a [`Tick`].
    pub fn samples_to_tick(&self, samples: u64, sample_rate: u32) -> Tick {
        self.seconds_to_tick(samples as f64 / sample_rate.max(1) as f64)
    }

    /// Signed sample delta between two quantized absolute timeline positions at `sample_rate` Hz.
    ///
    /// Computed as `tick_to_samples(end) - tick_to_samples(start)` so repeated splits and trims
    /// telescope with zero cumulative rounding drift at fixed tempo and sample rate.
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
}

//! Musical tick timebase ([`PPQN`], [`Tick`]), sample-rate-typed frame counters ([`Sample`],
//! [`AssetSample`]), and tempo conversions ([`TempoMap`]).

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
    pub fn bar_beat_sixteenth(self) -> (u64, u32, u32) {
        let ticks = self.0.max(0);
        let sixteenth_ticks = PPQN / 4;
        let total_sixteenths = (ticks / sixteenth_ticks) as u64;
        let bar = total_sixteenths / 16 + 1;
        let beat = ((total_sixteenths / 4) % 4) as u32 + 1;
        let sixteenth = (total_sixteenths % 4) as u32 + 1;
        (bar, beat, sixteenth)
    }

    /// Snap this tick to the nearest multiple of `step` (halfway ties round away from zero),
    /// saturating to [`i64::MIN`]..=[`i64::MAX`].
    ///
    /// Returns `self` unchanged if `step <= Tick::ZERO`.
    pub fn snap_to(self, step: Tick) -> Self {
        if step.0 <= 0 {
            return self;
        }
        let s = i128::from(step.0);
        let half = s / 2;
        let v = i128::from(self.0);
        let snapped = if v >= 0 {
            ((v + half) / s) * s
        } else {
            ((v - half) / s) * s
        };
        Self(snapped.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64)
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

/// Frame position or count at the **output audio device's** sample rate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Sample(pub u64);

impl Sample {
    pub const ZERO: Self = Self(0);

    #[inline]
    pub const fn as_u64(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn saturating_add(self, rhs: Self) -> Self {
        Self(self.0.saturating_add(rhs.0))
    }

    #[inline]
    pub const fn saturating_sub(self, rhs: Self) -> Self {
        Self(self.0.saturating_sub(rhs.0))
    }
}

/// Frame position or offset at an **audio asset's native** sample rate.
///
/// Distinct from [`Sample`] so source-file offsets cannot be confused with output-device positions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AssetSample(pub u64);

impl AssetSample {
    pub const ZERO: Self = Self(0);

    #[inline]
    pub const fn as_u64(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn saturating_sub(self, rhs: Self) -> Self {
        Self(self.0.saturating_sub(rhs.0))
    }

    /// Shift this frame offset by signed `delta`, clamping cleanly to `[0, eof]`.
    #[inline]
    pub fn shifted_clamped(self, delta: i128, eof: Self) -> Self {
        Self(i128::from(self.0).saturating_add(delta).clamp(0, i128::from(eof.0)) as u64)
    }
}

/// Minimum supported project tempo in BPM.
pub const MIN_BPM: f64 = 20.0;
/// Maximum supported project tempo in BPM.
pub const MAX_BPM: f64 = 400.0;

/// Converts between musical [`Tick`]s, wall-clock seconds, and sample counts ([`Sample`] /
/// [`AssetSample`]).
#[derive(Clone, Debug)]
pub struct TempoMap {
    bpm: f64,
}

impl TempoMap {
    /// Create a constant-tempo map, clamping finite values to [`MIN_BPM`]..=[`MAX_BPM`].
    ///
    /// Non-finite inputs fall back to `120.0` BPM.
    pub fn constant(bpm: f64) -> Self {
        let bpm = if bpm.is_finite() {
            bpm.clamp(MIN_BPM, MAX_BPM)
        } else {
            120.0
        };
        Self { bpm }
    }

    /// Current tempo in beats per minute (guaranteed finite and in [`MIN_BPM`]..=[`MAX_BPM`]).
    #[inline]
    pub fn bpm(&self) -> f64 {
        self.bpm
    }

    /// Update tempo in BPM (clamped to [`MIN_BPM`]..=[`MAX_BPM`]).
    ///
    /// Returns `false` if `bpm` is non-finite or unchanged within `1e-6` BPM.
    pub fn set_bpm(&mut self, bpm: f64) -> bool {
        if !bpm.is_finite() {
            return false;
        }
        let clamped = bpm.clamp(MIN_BPM, MAX_BPM);
        if (self.bpm - clamped).abs() < 1e-6 {
            return false;
        }
        self.bpm = clamped;
        true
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

    /// Convert a musical position to a rounded output [`Sample`] at `output_sample_rate` Hz.
    ///
    /// Negative ticks clamp to [`Sample::ZERO`].
    pub fn tick_to_samples(&self, tick: Tick, output_sample_rate: u32) -> Sample {
        Sample(self.tick_to_frames(tick, output_sample_rate))
    }

    /// Convert an output [`Sample`] count at `output_sample_rate` Hz (clamped `>= 1`) to a [`Tick`].
    pub fn samples_to_tick(&self, samples: Sample, output_sample_rate: u32) -> Tick {
        self.seconds_to_tick(samples.0 as f64 / output_sample_rate.max(1) as f64)
    }

    /// Convert a musical position to a rounded [`AssetSample`] at `asset_sample_rate` Hz.
    ///
    /// Negative ticks clamp to [`AssetSample::ZERO`].
    pub fn tick_to_asset_samples(&self, tick: Tick, asset_sample_rate: u32) -> AssetSample {
        AssetSample(self.tick_to_frames(tick, asset_sample_rate))
    }

    /// Convert an [`AssetSample`] count at `asset_sample_rate` Hz (clamped `>= 1`) to a [`Tick`].
    pub fn asset_samples_to_tick(&self, samples: AssetSample, asset_sample_rate: u32) -> Tick {
        self.seconds_to_tick(samples.0 as f64 / asset_sample_rate.max(1) as f64)
    }

    /// Signed sample delta between two quantized absolute timeline positions at `sample_rate` Hz.
    ///
    /// Computed as `tick_to_frames(end) - tick_to_frames(start)` so repeated splits and trims
    /// telescope with zero cumulative rounding drift at fixed tempo and sample rate.
    pub fn samples_between_ticks(&self, start: Tick, end: Tick, sample_rate: u32) -> i128 {
        let s0 = self.tick_to_frames(start, sample_rate);
        let s1 = self.tick_to_frames(end, sample_rate);
        i128::from(s1) - i128::from(s0)
    }

    fn tick_to_frames(&self, tick: Tick, sample_rate: u32) -> u64 {
        (self.tick_to_seconds(tick).max(0.0) * sample_rate as f64).round() as u64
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
        assert_eq!(
            Tick::from_beats(0.12).snap_to(Tick::from_beats(0.25)),
            Tick::ZERO
        );
    }

    #[test]
    fn tempo_map_telescopes_sample_deltas_and_preserves_units() {
        let tempo = TempoMap::constant(120.0);
        assert_eq!(tempo.tick_to_samples(Tick::BEAT, 48_000), Sample(24_000));
        assert_eq!(
            tempo.tick_to_asset_samples(Tick::BEAT, 44_100),
            AssetSample(22_050)
        );
        assert_eq!(
            tempo.samples_to_tick(Sample(48_000), 48_000),
            Tick::from_beats(2.0)
        );
        assert_eq!(
            tempo.asset_samples_to_tick(AssetSample(44_100), 44_100),
            Tick::from_beats(2.0)
        );
        assert_eq!(
            AssetSample(100).shifted_clamped(-250, AssetSample(500)),
            AssetSample::ZERO
        );
        assert_eq!(
            AssetSample(400).shifted_clamped(250, AssetSample(500)),
            AssetSample(500)
        );
        // Extreme boundaries must not overflow in debug builds.
        assert_eq!(
            AssetSample(1).shifted_clamped(i128::MAX, AssetSample(500)),
            AssetSample(500)
        );
        assert_eq!(Tick(i64::MAX).snap_to(Tick(2)), Tick(i64::MAX));
        assert_eq!(Tick(i64::MIN).snap_to(Tick(2)), Tick(i64::MIN));
        let (bar, beat, sixteenth) = Tick(i64::MAX).bar_beat_sixteenth();
        assert!(bar > u64::from(u32::MAX));
        assert!((1..=4).contains(&beat));
        assert!((1..=4).contains(&sixteenth));
    }
}

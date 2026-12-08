//! Main-thread stereo meter ballistics ([`MeterBallistics`]) and per-track/master meter bank
//! ([`MeterBank`]) fed from [`Telemetry`].

use std::time::Instant;

use tempo_core::{MeterReading, Telemetry, db_to_linear};

const METER_FALLOFF_DB_PER_SEC: f32 = 30.0;
const PEAK_HOLD_SECONDS: f32 = 0.65;
const PEAK_HOLD_FALLOFF_DB_PER_SEC: f32 = 18.0;

/// Main-thread ballistic smoothing state for one stereo channel pair (peak, RMS, and peak hold).
///
/// All level fields are **linear amplitudes** (`>= 0.0`, where `1.0` equals `0 dBFS`); UI renderers
/// map them to display height via [`tempo_core::linear_to_meter_norm`].
#[derive(Clone, Copy, Debug, Default)]
pub struct MeterBallistics {
    pub peak_l: f32,
    pub peak_r: f32,
    pub rms_l: f32,
    pub rms_r: f32,
    pub hold_l: f32,
    pub hold_r: f32,
    hold_timer_l: f32,
    hold_timer_r: f32,
}

impl MeterBallistics {
    /// Advance peak/RMS decay (`30 dB/s`) and peak-hold (`0.65 s` hold, then `18 dB/s` falloff)
    /// from raw linear [`MeterReading`] over frame delta `dt_sec` (seconds, clamped to `[0.0, 0.1]`).
    pub fn update(&mut self, reading: MeterReading, dt_sec: f32) {
        let dt = dt_sec.clamp(0.0, 0.1);
        let decay = db_to_linear(-METER_FALLOFF_DB_PER_SEC * dt);
        let hold_decay = db_to_linear(-PEAK_HOLD_FALLOFF_DB_PER_SEC * dt);

        self.peak_l = reading.peak_l.max(self.peak_l * decay);
        self.peak_r = reading.peak_r.max(self.peak_r * decay);
        self.rms_l = reading.rms_l.max(self.rms_l * decay);
        self.rms_r = reading.rms_r.max(self.rms_r * decay);

        update_hold(
            &mut self.hold_l,
            &mut self.hold_timer_l,
            reading.peak_l,
            dt,
            hold_decay,
        );
        update_hold(
            &mut self.hold_r,
            &mut self.hold_timer_r,
            reading.peak_r,
            dt,
            hold_decay,
        );

        // Flush below -66 dBFS (~5e-4 linear) so idle meters settle cleanly to zero.
        for level in [
            &mut self.peak_l,
            &mut self.peak_r,
            &mut self.rms_l,
            &mut self.rms_r,
            &mut self.hold_l,
            &mut self.hold_r,
        ] {
            if *level < 5e-4 {
                *level = 0.0;
            }
        }
    }

    /// Returns `true` while any peak or hold bar remains above the idle floor.
    pub fn is_active(&self) -> bool {
        self.peak_l > 0.0 || self.peak_r > 0.0 || self.hold_l > 0.0 || self.hold_r > 0.0
    }
}

fn update_hold(hold: &mut f32, timer: &mut f32, sample_peak: f32, dt: f32, hold_decay: f32) {
    if sample_peak >= *hold {
        *hold = sample_peak;
        *timer = PEAK_HOLD_SECONDS;
    } else if *timer > 0.0 {
        *timer = (*timer - dt).max(0.0);
    } else {
        *hold *= hold_decay;
    }
}

/// Main-thread bank of per-track and master [`MeterBallistics`] plus latched master clip state.
pub(super) struct MeterBank {
    track_meters: Vec<MeterBallistics>,
    master_meter: MeterBallistics,
    master_clipped: bool,
    last_tick: Instant,
}

impl MeterBank {
    pub fn new(track_count: usize) -> Self {
        Self {
            track_meters: vec![MeterBallistics::default(); track_count],
            master_meter: MeterBallistics::default(),
            master_clipped: false,
            last_tick: Instant::now(),
        }
    }

    /// Elapsed seconds since the previous display tick, advancing the internal timestamp.
    pub fn dt_since(&mut self, now: Instant) -> f32 {
        let dt_sec = now.duration_since(self.last_tick).as_secs_f32();
        self.last_tick = now;
        dt_sec
    }

    fn resize(&mut self, track_count: usize) {
        if self.track_meters.len() != track_count {
            self.track_meters
                .resize(track_count, MeterBallistics::default());
        }
    }

    /// Drain atomic [`Telemetry`] readings from the audio thread and advance ballistics by `dt_sec`
    /// seconds.
    pub fn update_from_telemetry(&mut self, telemetry: &Telemetry, track_count: usize, dt_sec: f32) {
        self.resize(track_count);
        for (idx, meter) in self.track_meters.iter_mut().enumerate() {
            meter.update(telemetry.take_track_meter(idx), dt_sec);
        }
        self.master_meter
            .update(telemetry.take_master_meter(), dt_sec);
        if telemetry.take_clipped() {
            self.master_clipped = true;
        }
    }

    /// Decay all meters toward silence by `dt_sec` seconds when audio output is offline.
    pub fn update_silent(&mut self, track_count: usize, dt_sec: f32) {
        self.resize(track_count);
        for meter in &mut self.track_meters {
            meter.update(MeterReading::default(), dt_sec);
        }
        self.master_meter.update(MeterReading::default(), dt_sec);
    }

    pub fn track(&self, track_idx: usize) -> MeterBallistics {
        self.track_meters
            .get(track_idx)
            .copied()
            .unwrap_or_default()
    }

    pub fn master(&self) -> MeterBallistics {
        self.master_meter
    }

    pub fn master_clipped(&self) -> bool {
        self.master_clipped
    }

    pub fn clear_master_clip(&mut self) {
        self.master_clipped = false;
    }

    pub fn is_active(&self) -> bool {
        self.master_meter.is_active() || self.track_meters.iter().any(MeterBallistics::is_active)
    }
}

use tempo_model::{LoopRegion, TempoMap, Tick};

use crate::control::TransportCommand;
use crate::telemetry::TransportTelemetry;

/// Cap forward extrapolation between audio callbacks to prevent runaway on audio stalls.
pub(crate) const MAX_EXTRAPOLATION_SEC: f64 = 0.03;
/// Cap backward latency compensation against broken or virtual driver timestamps.
pub(crate) const MAX_OUTPUT_LATENCY_NS: u64 = 500_000_000;
const MAX_OUTPUT_LATENCY_SEC: f64 = MAX_OUTPUT_LATENCY_NS as f64 * 1e-9;

/// Pure, hardware-independent playhead estimator converting audio-thread `TransportTelemetry`
/// (stamped with its audible presentation time) into a smooth, monotonic UI `Tick`.
pub struct PlayheadEstimator {
    sample_rate: u32,
    last_interpolated_samples: f64,
    last_telemetry_bpm: f64,
}

impl PlayheadEstimator {
    pub fn new(sample_rate: u32, initial_bpm: f64) -> Self {
        Self {
            sample_rate: sample_rate.max(1),
            last_interpolated_samples: 0.0,
            last_telemetry_bpm: initial_bpm,
        }
    }

    pub fn on_seek(&mut self, sample: u64, bpm: f64) {
        self.last_interpolated_samples = sample as f64;
        self.last_telemetry_bpm = bpm;
    }

    pub fn estimate_tick(
        &mut self,
        snap: TransportTelemetry,
        now_ns: u64,
        transport_cmd: TransportCommand,
        tempo: &TempoMap,
        loop_region: &LoopRegion,
    ) -> Tick {
        if snap.applied_seek_gen != transport_cmd.seek_gen {
            return if transport_cmd.seek_bpm > 0.0 {
                TempoMap::constant(transport_cmd.seek_bpm)
                    .samples_to_tick(transport_cmd.seek_sample, self.sample_rate)
            } else {
                tempo.samples_to_tick(transport_cmd.seek_sample, self.sample_rate)
            };
        }

        let effective_bpm = if snap.bpm > 0.0 && snap.bpm.is_finite() {
            snap.bpm
        } else {
            tempo.bpm
        };
        if (effective_bpm - self.last_telemetry_bpm).abs() > 1e-6 {
            if self.last_telemetry_bpm > 0.0 {
                self.last_interpolated_samples *= self.last_telemetry_bpm / effective_bpm;
            } else {
                self.last_interpolated_samples = snap.playhead_samples as f64;
            }
            self.last_telemetry_bpm = effective_bpm;
        }
        let snap_tempo = TempoMap::constant(effective_bpm);

        let loop_start = snap_tempo.tick_to_samples(loop_region.start, self.sample_rate);
        let loop_end = snap_tempo.tick_to_samples(loop_region.end, self.sample_rate);
        let looping = loop_region.enabled && loop_end > loop_start;

        let samples_f = if snap.is_playing && transport_cmd.playing {
            // `snap.host_time_ns` is when `snap.playhead_samples` (end of the rendered buffer)
            // reaches the DAC, so `dt_sec` is typically negative (output latency + remaining
            // buffer duration) and climbs slightly positive only if the next callback is late.
            let dt_sec = ((now_ns as i128 - snap.host_time_ns as i128) as f64 * 1e-9)
                .clamp(-(MAX_OUTPUT_LATENCY_SEC + 0.1), MAX_EXTRAPOLATION_SEC);
            let raw_dt_samples = dt_sec * self.sample_rate as f64;
            // Never step backward before playback started (prevents wrapping to `loop_end` during
            // initial Bluetooth/hardware output latency before the first sample reaches the DAC).
            let effective_dt = raw_dt_samples.max(-(snap.rendered_samples as f64));

            let mut audible = (snap.playhead_samples as f64 + effective_dt).max(0.0);
            if looping && snap.playhead_samples < loop_end {
                let loop_len = (loop_end - loop_start) as f64;
                if audible >= loop_end as f64 {
                    audible = loop_start as f64 + (audible - loop_start as f64).rem_euclid(loop_len);
                } else if snap.playhead_samples as f64 + effective_dt < loop_start as f64
                    && snap.has_wrapped_loop
                {
                    let shifted = (snap.playhead_samples as f64 + effective_dt) - loop_start as f64;
                    audible = loop_start as f64 + shifted.rem_euclid(loop_len);
                }
            }

            let in_loop = looping && audible >= loop_start as f64 && audible < loop_end as f64;
            if in_loop
                && self.last_interpolated_samples >= loop_start as f64
                && self.last_interpolated_samples < loop_end as f64
            {
                // Advance monotonically on the loop circle while ignoring small backward jitter.
                let loop_len = (loop_end - loop_start) as f64;
                let fwd = (audible - self.last_interpolated_samples).rem_euclid(loop_len);
                if fwd > 0.0 && fwd < loop_len * 0.75 {
                    self.last_interpolated_samples = audible;
                }
            } else if audible > self.last_interpolated_samples {
                self.last_interpolated_samples = audible;
            }
            self.last_interpolated_samples
        } else {
            self.last_interpolated_samples = snap.playhead_samples as f64;
            self.last_interpolated_samples
        };

        snap_tempo.seconds_to_tick(samples_f / self.sample_rate as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 48_000;
    const MS: u64 = 1_000_000;

    #[test]
    fn output_latency_parks_playhead_at_start_until_audio_reaches_dac() {
        let tempo = TempoMap::constant(120.0); // 1 beat = 0.5s = 24,000 samples
        let loop_region = LoopRegion {
            start: Tick::ZERO,
            end: Tick::ZERO,
            enabled: false,
        };
        let cmd = TransportCommand {
            playing: true,
            seek_sample: 0,
            seek_gen: 1,
            seek_bpm: 120.0,
        };
        let mut est = PlayheadEstimator::new(SR, 120.0);
        est.on_seek(0, 120.0);

        // Simulate 150 ms AirPods output latency + 512-frame (~10.67 ms) buffer.
        let latency_ns = 150 * MS;
        let buf_frames = 512u64;
        let buf_ns = (buf_frames * 1_000_000_000) / SR as u64;

        // Callback at t = 100 ms renders samples 0..512 (audible at t = 250..260.67 ms).
        let snap0 = TransportTelemetry {
            playhead_samples: buf_frames,
            host_time_ns: 100 * MS + latency_ns + buf_ns,
            applied_seek_gen: 1,
            bpm: 120.0,
            rendered_samples: buf_frames,
            has_wrapped_loop: false,
            is_playing: true,
        };
        // At t = 105 ms (145 ms before sound reaches DAC), playhead stays cleanly at 0.
        assert_eq!(
            est.estimate_tick(snap0, 105 * MS, cmd, &tempo, &loop_region),
            Tick::ZERO
        );

        // At t = 350 ms (after 250 ms of callbacks = 12,000 rendered samples), sound at DAC is 100 ms = 4,800 samples = 0.2 beats.
        let rendered = 12_000u64;
        let snap1 = TransportTelemetry {
            playhead_samples: rendered,
            host_time_ns: 350 * MS + latency_ns,
            applied_seek_gen: 1,
            bpm: 120.0,
            rendered_samples: rendered,
            has_wrapped_loop: false,
            is_playing: true,
        };
        let tick = est.estimate_tick(snap1, 350 * MS, cmd, &tempo, &loop_region);
        assert!(
            (tick.to_beats() - 0.2).abs() < 0.002,
            "expected 0.2 beats audible, got {}",
            tick.to_beats()
        );
    }

    #[test]
    fn micro_loop_with_high_output_latency_never_wraps_backward_at_startup_and_wraps_on_time() {
        let tempo = TempoMap::constant(120.0);
        // 200 ms micro-loop [0, 0.4 beats) = [0, 9,600 samples) with 250 ms Bluetooth latency (12,000 samples).
        let loop_region = LoopRegion {
            start: Tick::ZERO,
            end: Tick::from_beats(0.4),
            enabled: true,
        };
        let cmd = TransportCommand {
            playing: true,
            seek_sample: 0,
            seek_gen: 1,
            seek_bpm: 120.0,
        };
        let mut est = PlayheadEstimator::new(SR, 120.0);
        est.on_seek(0, 120.0);

        let latency_ns = 250 * MS;
        // At t = 210 ms, the audio thread already wrapped once (rendered 10,080 samples -> pos 480),
        // yet the first sample won't hit the DAC until t = 250 ms!
        let snap_pre_dac = TransportTelemetry {
            playhead_samples: 480,
            host_time_ns: 210 * MS + latency_ns,
            applied_seek_gen: 1,
            bpm: 120.0,
            rendered_samples: 10_080,
            has_wrapped_loop: true,
            is_playing: true,
        };
        assert_eq!(
            est.estimate_tick(snap_pre_dac, 210 * MS, cmd, &tempo, &loop_region),
            Tick::ZERO
        );

        // At t = 350 ms (100 ms into audible playback = 4,800 samples = 0.2 beats):
        // audio thread has rendered 350 ms = 16,800 samples -> 16,800 % 9,600 = 7,200.
        let snap_mid = TransportTelemetry {
            playhead_samples: 7_200,
            host_time_ns: 350 * MS + latency_ns,
            applied_seek_gen: 1,
            bpm: 120.0,
            rendered_samples: 16_800,
            has_wrapped_loop: true,
            is_playing: true,
        };
        let t_mid = est.estimate_tick(snap_mid, 350 * MS, cmd, &tempo, &loop_region);
        assert!(
            (t_mid.to_beats() - 0.2).abs() < 0.002,
            "expected 0.2 beats audible, got {}",
            t_mid.to_beats()
        );

        // At t = 460 ms (210 ms audible = 10 ms past first loop wrap = 480 samples = 0.02 beats):
        // audio thread has rendered 460 ms = 22,080 samples -> 22,080 % 9,600 = 2,880.
        let snap_wrapped = TransportTelemetry {
            playhead_samples: 2_880,
            host_time_ns: 460 * MS + latency_ns,
            applied_seek_gen: 1,
            bpm: 120.0,
            rendered_samples: 22_080,
            has_wrapped_loop: true,
            is_playing: true,
        };
        let t_wrap = est.estimate_tick(snap_wrapped, 460 * MS, cmd, &tempo, &loop_region);
        assert!(
            (t_wrap.to_beats() - 0.02).abs() < 0.002,
            "expected 0.02 beats audible after wrap, got {}",
            t_wrap.to_beats()
        );
    }

    #[test]
    fn playback_starting_before_loop_stays_linear_until_actual_wrap() {
        let tempo = TempoMap::constant(120.0);
        // Loop [1.0, 2.0 beats) = [24,000, 48,000 samples); playback starts at 0 with 150 ms latency (7,200 samples).
        let loop_region = LoopRegion {
            start: Tick::from_beats(1.0),
            end: Tick::from_beats(2.0),
            enabled: true,
        };
        let cmd = TransportCommand {
            playing: true,
            seek_sample: 0,
            seek_gen: 1,
            seek_bpm: 120.0,
        };
        let mut est = PlayheadEstimator::new(SR, 120.0);
        est.on_seek(0, 120.0);

        let latency_ns = 150 * MS;
        // Audio thread just entered the loop (pos = 25,000, has_wrapped_loop = false),
        // while audible audio at DAC is still 25,000 - 7,200 = 17,800 (before loop_start!).
        let snap_entering = TransportTelemetry {
            playhead_samples: 25_000,
            host_time_ns: 520 * MS + latency_ns,
            applied_seek_gen: 1,
            bpm: 120.0,
            rendered_samples: 25_000,
            has_wrapped_loop: false,
            is_playing: true,
        };
        let t_enter = est.estimate_tick(snap_entering, 520 * MS, cmd, &tempo, &loop_region);
        let expected_beats = 17_800.0 / 24_000.0;
        assert!(
            (t_enter.to_beats() - expected_beats).abs() < 0.002,
            "expected linear pre-loop {expected_beats} beats, got {}",
            t_enter.to_beats()
        );

        // After actually wrapping around loop_end (pos = 25,000, has_wrapped_loop = true),
        // audible audio is 7,200 samples before wrap = 41,800 samples (= 1.7417 beats).
        let snap_after_wrap = TransportTelemetry {
            playhead_samples: 25_000,
            host_time_ns: 1020 * MS + latency_ns,
            applied_seek_gen: 1,
            bpm: 120.0,
            rendered_samples: 49_000,
            has_wrapped_loop: true,
            is_playing: true,
        };
        let t_wrapped = est.estimate_tick(snap_after_wrap, 1020 * MS, cmd, &tempo, &loop_region);
        let expected_wrapped_beats = 41_800.0 / 24_000.0;
        assert!(
            (t_wrapped.to_beats() - expected_wrapped_beats).abs() < 0.002,
            "expected wrapped {expected_wrapped_beats} beats, got {}",
            t_wrapped.to_beats()
        );
    }
}

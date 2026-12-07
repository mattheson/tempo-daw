use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::Instant;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use tempo_dsp::{MAX_BLOCK_SIZE, StereoBuffer};
use tempo_model::{AssetStore, LoopRegion, Project, TempoMap, Tick};

use crate::control::{EngineControlTx, TransportCommand, engine_control};
use crate::engine::AudioEngine;
use crate::snapshot::ArrangementSnapshot;
use crate::telemetry::Telemetry;

/// Cap playhead extrapolation between audio callbacks to prevent runaway on audio stalls.
const MAX_EXTRAPOLATION_SEC: f64 = 0.03;

/// Control-thread handle owning the live `cpal::Stream` and wait-free SPSC control channel.
pub struct AudioHost {
    // Field order matters: `_stream` drops first (stopping the audio callback and dropping
    // `EngineControlRx`), then `control` drops the final `Arc<SharedControl>` on the control thread.
    _stream: Stream,
    control: EngineControlTx,
    sample_rate: u32,
    start_instant: Instant,
    telemetry: Arc<Telemetry>,
    transport_cmd: TransportCommand,
    last_interpolated_samples: f64,
    last_telemetry_bpm: f64,
}

impl AudioHost {
    pub fn start(project: &Project, assets: &AssetStore) -> Result<Self, String> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| "no default audio output device found".to_string())?;
        let supported = device
            .default_output_config()
            .map_err(|e| format!("failed to query default output config: {e}"))?;

        let sample_rate = supported.sample_rate().0;
        let out_channels = supported.channels() as usize;
        let sample_format = supported.sample_format();
        let config: StreamConfig = supported.into();

        let initial_snap = ArrangementSnapshot::from_project(project, assets, sample_rate);
        let (control_tx, control_rx) = engine_control(initial_snap);
        let telemetry = Arc::new(Telemetry::new());
        let start_instant = Instant::now();

        let mut engine = AudioEngine::new(sample_rate, control_rx, Arc::clone(&telemetry));
        let mut scratch = StereoBuffer::new();
        let cb_telemetry = Arc::clone(&telemetry);

        let err_fn = |err| {
            eprintln!("audio stream error: {err}");
        };

        let stream = match sample_format {
            SampleFormat::F32 => device.build_output_stream(
                &config,
                move |data: &mut [f32], _| {
                    run_audio_callback(
                        &cb_telemetry,
                        &mut engine,
                        &mut scratch,
                        start_instant,
                        data,
                        0.0,
                        out_channels,
                        StereoBuffer::write_interleaved,
                    );
                },
                err_fn,
                None,
            ),
            SampleFormat::I16 => device.build_output_stream(
                &config,
                move |data: &mut [i16], _| {
                    run_audio_callback(
                        &cb_telemetry,
                        &mut engine,
                        &mut scratch,
                        start_instant,
                        data,
                        0,
                        out_channels,
                        StereoBuffer::write_interleaved_i16,
                    );
                },
                err_fn,
                None,
            ),
            other => {
                return Err(format!("unsupported audio output sample format: {other:?}"));
            }
        }
        .map_err(|e| format!("failed to build audio output stream: {e}"))?;

        stream
            .play()
            .map_err(|e| format!("failed to start audio output stream: {e}"))?;

        Ok(Self {
            _stream: stream,
            control: control_tx,
            sample_rate,
            start_instant,
            telemetry,
            transport_cmd: TransportCommand {
                playing: false,
                seek_sample: 0,
                seek_gen: 0,
                seek_bpm: project.tempo.bpm,
            },
            last_interpolated_samples: 0.0,
            last_telemetry_bpm: project.tempo.bpm,
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn is_playing(&self) -> bool {
        self.transport_cmd.playing
    }

    pub fn telemetry(&self) -> &Telemetry {
        &self.telemetry
    }

    pub fn play(&mut self) {
        self.transport_cmd.playing = true;
        self.control.publish_transport(self.transport_cmd);
    }

    pub fn pause(&mut self) {
        self.transport_cmd.playing = false;
        self.control.publish_transport(self.transport_cmd);
        let snap = self.telemetry.read_transport();
        self.last_interpolated_samples = snap.playhead_samples as f64;
    }

    pub fn seek_tick(&mut self, tick: Tick, tempo: &TempoMap) {
        let sample = tempo.tick_to_samples(tick, self.sample_rate);
        self.transport_cmd.seek_sample = sample;
        self.transport_cmd.seek_gen = self.transport_cmd.seek_gen.wrapping_add(1);
        self.transport_cmd.seek_bpm = tempo.bpm;
        self.control.publish_transport(self.transport_cmd);
        self.last_interpolated_samples = sample as f64;
        self.last_telemetry_bpm = tempo.bpm;
    }

    /// Interpolated playhead tick using triple-buffered audio position + monotonic host timestamp.
    pub fn playhead_tick(&mut self, tempo: &TempoMap, loop_region: &LoopRegion) -> Tick {
        let snap = self.telemetry.read_transport();
        if snap.applied_seek_gen != self.transport_cmd.seek_gen {
            return if self.transport_cmd.seek_bpm > 0.0 {
                TempoMap::constant(self.transport_cmd.seek_bpm)
                    .samples_to_tick(self.transport_cmd.seek_sample, self.sample_rate)
            } else {
                tempo.samples_to_tick(self.transport_cmd.seek_sample, self.sample_rate)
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

        let samples_f = if snap.is_playing && self.transport_cmd.playing {
            let now_ns = self.start_instant.elapsed().as_nanos() as u64;
            let dt_sec = (now_ns.saturating_sub(snap.host_time_ns) as f64 * 1e-9)
                .clamp(0.0, MAX_EXTRAPOLATION_SEC);
            let mut extrapolated = snap.playhead_samples as f64 + dt_sec * self.sample_rate as f64;
            let in_loop = looping && snap.playhead_samples < loop_end;
            if in_loop && extrapolated >= loop_end as f64 {
                let loop_len = (loop_end - loop_start) as f64;
                extrapolated = loop_start as f64 + ((extrapolated - loop_start as f64) % loop_len);
            }

            if in_loop && self.last_interpolated_samples >= loop_start as f64
                && self.last_interpolated_samples < loop_end as f64
            {
                // Advance monotonically on the loop circle while ignoring small backward jitter
                // (including when UI extrapolation crossed `loop_end` ahead of the callback).
                let loop_len = (loop_end - loop_start) as f64;
                let fwd = (extrapolated - self.last_interpolated_samples).rem_euclid(loop_len);
                if fwd > 0.0 && fwd < loop_len * 0.75 {
                    self.last_interpolated_samples = extrapolated;
                }
            } else if extrapolated > self.last_interpolated_samples {
                self.last_interpolated_samples = extrapolated;
            }
            self.last_interpolated_samples
        } else {
            self.last_interpolated_samples = snap.playhead_samples as f64;
            self.last_interpolated_samples
        };

        snap_tempo.seconds_to_tick(samples_f / self.sample_rate.max(1) as f64)
    }

    /// Reclaim and drop any retired `ArrangementSnapshot` once the audio thread has swapped past it.
    pub fn reclaim_retired(&mut self) {
        self.control.reclaim_snapshot();
    }

    /// Compile a fresh `ArrangementSnapshot` from `project` and publish it to the audio thread.
    /// Always succeeds immediately (latest-state-wins) and drops any displaced/retired snapshot here.
    pub fn sync_project(&mut self, project: &Project, assets: &AssetStore) {
        let snap = ArrangementSnapshot::from_project(project, assets, self.sample_rate);
        self.control.publish_snapshot(snap);
    }
}

#[allow(clippy::too_many_arguments)]
fn run_audio_callback<T: Copy>(
    telemetry: &Telemetry,
    engine: &mut AudioEngine,
    scratch: &mut StereoBuffer,
    start_instant: Instant,
    data: &mut [T],
    silence: T,
    out_channels: usize,
    write_interleaved: fn(&StereoBuffer, usize, &mut [T], usize),
) {
    // Latch permanent silent fail-safe after any panic so unwound engine state is never re-entered.
    if telemetry.faulted() || out_channels == 0 {
        data.fill(silence);
        return;
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        let chunk_samples = MAX_BLOCK_SIZE * out_channels;
        for chunk in data.chunks_mut(chunk_samples) {
            let frames = chunk.len() / out_channels;
            engine.process(scratch, frames);
            write_interleaved(scratch, frames, chunk, out_channels);
        }
        engine.publish_transport(start_instant.elapsed().as_nanos() as u64);
    }));
    if result.is_err() {
        data.fill(silence);
        telemetry.set_faulted();
    }
}

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::Instant;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use rtrb::{Producer, RingBuffer};
use tempo_dsp::{MAX_BLOCK_SIZE, StereoBuffer};
use tempo_model::{AssetStore, LoopRegion, Project, TempoMap, Tick};

use crate::engine::{AudioEngine, EngineCommand};
use crate::gc::{Collector, GcHandle, RtBox};
use crate::snapshot::ArrangementSnapshot;
use crate::telemetry::Telemetry;

const CMD_QUEUE_CAP: usize = 64;
/// Cap playhead extrapolation between audio callbacks to prevent runaway on audio stalls.
const MAX_EXTRAPOLATION_SEC: f64 = 0.03;

/// Control-thread handle owning the live `cpal::Stream`, lock-free command queue, and RT garbage collector.
pub struct AudioHost {
    // Field order matters: `_stream` must drop before `collector` so the audio callback stops before GC closes.
    _stream: Stream,
    collector: Collector,
    gc_handle: GcHandle,
    sample_rate: u32,
    start_instant: Instant,
    cmd_tx: Producer<EngineCommand>,
    telemetry: Arc<Telemetry>,
    playing: bool,
    seek_gen: u64,
    last_seek_sample: u64,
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

        let (cmd_tx, cmd_rx) = RingBuffer::new(CMD_QUEUE_CAP);
        let collector = Collector::new();
        let gc_handle = collector.handle();
        let telemetry = Arc::new(Telemetry::new());
        let start_instant = Instant::now();

        let initial_snap = RtBox::new(
            &gc_handle,
            ArrangementSnapshot::from_project(project, assets, sample_rate),
        );
        let mut engine = AudioEngine::new(
            sample_rate,
            initial_snap,
            cmd_rx,
            Arc::clone(&telemetry),
        );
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
            collector,
            gc_handle,
            sample_rate,
            start_instant,
            cmd_tx,
            telemetry,
            playing: false,
            seek_gen: 0,
            last_seek_sample: 0,
            last_interpolated_samples: 0.0,
            last_telemetry_bpm: project.tempo.bpm,
        })
    }

    pub fn gc_handle(&self) -> GcHandle {
        self.gc_handle.clone()
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    pub fn telemetry(&self) -> &Telemetry {
        &self.telemetry
    }

    pub fn play(&mut self) -> bool {
        if self.cmd_tx.push(EngineCommand::Play).is_ok() {
            self.playing = true;
            true
        } else {
            false
        }
    }

    pub fn pause(&mut self) -> bool {
        if self.cmd_tx.push(EngineCommand::Pause).is_ok() {
            self.playing = false;
            let snap = self.telemetry.read_transport();
            self.last_interpolated_samples = snap.playhead_samples as f64;
            true
        } else {
            false
        }
    }

    pub fn seek_tick(&mut self, tick: Tick, tempo: &TempoMap) -> bool {
        let sample = tempo.tick_to_samples(tick, self.sample_rate);
        let next_gen = self.seek_gen.wrapping_add(1);
        if self
            .cmd_tx
            .push(EngineCommand::Seek {
                sample,
                generation: next_gen,
            })
            .is_ok()
        {
            self.seek_gen = next_gen;
            self.last_seek_sample = sample;
            self.last_interpolated_samples = sample as f64;
            true
        } else {
            false
        }
    }

    /// Interpolated playhead tick using triple-buffered audio position + monotonic host timestamp.
    pub fn playhead_tick(&mut self, tempo: &TempoMap, loop_region: &LoopRegion) -> Tick {
        let snap = self.telemetry.read_transport();
        if snap.applied_seek_gen != self.seek_gen {
            return tempo.samples_to_tick(self.last_seek_sample, self.sample_rate);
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

        let samples_f = if snap.is_playing && self.playing {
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

    /// Free all retired RT allocations (`RtBox`/`RtArc`) on the control thread.
    // TODO: Move `Collector` onto a background reaper thread (or trigger collection on the
    // worker pool from the UI thread after swaps) once hosted plugins or heavyweight DSP
    // nodes make `Drop` expensive enough to hitch UI frames. Never signal workers from the
    // RT audio thread.
    pub fn collect_garbage(&mut self) {
        self.collector.collect();
    }

    /// Compile a fresh `ArrangementSnapshot` from `project` and swap it onto the audio thread.
    /// Returns `false` if the command queue is momentarily full so the caller can retry next frame.
    pub fn sync_project(&mut self, project: &Project, assets: &AssetStore) -> bool {
        self.collect_garbage();
        if self.cmd_tx.is_full() {
            return false;
        }
        let snap = RtBox::new(
            &self.gc_handle,
            ArrangementSnapshot::from_project(project, assets, self.sample_rate),
        );
        self.cmd_tx.push(EngineCommand::SwapSnapshot(snap)).is_ok()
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

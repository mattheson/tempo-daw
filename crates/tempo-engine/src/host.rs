use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::Instant;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use rtrb::{Consumer, Producer, RingBuffer};
use tempo_dsp::{AudioBuffer, MAX_BLOCK_SIZE};
use tempo_model::{LoopRegion, Project, TempoMap, Tick};

use crate::engine::{AudioEngine, EngineCommand};
use crate::snapshot::ArrangementSnapshot;
use crate::telemetry::Telemetry;

const CMD_QUEUE_CAP: usize = 64;
const DROP_QUEUE_CAP: usize = 64;
/// Cap playhead extrapolation between audio callbacks to prevent runaway on audio stalls.
const MAX_EXTRAPOLATION_SEC: f64 = 0.03;

/// Control-thread handle owning the live `cpal::Stream` and lock-free queues to `AudioEngine`.
pub struct AudioHost {
    _stream: Stream,
    sample_rate: u32,
    start_instant: Instant,
    cmd_tx: Producer<EngineCommand>,
    drop_rx: Consumer<Box<ArrangementSnapshot>>,
    telemetry: Arc<Telemetry>,
    playing: bool,
    seek_gen: u64,
    last_seek_sample: u64,
    last_interpolated_samples: f64,
}

impl AudioHost {
    pub fn start(project: &Project) -> Result<Self, String> {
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
        let (drop_tx, drop_rx) = RingBuffer::new(DROP_QUEUE_CAP);
        let telemetry = Arc::new(Telemetry::new());
        let start_instant = Instant::now();

        let initial_snap = Box::new(ArrangementSnapshot::from_project(project, sample_rate));
        let mut engine = AudioEngine::new(
            sample_rate,
            initial_snap,
            cmd_rx,
            drop_tx,
            Arc::clone(&telemetry),
        );
        let mut scratch = AudioBuffer::stereo(MAX_BLOCK_SIZE);
        let err_telemetry = Arc::clone(&telemetry);

        let err_fn = |err| {
            eprintln!("audio stream error: {err}");
        };

        let stream = match sample_format {
            SampleFormat::F32 => device.build_output_stream(
                &config,
                move |data: &mut [f32], _| {
                    let result = catch_unwind(AssertUnwindSafe(|| {
                        render_interleaved_f32(&mut engine, &mut scratch, data, out_channels);
                        engine.publish_transport(start_instant.elapsed().as_nanos() as u64);
                    }));
                    if result.is_err() {
                        data.fill(0.0);
                        err_telemetry.set_faulted();
                    }
                },
                err_fn,
                None,
            ),
            SampleFormat::I16 => device.build_output_stream(
                &config,
                move |data: &mut [i16], _| {
                    let mut f32_chunk = [0.0f32; MAX_BLOCK_SIZE * 2];
                    let result = catch_unwind(AssertUnwindSafe(|| {
                        render_interleaved_i16(
                            &mut engine,
                            &mut scratch,
                            &mut f32_chunk,
                            data,
                            out_channels,
                        );
                        engine.publish_transport(start_instant.elapsed().as_nanos() as u64);
                    }));
                    if result.is_err() {
                        data.fill(0);
                        err_telemetry.set_faulted();
                    }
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

        let mut host = Self {
            _stream: stream,
            sample_rate,
            start_instant,
            cmd_tx,
            drop_rx,
            telemetry,
            playing: false,
            seek_gen: 0,
            last_seek_sample: 0,
            last_interpolated_samples: 0.0,
        };
        host.seek_tick(project.playhead, &project.tempo);
        Ok(host)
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

    pub fn play(&mut self) {
        if self.cmd_tx.push(EngineCommand::Play).is_ok() {
            self.playing = true;
        }
    }

    pub fn pause(&mut self) {
        if self.cmd_tx.push(EngineCommand::Pause).is_ok() {
            self.playing = false;
            let snap = self.telemetry.read_transport();
            self.last_interpolated_samples = snap.playhead_samples as f64;
        }
    }

    pub fn toggle_playback(&mut self) -> bool {
        if self.playing {
            self.pause();
        } else {
            self.play();
        }
        self.playing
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

        let loop_start = tempo.tick_to_samples(loop_region.start, self.sample_rate);
        let loop_end = tempo.tick_to_samples(loop_region.end, self.sample_rate);
        let looping = loop_region.enabled && loop_end > loop_start;

        let samples_f = if snap.is_playing && self.playing {
            let now_ns = self.start_instant.elapsed().as_nanos() as u64;
            let dt_sec = (now_ns.saturating_sub(snap.host_time_ns) as f64 * 1e-9)
                .clamp(0.0, MAX_EXTRAPOLATION_SEC);
            let mut extrapolated = snap.playhead_samples as f64 + dt_sec * self.sample_rate as f64;
            if looping && snap.playhead_samples < loop_end && extrapolated >= loop_end as f64 {
                let loop_len = (loop_end - loop_start) as f64;
                extrapolated = loop_start as f64 + ((extrapolated - loop_start as f64) % loop_len);
            }

            // Allow legitimate loop wraps back to `loop_start`, while still filtering sub-ms callback jitter.
            let wrapped_back = looping
                && self.last_interpolated_samples > extrapolated
                && (self.last_interpolated_samples - extrapolated)
                    > (loop_end - loop_start) as f64 * 0.5;
            if extrapolated > self.last_interpolated_samples || wrapped_back {
                self.last_interpolated_samples = extrapolated;
            }
            self.last_interpolated_samples
        } else {
            self.last_interpolated_samples = snap.playhead_samples as f64;
            self.last_interpolated_samples
        };

        tempo.seconds_to_tick(samples_f / self.sample_rate.max(1) as f64)
    }

    /// Reclaim replaced snapshots on the control thread so the audio thread never frees heap memory.
    pub fn drain_drops(&mut self) {
        while let Ok(_old_snapshot) = self.drop_rx.pop() {}
    }

    /// Compile a fresh `ArrangementSnapshot` from `project` and swap it onto the audio thread.
    /// Returns `false` if the command queue is momentarily full so the caller can retry next frame.
    pub fn sync_project(&mut self, project: &Project) -> bool {
        self.drain_drops();
        if self.cmd_tx.is_full() {
            return false;
        }
        let snap = Box::new(ArrangementSnapshot::from_project(project, self.sample_rate));
        self.cmd_tx.push(EngineCommand::SwapSnapshot(snap)).is_ok()
    }
}

fn render_interleaved_f32(
    engine: &mut AudioEngine,
    scratch: &mut AudioBuffer,
    out: &mut [f32],
    out_channels: usize,
) {
    if out_channels == 0 {
        return;
    }
    let chunk_samples = MAX_BLOCK_SIZE * out_channels;
    for chunk in out.chunks_mut(chunk_samples) {
        let frames = chunk.len() / out_channels;
        engine.process(scratch, frames);
        scratch.write_interleaved(frames, chunk, out_channels);
    }
}

fn render_interleaved_i16(
    engine: &mut AudioEngine,
    scratch: &mut AudioBuffer,
    f32_buf: &mut [f32],
    out: &mut [i16],
    out_channels: usize,
) {
    if out_channels == 0 {
        return;
    }
    let max_frames = (f32_buf.len() / out_channels).min(MAX_BLOCK_SIZE);
    if max_frames == 0 {
        return;
    }
    let chunk_samples = max_frames * out_channels;
    for chunk in out.chunks_mut(chunk_samples) {
        let frames = chunk.len() / out_channels;
        engine.process(scratch, frames);
        let tmp = &mut f32_buf[..chunk.len()];
        scratch.write_interleaved(frames, tmp, out_channels);
        for (dst, &src) in chunk.iter_mut().zip(tmp.iter()) {
            *dst = (src.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
        }
    }
}

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::Instant;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{OutputCallbackInfo, SampleFormat, Stream, StreamConfig};
use tempo_dsp::{MAX_BLOCK_SIZE, StereoBuffer};
use tempo_model::{AssetStore, Project, TempoMap, Tick};

use crate::control::{EngineControlTx, TransportCommand, engine_control};
use crate::engine::AudioEngine;
use crate::playhead::{MAX_OUTPUT_LATENCY_NS, PlayheadEstimator};
use crate::snapshot::ArrangementSnapshot;
use crate::telemetry::Telemetry;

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
    playhead: PlayheadEstimator,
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
                move |data: &mut [f32], info: &OutputCallbackInfo| {
                    run_audio_callback(
                        &cb_telemetry,
                        &mut engine,
                        &mut scratch,
                        start_instant,
                        sample_rate,
                        info,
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
                move |data: &mut [i16], info: &OutputCallbackInfo| {
                    run_audio_callback(
                        &cb_telemetry,
                        &mut engine,
                        &mut scratch,
                        start_instant,
                        sample_rate,
                        info,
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
                play_gen: 0,
                seek_bpm: project.tempo.bpm,
            },
            playhead: PlayheadEstimator::new(sample_rate),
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
        if !self.transport_cmd.playing {
            self.transport_cmd.playing = true;
            self.transport_cmd.play_gen = self.transport_cmd.play_gen.wrapping_add(1);
            self.playhead.on_play();
            self.control.publish_transport(self.transport_cmd);
        }
    }

    pub fn pause(&mut self) {
        self.transport_cmd.playing = false;
        self.control.publish_transport(self.transport_cmd);
    }

    pub fn seek_tick(&mut self, tick: Tick, tempo: &TempoMap) {
        let sample = tempo.tick_to_samples(tick, self.sample_rate);
        self.transport_cmd.seek_sample = sample;
        self.transport_cmd.seek_gen = self.transport_cmd.seek_gen.wrapping_add(1);
        self.transport_cmd.seek_bpm = tempo.bpm;
        self.control.publish_transport(self.transport_cmd);
        self.playhead.on_seek(sample, tempo.bpm);
    }

    /// Latency-compensated interpolated playhead tick derived from timestamped audible audio
    /// slices and CPAL's output presentation clock.
    pub fn playhead_tick(&mut self, tempo: &TempoMap) -> Tick {
        let cmd = self.transport_cmd;
        self.telemetry
            .drain_audible_slices(|slice| self.playhead.ingest_slice(slice, cmd));
        let snap = self.telemetry.read_transport();
        let now_ns = self.start_instant.elapsed().as_nanos() as u64;
        self.playhead.estimate_tick(snap, now_ns, cmd, tempo)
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
    sample_rate: u32,
    info: &OutputCallbackInfo,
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
        let cb_now_ns = start_instant.elapsed().as_nanos() as u64;
        let output_latency_ns = info
            .timestamp()
            .playback
            .duration_since(&info.timestamp().callback)
            .map(|d| d.as_nanos().min(MAX_OUTPUT_LATENCY_NS as u128) as u64)
            .unwrap_or(0);
        let cb_audible_start_ns = cb_now_ns.saturating_add(output_latency_ns);
        let sr = sample_rate.max(1) as u128;

        let mut cb_frame_offset: u64 = 0;
        let chunk_samples = MAX_BLOCK_SIZE * out_channels;
        for chunk in data.chunks_mut(chunk_samples) {
            let frames = chunk.len() / out_channels;
            let chunk_start_ns = cb_audible_start_ns
                .saturating_add(((cb_frame_offset as u128 * 1_000_000_000) / sr) as u64);
            engine.process_timed(scratch, frames, chunk_start_ns);
            write_interleaved(scratch, frames, chunk, out_channels);
            cb_frame_offset += frames as u64;
        }
        let audible_end_ns = cb_audible_start_ns
            .saturating_add(((cb_frame_offset as u128 * 1_000_000_000) / sr) as u64);
        engine.publish_transport(audible_end_ns);
    }));
    if result.is_err() {
        data.fill(silence);
        telemetry.set_faulted();
    }
}

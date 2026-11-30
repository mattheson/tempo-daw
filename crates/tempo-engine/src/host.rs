use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use rtrb::{Consumer, Producer, RingBuffer};
use tempo_dsp::{AudioBuffer, MAX_BLOCK_SIZE};
use tempo_model::{Project, TempoMap, Tick};

use crate::engine::{AudioEngine, EngineCommand, Telemetry};
use crate::snapshot::ArrangementSnapshot;

const CMD_QUEUE_CAP: usize = 64;
const DROP_QUEUE_CAP: usize = 64;

/// Control-thread handle owning the live `cpal::Stream` and lock-free queues to `AudioEngine`.
pub struct AudioHost {
    _stream: Stream,
    sample_rate: u32,
    cmd_tx: Producer<EngineCommand>,
    drop_rx: Consumer<Box<ArrangementSnapshot>>,
    telemetry: Arc<Telemetry>,
    playing: bool,
    seek_gen: u64,
    last_seek_sample: u64,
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
        let telemetry = Arc::new(Telemetry::default());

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
            cmd_tx,
            drop_rx,
            telemetry,
            playing: false,
            seek_gen: 0,
            last_seek_sample: 0,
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
        self.playing = true;
        let _ = self.cmd_tx.push(EngineCommand::Play);
    }

    pub fn pause(&mut self) {
        self.playing = false;
        let _ = self.cmd_tx.push(EngineCommand::Pause);
    }

    pub fn toggle_playback(&mut self) -> bool {
        if self.playing {
            self.pause();
        } else {
            self.play();
        }
        self.playing
    }

    pub fn seek_tick(&mut self, tick: Tick, tempo: &TempoMap) {
        let sample = tempo.tick_to_samples(tick, self.sample_rate);
        self.seek_gen = self.seek_gen.wrapping_add(1);
        self.last_seek_sample = sample;
        let _ = self.cmd_tx.push(EngineCommand::Seek {
            sample,
            generation: self.seek_gen,
        });
    }

    pub fn playhead_tick(&self, tempo: &TempoMap) -> Tick {
        let samples = if self.telemetry.applied_seek_gen() == self.seek_gen {
            self.telemetry.playhead_samples()
        } else {
            self.last_seek_sample
        };
        tempo.samples_to_tick(samples, self.sample_rate)
    }

    /// Reclaim replaced snapshots on the control thread so the audio thread never frees heap memory.
    pub fn drain_drops(&mut self) {
        while let Ok(_old_snapshot) = self.drop_rx.pop() {}
    }

    /// Compile a fresh `ArrangementSnapshot` from `project` and swap it onto the audio thread.
    pub fn sync_project(&mut self, project: &Project) {
        self.drain_drops();
        let snap = Box::new(ArrangementSnapshot::from_project(project, self.sample_rate));
        let _ = self.cmd_tx.push(EngineCommand::SwapSnapshot(snap));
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

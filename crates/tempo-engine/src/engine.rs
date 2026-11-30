use std::sync::Arc;

use rtrb::{Consumer, Producer};
use tempo_dsp::AudioBuffer;

use crate::renderer::AudioRenderer;
use crate::snapshot::ArrangementSnapshot;
use crate::telemetry::{Telemetry, TransportTelemetry};

/// Control messages sent lock-free from the UI/control thread to the realtime audio thread.
pub enum EngineCommand {
    Play,
    Pause,
    Seek { sample: u64, generation: u64 },
    SwapSnapshot(Box<ArrangementSnapshot>),
}

/// Realtime wrapper binding `AudioRenderer` to lock-free command, drop, and telemetry channels.
/// Never allocates, locks, or drops heap memory during `process()`.
pub struct AudioEngine {
    renderer: AudioRenderer,
    snapshot: Box<ArrangementSnapshot>,
    /// Deferred slot holding a replaced snapshot if `drop_tx` was momentarily full.
    pending_drop: Option<Box<ArrangementSnapshot>>,
    applied_seek_gen: u64,

    cmd_rx: Consumer<EngineCommand>,
    drop_tx: Producer<Box<ArrangementSnapshot>>,
    telemetry: Arc<Telemetry>,
}

impl AudioEngine {
    pub fn new(
        sample_rate: u32,
        initial_snapshot: Box<ArrangementSnapshot>,
        cmd_rx: Consumer<EngineCommand>,
        drop_tx: Producer<Box<ArrangementSnapshot>>,
        telemetry: Arc<Telemetry>,
    ) -> Self {
        let renderer = AudioRenderer::new(sample_rate, &initial_snapshot);
        Self {
            renderer,
            snapshot: initial_snapshot,
            pending_drop: None,
            applied_seek_gen: 0,
            cmd_rx,
            drop_tx,
            telemetry,
        }
    }

    pub fn sample_rate(&self) -> u32 {
        self.renderer.sample_rate()
    }

    pub fn playhead_samples(&self) -> u64 {
        self.renderer.playhead_samples()
    }

    /// Publish a consistent transport snapshot into the triple buffer with the caller's monotonic clock.
    pub fn publish_transport(&self, host_time_ns: u64) {
        self.telemetry.publish_transport(TransportTelemetry {
            playhead_samples: self.renderer.playhead_samples(),
            host_time_ns,
            applied_seek_gen: self.applied_seek_gen,
            is_playing: self.renderer.is_playing(),
        });
    }

    fn flush_pending_drop(&mut self) {
        if let Some(old) = self.pending_drop.take() {
            if let Err(rtrb::PushError::Full(returned)) = self.drop_tx.push(old) {
                // Keep in RT-owned slot rather than freeing heap memory on the audio thread.
                self.pending_drop = Some(returned);
            }
        }
    }

    fn drain_commands(&mut self) {
        self.flush_pending_drop();

        let prev_pos = self.renderer.playhead_samples();
        let was_audible = self.renderer.is_audible();
        let mut did_seek = false;

        loop {
            // Defer popping another SwapSnapshot while an earlier replaced snapshot awaits drop_tx.
            if self.pending_drop.is_some()
                && matches!(self.cmd_rx.peek(), Ok(EngineCommand::SwapSnapshot(_)))
            {
                break;
            }
            let Ok(cmd) = self.cmd_rx.pop() else {
                break;
            };
            match cmd {
                EngineCommand::Play => {
                    self.renderer.play();
                }
                EngineCommand::Pause => {
                    self.renderer.pause();
                }
                EngineCommand::Seek { sample, generation } => {
                    self.renderer.seek(sample);
                    self.applied_seek_gen = generation;
                    did_seek = true;
                }
                EngineCommand::SwapSnapshot(new_snap) => {
                    self.renderer.sync_snapshot(&new_snap);
                    let old = std::mem::replace(&mut self.snapshot, new_snap);
                    if let Err(rtrb::PushError::Full(returned)) = self.drop_tx.push(old) {
                        self.pending_drop = Some(returned);
                    }
                }
            }
        }

        if did_seek && was_audible && self.renderer.playhead_samples() != prev_pos {
            self.renderer.start_crossfade(prev_pos);
        }
    }

    /// Render up to `MAX_BLOCK_SIZE` planar stereo frames into `out`.
    pub fn process(&mut self, out: &mut AudioBuffer, frames: usize) {
        self.drain_commands();
        self.renderer
            .render_block(&self.snapshot, out, frames, Some(&self.telemetry));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtrb::RingBuffer;
    use tempo_dsp::MAX_BLOCK_SIZE;
    use tempo_model::{AudioData, ColorRgb, Project, Tick};

    #[test]
    fn renders_clip_at_exact_sample_offset() {
        let sr = 48_000;
        let mut project = Project::empty(120.0);
        let track_id = project.add_track("Test", ColorRgb::new(255, 255, 255), 1.0, false);

        let data = Arc::new(AudioData {
            sample_rate: sr,
            channels: vec![vec![0.5; 1000], vec![0.5; 1000]],
            mono_mix: vec![0.5; 1000],
        });
        let asset_id = project.register_asset(data);
        let start = project.tempo.samples_to_tick(64, sr);
        let len = project.tempo.samples_to_tick(1000, sr);
        project.add_audio_clip(track_id, "test", asset_id, start, len);

        let snap = Box::new(ArrangementSnapshot::from_project(&project, sr));
        let (mut cmd_tx, cmd_rx) = RingBuffer::new(16);
        let (drop_tx, _drop_rx) = RingBuffer::new(16);
        let telemetry = Arc::new(Telemetry::new());

        let mut engine = AudioEngine::new(sr, snap, cmd_rx, drop_tx, telemetry);
        cmd_tx.push(EngineCommand::Play).unwrap();

        let mut buf = AudioBuffer::stereo(MAX_BLOCK_SIZE);
        engine.process(&mut buf, 128);

        assert!(buf.channel(0)[..64].iter().all(|&s| s.abs() < 1e-6));
        assert!(buf.channel(0)[100..128].iter().any(|&s| s > 0.01));
        assert_eq!(engine.playhead_samples(), 128);

        cmd_tx
            .push(EngineCommand::Seek {
                sample: 0,
                generation: 1,
            })
            .unwrap();
        cmd_tx.push(EngineCommand::Pause).unwrap();
        engine.process(&mut buf, 128);
        assert_eq!(engine.playhead_samples(), 0);
    }

    #[test]
    fn seek_mid_clip_crossfades_without_step_click() {
        let sr = 48_000;
        let mut project = Project::empty(120.0);
        let track_id = project.add_track("Test", ColorRgb::new(255, 255, 255), 1.0, false);

        let samples: Vec<f32> = (0..sr)
            .map(|i| 0.8 * (2.0 * std::f32::consts::PI * 100.0 * i as f32 / sr as f32).sin())
            .collect();
        let data = Arc::new(AudioData {
            sample_rate: sr,
            channels: vec![samples.clone(), samples.clone()],
            mono_mix: samples,
        });
        let asset_id = project.register_asset(data);
        let len = project.tempo.samples_to_tick(sr as u64, sr);
        project.add_audio_clip(track_id, "sine", asset_id, Tick::ZERO, len);

        let snap = Box::new(ArrangementSnapshot::from_project(&project, sr));
        let (mut cmd_tx, cmd_rx) = RingBuffer::new(16);
        let (drop_tx, _drop_rx) = RingBuffer::new(16);
        let telemetry = Arc::new(Telemetry::new());

        let mut engine = AudioEngine::new(sr, snap, cmd_rx, drop_tx, telemetry);
        cmd_tx.push(EngineCommand::Play).unwrap();

        let mut buf = AudioBuffer::stereo(MAX_BLOCK_SIZE);
        for _ in 0..8 {
            engine.process(&mut buf, 128);
        }
        let last_before_seek = buf.channel(0)[127];

        cmd_tx
            .push(EngineCommand::Seek {
                sample: 10_000,
                generation: 1,
            })
            .unwrap();
        engine.process(&mut buf, 128);

        let mut prev = last_before_seek;
        for &s in &buf.channel(0)[..128] {
            assert!(
                (s - prev).abs() < 0.03,
                "discontinuity across seek: prev={prev}, curr={s}"
            );
            prev = s;
        }
    }

    #[test]
    fn mute_while_paused_does_not_leak_burst_on_play() {
        let sr = 48_000;
        let mut project = Project::empty(120.0);
        let track_id = project.add_track("Test", ColorRgb::new(255, 255, 255), 1.0, false);
        let data = Arc::new(AudioData {
            sample_rate: sr,
            channels: vec![vec![0.8; 4096], vec![0.8; 4096]],
            mono_mix: vec![0.8; 4096],
        });
        let asset_id = project.register_asset(data);
        let len = project.tempo.samples_to_tick(4096, sr);
        project.add_audio_clip(track_id, "dc", asset_id, Tick::ZERO, len);

        let snap0 = ArrangementSnapshot::from_project(&project, sr);
        let mut renderer = AudioRenderer::new(sr, &snap0);

        // Mute the track while still paused and swap snapshot.
        project.apply(tempo_model::Command::ToggleTrackMute(track_id));
        let snap1 = ArrangementSnapshot::from_project(&project, sr);
        renderer.sync_snapshot(&snap1);

        renderer.play();
        let mut buf = AudioBuffer::stereo(MAX_BLOCK_SIZE);
        renderer.render_block(&snap1, &mut buf, 128, None);
        assert!(buf.channel(0)[..128].iter().all(|&s| s.abs() < 1e-6));
    }

    #[test]
    fn loop_wrap_mid_clip_crossfades_without_step_click() {
        let sr = 48_000;
        let mut project = Project::empty(120.0);
        let track_id = project.add_track("Test", ColorRgb::new(255, 255, 255), 1.0, false);

        // 100 Hz sine wave (1 second).
        let samples: Vec<f32> = (0..sr)
            .map(|i| 0.8 * (2.0 * std::f32::consts::PI * 100.0 * i as f32 / sr as f32).sin())
            .collect();
        let data = Arc::new(AudioData {
            sample_rate: sr,
            channels: vec![samples.clone(), samples.clone()],
            mono_mix: samples,
        });
        let asset_id = project.register_asset(data);
        let len = project.tempo.samples_to_tick(sr as u64, sr);
        project.add_audio_clip(track_id, "sine", asset_id, Tick::ZERO, len);

        // Loop an odd sample range [2000, 7000) so wrapping mid-block creates a phase jump unless crossfaded.
        project.loop_region.start = project.tempo.samples_to_tick(2_000, sr);
        project.loop_region.end = project.tempo.samples_to_tick(7_000, sr);
        project.loop_region.enabled = true;

        let snap = ArrangementSnapshot::from_project(&project, sr);
        let mut renderer = AudioRenderer::new(sr, &snap);
        renderer.seek(6_000);
        renderer.play();

        let mut buf = AudioBuffer::stereo(MAX_BLOCK_SIZE);
        let mut prev = 0.0f32;
        // Render 12 blocks (1,536 samples) so playback crosses sample 7,000 and wraps back to 2,000.
        for block_idx in 0..12 {
            renderer.render_block(&snap, &mut buf, 128, None);
            for &s in &buf.channel(0)[..128] {
                if block_idx >= 5 {
                    assert!(
                        (s - prev).abs() < 0.03,
                        "step click across loop wrap: prev={prev}, curr={s}"
                    );
                }
                prev = s;
            }
        }
        assert!(renderer.playhead_samples() >= 2_000 && renderer.playhead_samples() < 3_000);
    }
}

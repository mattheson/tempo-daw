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

        let prev_pos = self.renderer.render_pos();
        let was_audible = self.renderer.is_audible();
        let mut did_seek = false;

        loop {
            // While an earlier replaced snapshot awaits `drop_tx`, only pop after positively
            // seeing a non-snapshot command so a concurrent enqueue cannot overwrite `pending_drop`.
            if self.pending_drop.is_some() {
                match self.cmd_rx.peek() {
                    Ok(EngineCommand::SwapSnapshot(_)) | Err(_) => break,
                    Ok(_) => {}
                }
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

        if did_seek && was_audible {
            if self.renderer.is_playing() {
                if self.renderer.render_pos() != prev_pos {
                    self.renderer.start_crossfade(prev_pos, false, None);
                }
            } else {
                // Keep pausing fade-out tails on the outgoing position rather than leaking the seek target.
                self.renderer.restore_render_pos(prev_pos);
            }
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

    #[test]
    fn repeated_splits_at_non_integer_bpm_null_test_outside_edge_fades() {
        use tempo_model::{Command, CommandOutcome};

        let sr = 48_000;
        let bpm = 123.0;
        let total_frames = 96_000usize; // 2.0 seconds (> 4 beats at 123 BPM)

        // Non-periodic chirp signal so even a 1-sample phase shift yields a large residual.
        let samples: Vec<f32> = (0..total_frames)
            .map(|i| {
                let t = i as f32 / sr as f32;
                let phase = 2.0 * std::f32::consts::PI * (220.0 * t + 1_100.0 * t * t);
                0.6 * phase.sin() + 0.25 * (phase * 1.73 + 0.4).cos()
            })
            .collect();
        let asset = Arc::new(AudioData {
            sample_rate: sr,
            channels: vec![samples.clone(), samples.clone()],
            mono_mix: samples,
        });

        let build_project = || {
            let mut p = Project::empty(bpm);
            let tid = p.add_track("Chirp", ColorRgb::new(255, 255, 255), 1.0, false);
            let aid = p.register_asset(Arc::clone(&asset));
            let cid = p.add_audio_clip(tid, "chirp", aid, Tick::ZERO, Tick::from_beats(4.0));
            (p, cid)
        };

        let (ref_project, _) = build_project();
        let (mut sliced_project, mut cur_clip) = build_project();
        let mut split_samples = Vec::new();
        for step in 1..=12 {
            let split_tick = Tick::from_beats(step as f64 * 0.25);
            split_samples.push(sliced_project.tempo.tick_to_samples(split_tick, sr));
            let CommandOutcome::CreatedClip(right_id) = sliced_project.apply(Command::SplitClip {
                clip_id: cur_clip,
                split_at: split_tick,
            }) else {
                panic!("expected CreatedClip at step {step}");
            };
            cur_clip = right_id;
        }

        let render_offline = |project: &Project, start_sample: u64, frames: usize| {
            let snap = ArrangementSnapshot::from_project(project, sr);
            let mut renderer = AudioRenderer::new(sr, &snap);
            renderer.start_offline(start_sample);
            let mut buf = AudioBuffer::stereo(MAX_BLOCK_SIZE);
            let mut out = Vec::with_capacity(frames);
            while out.len() < frames {
                let n = MAX_BLOCK_SIZE.min(frames - out.len());
                renderer.render_block(&snap, &mut buf, n, None);
                out.extend_from_slice(&buf.channel(0)[..n]);
            }
            out
        };

        // 1. Fresh-start render well past the 12th split seam (beat 3.0 + 256 samples):
        //    no prior seam fades hit the master 5 Hz DC blocker, so PCM must null to < 1e-6.
        let tail_start = *split_samples.last().unwrap() + 256;
        let tail_frames = 8_192usize;
        let ref_tail = render_offline(&ref_project, tail_start, tail_frames);
        let sliced_tail = render_offline(&sliced_project, tail_start, tail_frames);
        let tail_max_err = ref_tail
            .iter()
            .zip(&sliced_tail)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(
            tail_max_err < 1e-6,
            "expected exact PCM null after 12 splits at 123 BPM, tail_max_err={tail_max_err}"
        );

        // 2. Full continuous render from 0 across all 12 seams: outside each +/-128-sample
        //    clip-edge fade window, residual stays tiny (only the 5 Hz DC-blocker ring from the
        //    fade notches, << the >0.2 error a 1-sample phase shift on this chirp would cause).
        let render_len = ref_project.tempo.tick_to_samples(Tick::from_beats(3.5), sr) as usize;
        let ref_pcm = render_offline(&ref_project, 0, render_len);
        let sliced_pcm = render_offline(&sliced_project, 0, render_len);
        let fade_margin = 128u64;
        let mut checked = 0usize;
        let mut max_err = 0.0f32;
        for idx in 0..render_len {
            let s = idx as u64;
            if split_samples
                .iter()
                .any(|&seam| s.abs_diff(seam) <= fade_margin)
            {
                continue;
            }
            max_err = max_err.max((ref_pcm[idx] - sliced_pcm[idx]).abs());
            checked += 1;
        }
        assert!(checked > 70_000);
        assert!(
            max_err < 0.005,
            "expected phase-aligned continuous render across 12 splits at 123 BPM, max_err={max_err}"
        );
    }

    #[test]
    fn silent_loop_does_not_bleed_clip_starting_at_loop_end() {
        let sr = 48_000;
        let mut project = Project::empty(120.0);
        let track_id = project.add_track("Test", ColorRgb::new(255, 255, 255), 1.0, false);

        // Place a loud clip starting right at beat 1 (loop_end) while loop [0, 1) is empty.
        let samples = vec![0.8f32; 48_000];
        let asset = Arc::new(AudioData {
            sample_rate: sr,
            channels: vec![samples.clone(), samples.clone()],
            mono_mix: samples,
        });
        let asset_id = project.register_asset(asset);
        project.add_audio_clip(
            track_id,
            "after_loop.wav",
            asset_id,
            Tick::from_beats(1.0),
            Tick::from_beats(2.0),
        );
        project.loop_region.start = Tick::ZERO;
        project.loop_region.end = Tick::from_beats(1.0);
        project.loop_region.enabled = true;

        let loop_end_sample = project.tempo.tick_to_samples(Tick::from_beats(1.0), sr);
        let snap = Box::new(ArrangementSnapshot::from_project(&project, sr));
        let (mut cmd_tx, cmd_rx) = RingBuffer::new(16);
        let (drop_tx, _drop_rx) = RingBuffer::new(16);
        let telemetry = Arc::new(Telemetry::new());
        let mut engine = AudioEngine::new(sr, snap, cmd_rx, drop_tx, telemetry);

        cmd_tx
            .push(EngineCommand::Seek {
                sample: loop_end_sample - 64,
                generation: 1,
            })
            .unwrap();
        cmd_tx.push(EngineCommand::Play).unwrap();

        let mut buf = AudioBuffer::stereo(MAX_BLOCK_SIZE);
        let mut max_abs = 0.0f32;
        for _ in 0..8 {
            engine.process(&mut buf, MAX_BLOCK_SIZE);
            for &s in &buf.channel(0)[..MAX_BLOCK_SIZE] {
                max_abs = max_abs.max(s.abs());
            }
        }
        assert!(
            max_abs < 1e-6,
            "expected silent loop with no bleed from clip at loop_end, got max_abs={max_abs}"
        );
    }

    #[test]
    fn seek_and_pause_in_same_block_does_not_leak_target_audio() {
        let sr = 48_000;
        let mut project = Project::empty(120.0);
        let track_id = project.add_track("Test", ColorRgb::new(255, 255, 255), 1.0, false);

        // Silent region at beat 0..2; loud tone at beat 2..4.
        let samples = vec![0.9f32; 48_000];
        let asset = Arc::new(AudioData {
            sample_rate: sr,
            channels: vec![samples.clone(), samples.clone()],
            mono_mix: samples,
        });
        let asset_id = project.register_asset(asset);
        project.add_audio_clip(
            track_id,
            "later.wav",
            asset_id,
            Tick::from_beats(2.0),
            Tick::from_beats(2.0),
        );

        let snap = Box::new(ArrangementSnapshot::from_project(&project, sr));
        let (mut cmd_tx, cmd_rx) = RingBuffer::new(16);
        let (drop_tx, _drop_rx) = RingBuffer::new(16);
        let telemetry = Arc::new(Telemetry::new());
        let mut engine = AudioEngine::new(sr, snap, cmd_rx, drop_tx, telemetry);

        // Play inside silence at beat 0 so play_fade ramps up to 1.0.
        cmd_tx.push(EngineCommand::Play).unwrap();
        let mut buf = AudioBuffer::stereo(MAX_BLOCK_SIZE);
        for _ in 0..4 {
            engine.process(&mut buf, MAX_BLOCK_SIZE);
        }

        // Now Seek onto the loud clip AND Pause in the same block.
        let loud_sample = project.tempo.tick_to_samples(Tick::from_beats(2.5), sr);
        cmd_tx
            .push(EngineCommand::Seek {
                sample: loud_sample,
                generation: 1,
            })
            .unwrap();
        cmd_tx.push(EngineCommand::Pause).unwrap();

        let mut max_abs = 0.0f32;
        for _ in 0..8 {
            engine.process(&mut buf, MAX_BLOCK_SIZE);
            for &s in &buf.channel(0)[..MAX_BLOCK_SIZE] {
                max_abs = max_abs.max(s.abs());
            }
        }
        assert!(
            max_abs < 1e-6,
            "Seek+Pause leaked target audio during pause tail: max_abs={max_abs}"
        );
        assert_eq!(engine.playhead_samples(), loud_sample);
    }

    #[test]
    fn pending_drop_defers_new_snapshots_until_drop_queue_drains() {
        let sr = 48_000;
        let project = Project::empty(120.0);
        let snap0 = Box::new(ArrangementSnapshot::from_project(&project, sr));
        let (mut cmd_tx, cmd_rx) = RingBuffer::new(16);
        let (drop_tx, mut drop_rx) = RingBuffer::new(1);
        let telemetry = Arc::new(Telemetry::new());
        let mut engine = AudioEngine::new(sr, snap0, cmd_rx, drop_tx, telemetry);
        let mut buf = AudioBuffer::stereo(MAX_BLOCK_SIZE);

        // Push 3 snapshots with drop queue capacity 1: 1 goes to drop_rx, 1 to pending_drop,
        // and the 3rd must remain queued in cmd_rx rather than dropping on the audio thread.
        for _ in 0..3 {
            let s = Box::new(ArrangementSnapshot::from_project(&project, sr));
            cmd_tx.push(EngineCommand::SwapSnapshot(s)).unwrap();
        }
        engine.process(&mut buf, MAX_BLOCK_SIZE);
        assert!(engine.pending_drop.is_some());
        assert_eq!(drop_rx.slots(), 1);
        assert_eq!(engine.cmd_rx.slots(), 1);

        // Drain drop_rx; next process flushes pending_drop and applies the 3rd snapshot into pending_drop.
        drop(drop_rx.pop().unwrap());
        engine.process(&mut buf, MAX_BLOCK_SIZE);
        assert_eq!(engine.cmd_rx.slots(), 0);
        assert!(engine.pending_drop.is_some());
        assert_eq!(drop_rx.slots(), 1);

        // Drain drop_rx once more; pending_drop flushes cleanly with zero RT drops.
        drop(drop_rx.pop().unwrap());
        engine.process(&mut buf, MAX_BLOCK_SIZE);
        assert!(engine.pending_drop.is_none());
        assert_eq!(drop_rx.slots(), 1);
    }
}

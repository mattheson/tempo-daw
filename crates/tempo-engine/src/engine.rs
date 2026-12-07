use std::sync::Arc;

use tempo_dsp::StereoBuffer;
use tempo_model::{TempoMap, Tick};

use crate::renderer::{AudioRenderer, BlockTiming};
use crate::snapshot::ArrangementSnapshot;
use crate::telemetry::{Telemetry, TransportTelemetry};
use crate::triple_buffer::{TripleBufferRx, TripleBufferTx};

/// Latest desired transport state published from the control thread to the audio thread.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TransportCommand {
    pub playing: bool,
    pub seek_tick: Tick,
    pub seek_gen: u64,
    /// Monotonically incremented on each playback start so stale in-flight audible slices
    /// from a previous pause/play cycle are ignored.
    pub play_gen: u64,
}

/// Realtime wrapper binding `AudioRenderer` to wait-free SPSC triple buffers and telemetry.
/// Never allocates, locks, or frees heap memory during `process()`.
pub struct AudioEngine {
    sample_rate: u32,
    renderer: AudioRenderer,
    applied_seek_gen: u64,
    applied_play_gen: u64,

    snapshot_rx: TripleBufferRx<ArrangementSnapshot>,
    cmd_rx: TripleBufferRx<TransportCommand>,
    transport_tx: TripleBufferTx<TransportTelemetry>,
    telemetry: Arc<Telemetry>,
}

impl AudioEngine {
    pub fn new(
        sample_rate: u32,
        snapshot_rx: TripleBufferRx<ArrangementSnapshot>,
        cmd_rx: TripleBufferRx<TransportCommand>,
        transport_tx: TripleBufferTx<TransportTelemetry>,
        telemetry: Arc<Telemetry>,
    ) -> Self {
        let renderer = AudioRenderer::new(sample_rate, snapshot_rx.get());
        Self {
            sample_rate: sample_rate.max(1),
            renderer,
            applied_seek_gen: 0,
            applied_play_gen: 0,
            snapshot_rx,
            cmd_rx,
            transport_tx,
            telemetry,
        }
    }

    pub fn playhead_samples(&self) -> u64 {
        self.renderer.playhead_samples()
    }

    /// Publish a consistent transport snapshot into the triple buffer with the audible host clock time.
    pub fn publish_transport(&mut self, host_time_ns: u64) {
        self.transport_tx.publish(TransportTelemetry {
            playhead_samples: self.renderer.playhead_samples(),
            host_time_ns,
            applied_seek_gen: self.applied_seek_gen,
            applied_play_gen: self.applied_play_gen,
            bpm: self.snapshot_rx.get().bpm,
            is_playing: self.renderer.is_playing(),
        });
    }

    fn drain_control(&mut self) {
        let prev_pos = self.renderer.render_pos();
        let was_audible = self.renderer.is_audible();
        let mut did_seek = false;

        let old_bpm = self.snapshot_rx.get().bpm;
        if self.snapshot_rx.pull() {
            let new_snap = self.snapshot_rx.get();
            let new_bpm = new_snap.bpm;
            if old_bpm > 0.0 && new_bpm > 0.0 && (old_bpm - new_bpm).abs() > 1e-6 {
                // Preserve musical position atomically on the audio thread when BPM changes.
                self.renderer.rescale_for_bpm(old_bpm, new_bpm);
                did_seek = true;
            }
            self.renderer.sync_snapshot(new_snap);
        }

        let cur_bpm = self.snapshot_rx.get().bpm;
        let _ = self.cmd_rx.pull();
        let cmd = *self.cmd_rx.get();
        if cmd.seek_gen != self.applied_seek_gen {
            let sample = TempoMap::constant(cur_bpm).tick_to_samples(cmd.seek_tick, self.sample_rate);
            self.renderer.seek(sample);
            self.applied_seek_gen = cmd.seek_gen;
            did_seek = true;
        }

        if cmd.playing {
            if !self.renderer.is_playing() || cmd.play_gen != self.applied_play_gen {
                self.renderer.play();
                self.applied_play_gen = cmd.play_gen;
            }
        } else if self.renderer.is_playing() {
            self.renderer.pause();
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
    pub fn process(&mut self, out: &mut StereoBuffer, frames: usize) {
        self.drain_control();
        self.renderer
            .render_block(self.snapshot_rx.get(), out, frames, Some(&self.telemetry));
    }

    /// Render up to `MAX_BLOCK_SIZE` planar stereo frames and stamp each monotonic playing slice
    /// with its audible DAC presentation time starting at `block_start_ns`.
    pub fn process_timed(&mut self, out: &mut StereoBuffer, frames: usize, block_start_ns: u64) {
        self.drain_control();
        let timing = BlockTiming {
            block_start_ns,
            seek_gen: self.applied_seek_gen,
            play_gen: self.applied_play_gen,
        };
        self.renderer.render_block_timed(
            self.snapshot_rx.get(),
            out,
            frames,
            Some(&self.telemetry),
            timing,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::ArrangementSnapshot;
    use crate::triple_buffer::triple_buffer;
    use tempo_dsp::MAX_BLOCK_SIZE;
    use tempo_model::{AudioData, ColorRgb, Project, Tick};

    struct TestRig {
        engine: AudioEngine,
        snapshot_tx: TripleBufferTx<ArrangementSnapshot>,
        cmd_tx: TripleBufferTx<TransportCommand>,
        transport_rx: TripleBufferRx<TransportTelemetry>,
    }

    fn make_rig(sr: u32, project: &Project, assets: &tempo_model::AssetStore) -> TestRig {
        let (snapshot_tx, snapshot_rx) =
            triple_buffer(ArrangementSnapshot::from_project(project, assets, sr));
        let (cmd_tx, cmd_rx) = triple_buffer(TransportCommand::default());
        let (transport_tx, transport_rx) = triple_buffer(TransportTelemetry::default());
        let telemetry = Arc::new(Telemetry::new());
        let engine = AudioEngine::new(sr, snapshot_rx, cmd_rx, transport_tx, telemetry);
        TestRig {
            engine,
            snapshot_tx,
            cmd_tx,
            transport_rx,
        }
    }

    #[test]
    fn renders_clip_at_exact_sample_offset() {
        let sr = 48_000;
        let mut project = Project::empty(120.0);
        let mut assets = tempo_model::AssetStore::new();
        let track_id = project.add_track("Test", ColorRgb::new(255, 255, 255), 1.0, false);

        let data = Arc::new(AudioData {
            sample_rate: sr,
            channels: vec![vec![0.5; 1000], vec![0.5; 1000]],
            mono_mix: vec![0.5; 1000],
        });
        let asset_id = assets.register(data);
        let start = project.tempo.samples_to_tick(64, sr);
        let len = project.tempo.samples_to_tick(1000, sr);
        project.add_audio_clip(track_id, "test", asset_id, start, len);

        let mut rig = make_rig(sr, &project, &assets);
        rig.cmd_tx.publish(TransportCommand {
            playing: true,
            ..Default::default()
        });

        let mut buf = StereoBuffer::new();
        rig.engine.process(&mut buf, 128);

        assert!(buf.left()[..64].iter().all(|&s| s.abs() < 1e-6));
        assert!(buf.left()[100..128].iter().any(|&s| s > 0.01));
        assert_eq!(rig.engine.playhead_samples(), 128);

        rig.cmd_tx.publish(TransportCommand {
            playing: false,
            seek_tick: Tick::ZERO,
            seek_gen: 1,
            ..Default::default()
        });
        rig.engine.process(&mut buf, 128);
        assert_eq!(rig.engine.playhead_samples(), 0);
    }

    #[test]
    fn seek_mid_clip_crossfades_without_step_click() {
        let sr = 48_000;
        let mut project = Project::empty(120.0);
        let mut assets = tempo_model::AssetStore::new();
        let track_id = project.add_track("Test", ColorRgb::new(255, 255, 255), 1.0, false);

        let samples: Vec<f32> = (0..sr)
            .map(|i| 0.8 * (2.0 * std::f32::consts::PI * 100.0 * i as f32 / sr as f32).sin())
            .collect();
        let data = Arc::new(AudioData {
            sample_rate: sr,
            channels: vec![samples.clone(), samples.clone()],
            mono_mix: samples,
        });
        let asset_id = assets.register(data);
        let len = project.tempo.samples_to_tick(sr as u64, sr);
        project.add_audio_clip(track_id, "sine", asset_id, Tick::ZERO, len);

        let mut rig = make_rig(sr, &project, &assets);
        rig.cmd_tx.publish(TransportCommand {
            playing: true,
            ..Default::default()
        });

        let mut buf = StereoBuffer::new();
        for _ in 0..8 {
            rig.engine.process(&mut buf, 128);
        }
        let last_before_seek = buf.left()[127];

        rig.cmd_tx.publish(TransportCommand {
            playing: true,
            seek_tick: project.tempo.samples_to_tick(10_000, sr),
            seek_gen: 1,
            ..Default::default()
        });
        rig.engine.process(&mut buf, 128);

        let mut prev = last_before_seek;
        for &s in &buf.left()[..128] {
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
        let mut assets = tempo_model::AssetStore::new();
        let track_id = project.add_track("Test", ColorRgb::new(255, 255, 255), 1.0, false);
        let data = Arc::new(AudioData {
            sample_rate: sr,
            channels: vec![vec![0.8; 4096], vec![0.8; 4096]],
            mono_mix: vec![0.8; 4096],
        });
        let asset_id = assets.register(data);
        let len = project.tempo.samples_to_tick(4096, sr);
        project.add_audio_clip(track_id, "dc", asset_id, Tick::ZERO, len);

        let snap0 = ArrangementSnapshot::from_project(&project, &assets, sr);
        let mut renderer = AudioRenderer::new(sr, &snap0);

        // Mute the track while still paused and swap snapshot.
        project.apply(tempo_model::Command::ToggleTrackMute(track_id), &assets);
        let snap1 = ArrangementSnapshot::from_project(&project, &assets, sr);
        renderer.sync_snapshot(&snap1);

        renderer.play();
        let mut buf = StereoBuffer::new();
        renderer.render_block(&snap1, &mut buf, 128, None);
        assert!(buf.left()[..128].iter().all(|&s| s.abs() < 1e-6));
    }

    #[test]
    fn loop_wrap_mid_clip_crossfades_without_step_click() {
        let sr = 48_000;
        let mut project = Project::empty(120.0);
        let mut assets = tempo_model::AssetStore::new();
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
        let asset_id = assets.register(data);
        let len = project.tempo.samples_to_tick(sr as u64, sr);
        project.add_audio_clip(track_id, "sine", asset_id, Tick::ZERO, len);

        // Loop an odd sample range [2000, 7000) so wrapping mid-block creates a phase jump unless crossfaded.
        project.loop_region.start = project.tempo.samples_to_tick(2_000, sr);
        project.loop_region.end = project.tempo.samples_to_tick(7_000, sr);
        project.loop_region.enabled = true;

        let snap = ArrangementSnapshot::from_project(&project, &assets, sr);
        let mut renderer = AudioRenderer::new(sr, &snap);
        renderer.seek(6_000);
        renderer.play();

        let mut buf = StereoBuffer::new();
        let mut prev = 0.0f32;
        // Render 12 blocks (1,536 samples) so playback crosses sample 7,000 and wraps back to 2,000.
        for block_idx in 0..12 {
            renderer.render_block(&snap, &mut buf, 128, None);
            for &s in &buf.left()[..128] {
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
            let mut assets = tempo_model::AssetStore::new();
            let tid = p.add_track("Chirp", ColorRgb::new(255, 255, 255), 1.0, false);
            let aid = assets.register(Arc::clone(&asset));
            let cid = p.add_audio_clip(tid, "chirp", aid, Tick::ZERO, Tick::from_beats(4.0));
            (p, assets, cid)
        };

        let (ref_project, ref_assets, _) = build_project();
        let (mut sliced_project, sliced_assets, mut cur_clip) = build_project();
        let mut split_samples = Vec::new();
        for step in 1..=12 {
            let split_tick = Tick::from_beats(step as f64 * 0.25);
            split_samples.push(sliced_project.tempo.tick_to_samples(split_tick, sr));
            let CommandOutcome::CreatedClip(right_id) = sliced_project.apply(
                Command::SplitClip {
                    clip_id: cur_clip,
                    split_at: split_tick,
                },
                &sliced_assets,
            ) else {
                panic!("expected CreatedClip at step {step}");
            };
            cur_clip = right_id;
        }

        let render_offline =
            |project: &Project, assets: &tempo_model::AssetStore, start_sample: u64, frames: usize| {
                let snap = ArrangementSnapshot::from_project(project, assets, sr);
                let mut renderer = AudioRenderer::new(sr, &snap);
                renderer.start_offline(start_sample);
                let mut buf = StereoBuffer::new();
                let mut out = Vec::with_capacity(frames);
                while out.len() < frames {
                    let n = MAX_BLOCK_SIZE.min(frames - out.len());
                    renderer.render_block(&snap, &mut buf, n, None);
                    out.extend_from_slice(&buf.left()[..n]);
                }
                out
            };

        // 1. Fresh-start render well past the 12th split seam (beat 3.0 + 256 samples):
        //    no prior seam fades hit the master 5 Hz DC blocker, so PCM must null to < 1e-6.
        let tail_start = *split_samples.last().unwrap() + 256;
        let tail_frames = 8_192usize;
        let ref_tail = render_offline(&ref_project, &ref_assets, tail_start, tail_frames);
        let sliced_tail = render_offline(&sliced_project, &sliced_assets, tail_start, tail_frames);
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
        let ref_pcm = render_offline(&ref_project, &ref_assets, 0, render_len);
        let sliced_pcm = render_offline(&sliced_project, &sliced_assets, 0, render_len);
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
        let mut assets = tempo_model::AssetStore::new();
        let track_id = project.add_track("Test", ColorRgb::new(255, 255, 255), 1.0, false);

        // Place a loud clip starting right at beat 1 (loop_end) while loop [0, 1) is empty.
        let samples = vec![0.8f32; 48_000];
        let asset = Arc::new(AudioData {
            sample_rate: sr,
            channels: vec![samples.clone(), samples.clone()],
            mono_mix: samples,
        });
        let asset_id = assets.register(asset);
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
        let mut rig = make_rig(sr, &project, &assets);

        rig.cmd_tx.publish(TransportCommand {
            playing: true,
            seek_tick: project.tempo.samples_to_tick(loop_end_sample - 75, sr),
            seek_gen: 1,
            ..Default::default()
        });

        let mut buf = StereoBuffer::new();
        let mut max_abs = 0.0f32;
        for _ in 0..8 {
            rig.engine.process(&mut buf, MAX_BLOCK_SIZE);
            for &s in &buf.left()[..MAX_BLOCK_SIZE] {
                max_abs = max_abs.max(s.abs());
            }
        }
        assert!(
            max_abs < 1e-6,
            "expected silent loop with no bleed from clip at loop_end, got max_abs={max_abs}"
        );
    }

    #[test]
    fn pausing_near_loop_end_does_not_bleed_clip_past_loop_end() {
        let sr = 48_000;
        let mut project = Project::empty(120.0);
        let mut assets = tempo_model::AssetStore::new();
        let track_id = project.add_track("Test", ColorRgb::new(255, 255, 255), 1.0, false);

        // Silent loop [0, 1 beat); loud clip starting right at beat 1 (loop_end).
        let samples = vec![0.9f32; 48_000];
        let asset = Arc::new(AudioData {
            sample_rate: sr,
            channels: vec![samples.clone(), samples.clone()],
            mono_mix: samples,
        });
        let asset_id = assets.register(asset);
        project.add_audio_clip(
            track_id,
            "drop.wav",
            asset_id,
            Tick::from_beats(1.0),
            Tick::from_beats(2.0),
        );
        project.loop_region.start = Tick::ZERO;
        project.loop_region.end = Tick::from_beats(1.0);
        project.loop_region.enabled = true;

        let loop_end_sample = project.tempo.tick_to_samples(Tick::from_beats(1.0), sr);
        let start_tick = project.tempo.samples_to_tick(loop_end_sample - 625, sr);
        let start_sample = project.tempo.tick_to_samples(start_tick, sr);
        let mut rig = make_rig(sr, &project, &assets);

        // Start playing 625 samples before loop_end so play_fade ramps up, then pause 113 samples before loop_end.
        rig.cmd_tx.publish(TransportCommand {
            playing: true,
            seek_tick: start_tick,
            seek_gen: 1,
            ..Default::default()
        });
        let mut buf = StereoBuffer::new();
        for _ in 0..4 {
            rig.engine.process(&mut buf, MAX_BLOCK_SIZE);
        }
        assert_eq!(rig.engine.playhead_samples(), start_sample + 512);

        // Pause just before loop_end: fade-out tail must wrap inside the silent loop and never read past loop_end.
        rig.cmd_tx.publish(TransportCommand {
            playing: false,
            seek_tick: start_tick,
            seek_gen: 1,
            ..Default::default()
        });
        let mut max_abs = 0.0f32;
        for _ in 0..16 {
            rig.engine.process(&mut buf, MAX_BLOCK_SIZE);
            for &s in &buf.left()[..MAX_BLOCK_SIZE] {
                max_abs = max_abs.max(s.abs());
            }
        }
        assert!(
            max_abs < 1e-6,
            "pause fade-out leaked clip starting at loop_end: max_abs={max_abs}"
        );
        // Playhead stays parked where we paused.
        assert_eq!(rig.engine.playhead_samples(), start_sample + 512);
    }

    #[test]
    fn seek_and_pause_in_same_block_does_not_leak_target_audio() {
        let sr = 48_000;
        let mut project = Project::empty(120.0);
        let mut assets = tempo_model::AssetStore::new();
        let track_id = project.add_track("Test", ColorRgb::new(255, 255, 255), 1.0, false);

        // Silent region at beat 0..2; loud tone at beat 2..4.
        let samples = vec![0.9f32; 48_000];
        let asset = Arc::new(AudioData {
            sample_rate: sr,
            channels: vec![samples.clone(), samples.clone()],
            mono_mix: samples,
        });
        let asset_id = assets.register(asset);
        project.add_audio_clip(
            track_id,
            "later.wav",
            asset_id,
            Tick::from_beats(2.0),
            Tick::from_beats(2.0),
        );

        let mut rig = make_rig(sr, &project, &assets);

        // Play inside silence at beat 0 so play_fade ramps up to 1.0.
        rig.cmd_tx.publish(TransportCommand {
            playing: true,
            ..Default::default()
        });
        let mut buf = StereoBuffer::new();
        for _ in 0..4 {
            rig.engine.process(&mut buf, MAX_BLOCK_SIZE);
        }

        // Now Seek onto the loud clip AND Pause in the same block.
        let loud_tick = Tick::from_beats(2.5);
        let loud_sample = project.tempo.tick_to_samples(loud_tick, sr);
        rig.cmd_tx.publish(TransportCommand {
            playing: false,
            seek_tick: loud_tick,
            seek_gen: 1,
            ..Default::default()
        });

        let mut max_abs = 0.0f32;
        for _ in 0..8 {
            rig.engine.process(&mut buf, MAX_BLOCK_SIZE);
            for &s in &buf.left()[..MAX_BLOCK_SIZE] {
                max_abs = max_abs.max(s.abs());
            }
        }
        assert!(
            max_abs < 1e-6,
            "Seek+Pause leaked target audio during pause tail: max_abs={max_abs}"
        );
        assert_eq!(rig.engine.playhead_samples(), loud_sample);
    }

    #[test]
    fn swap_snapshot_coalesces_burst_and_reclaims_off_audio_thread() {
        let sr = 48_000;
        let project = Project::empty(120.0);
        let assets = tempo_model::AssetStore::new();
        let mut rig = make_rig(sr, &project, &assets);
        let mut buf = StereoBuffer::new();

        // Publish 100 snapshot swaps + Play in one burst; latest-state-wins triple buffer never fills.
        for _ in 0..100 {
            rig.snapshot_tx
                .publish(ArrangementSnapshot::from_project(&project, &assets, sr));
        }
        rig.cmd_tx.publish(TransportCommand {
            playing: true,
            ..Default::default()
        });

        rig.engine.process(&mut buf, MAX_BLOCK_SIZE);
        assert!(rig.engine.renderer.is_playing());
        // Initial snapshot retired by the audio thread is reclaimed on the control thread.
        assert!(rig.snapshot_tx.reclaim());
        assert!(!rig.snapshot_tx.reclaim());
    }

    #[test]
    fn live_bpm_changes_rescale_playhead_and_advance_monotonically() {
        let sr = 48_000;
        let mut project = Project::empty(120.0);
        let assets = tempo_model::AssetStore::new();
        let mut rig = make_rig(sr, &project, &assets);

        rig.cmd_tx.publish(TransportCommand {
            playing: true,
            ..Default::default()
        });
        let mut buf = StereoBuffer::new();
        // Advance 24,000 samples = 1.0 beat at 120 BPM.
        for _ in 0..(24_000 / MAX_BLOCK_SIZE) {
            rig.engine.process(&mut buf, MAX_BLOCK_SIZE);
        }
        let mut prev_beats = project
            .tempo
            .samples_to_tick(rig.engine.playhead_samples(), sr)
            .to_beats();
        assert!((prev_beats - 1.0).abs() < 0.02);

        // Continuously drag BPM upward from 120 -> 180 across 30 consecutive blocks.
        for step in 1..=30 {
            project.tempo.bpm = 120.0 + step as f64 * 2.0;
            rig.snapshot_tx
                .publish(ArrangementSnapshot::from_project(&project, &assets, sr));
            rig.engine.process(&mut buf, MAX_BLOCK_SIZE);
            rig.engine.publish_transport(step as u64 * 2_000_000);

            let beats = project
                .tempo
                .samples_to_tick(rig.engine.playhead_samples(), sr)
                .to_beats();
            assert!(
                beats > prev_beats,
                "playhead stalled or jumped backward at step {step}: prev={prev_beats}, now={beats}"
            );
            prev_beats = beats;
            let _ = rig.transport_rx.pull();
            assert!((rig.transport_rx.get().bpm - project.tempo.bpm).abs() < 1e-6);
        }
    }

    #[test]
    fn same_block_seek_and_bpm_change_rescales_seek_to_new_tempo() {
        let sr = 48_000;
        let mut project = Project::empty(120.0);
        let assets = tempo_model::AssetStore::new();
        let mut rig = make_rig(sr, &project, &assets);

        // Seek to beat 2.0 and change BPM to 240 BPM in the same block before audio processes either.
        rig.cmd_tx.publish(TransportCommand {
            playing: false,
            seek_tick: Tick::from_beats(2.0),
            seek_gen: 1,
            ..Default::default()
        });
        project.tempo.bpm = 240.0;
        rig.snapshot_tx
            .publish(ArrangementSnapshot::from_project(&project, &assets, sr));

        let mut buf = StereoBuffer::new();
        rig.engine.process(&mut buf, MAX_BLOCK_SIZE);

        // Beat 2.0 at 240 BPM is 24,000 samples.
        assert_eq!(rig.engine.playhead_samples(), 24_000);
    }

    #[test]
    fn muted_or_active_track_with_nan_inf_never_poisons_other_tracks() {
        let sr = 48_000;
        let mut project = Project::empty(120.0);
        let mut assets = tempo_model::AssetStore::new();
        let clean_track = project.add_track("Clean", ColorRgb::new(255, 255, 255), 1.0, false);
        let muted_bad_track = project.add_track("MutedBad", ColorRgb::new(255, 0, 0), 1.0, true);
        let live_bad_track = project.add_track("LiveBad", ColorRgb::new(255, 128, 0), 1.0, false);

        let clean_samples = vec![0.4f32; 2048];
        let clean_id = assets.register(Arc::new(AudioData {
            sample_rate: sr,
            channels: vec![clean_samples.clone(), clean_samples.clone()],
            mono_mix: clean_samples,
        }));
        let bad_samples = vec![f32::NAN; 2048];
        let bad_id = assets.register(Arc::new(AudioData {
            sample_rate: sr,
            channels: vec![bad_samples.clone(), vec![f32::INFINITY; 2048]],
            mono_mix: bad_samples,
        }));
        let len = project.tempo.samples_to_tick(2048, sr);
        project.add_audio_clip(clean_track, "clean", clean_id, Tick::ZERO, len);
        project.add_audio_clip(muted_bad_track, "muted_nan", bad_id, Tick::ZERO, len);
        project.add_audio_clip(live_bad_track, "live_nan", bad_id, Tick::ZERO, len);

        let snap = ArrangementSnapshot::from_project(&project, &assets, sr);
        let mut renderer = AudioRenderer::new(sr, &snap);
        renderer.start_offline(0);

        let mut buf = StereoBuffer::new();
        // Skip initial 2.5ms clip-edge fade-in (120 frames) and inspect steady-state samples.
        renderer.render_block(&snap, &mut buf, MAX_BLOCK_SIZE, None);
        renderer.render_block(&snap, &mut buf, MAX_BLOCK_SIZE, None);
        for i in 0..MAX_BLOCK_SIZE {
            assert!(
                buf.left()[i].is_finite() && (buf.left()[i] - 0.4).abs() < 1e-4,
                "master left[{i}] was poisoned: {}",
                buf.left()[i]
            );
            assert!(
                buf.right()[i].is_finite() && (buf.right()[i] - 0.4).abs() < 1e-4,
                "master right[{i}] was poisoned: {}",
                buf.right()[i]
            );
        }
    }
}

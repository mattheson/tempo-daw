use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use rtrb::{Consumer, Producer};
use tempo_dsp::{AudioBuffer, MAX_BLOCK_SIZE, Sanitizer, Smoother, clip_edge_fade};

use crate::snapshot::{ArrangementSnapshot, SnapshotClip};

const MAX_TRACK_SMOOTHERS: usize = 128;
const GAIN_SMOOTH_MS: f32 = 5.0;
const PLAY_FADE_MS: f32 = 3.0;
const SEEK_XFADE_MS: f32 = 5.0;
const CLIP_FADE_MS: f32 = 2.5;

#[derive(Clone, Copy)]
struct SeekCrossfade {
    old_pos: u64,
    elapsed: usize,
    total: usize,
}

/// Control messages sent lock-free from the UI/control thread to the realtime audio thread.
pub enum EngineCommand {
    Play,
    Pause,
    Seek { sample: u64, generation: u64 },
    SwapSnapshot(Box<ArrangementSnapshot>),
}

/// Lock-free atomic playback state published by the audio thread for the UI.
#[derive(Default)]
pub struct Telemetry {
    playhead_samples: AtomicU64,
    applied_seek_gen: AtomicU64,
    is_playing: AtomicBool,
    clipped: AtomicBool,
    faulted: AtomicBool,
}

impl Telemetry {
    pub fn playhead_samples(&self) -> u64 {
        self.playhead_samples.load(Ordering::Relaxed)
    }

    pub fn applied_seek_gen(&self) -> u64 {
        self.applied_seek_gen.load(Ordering::Acquire)
    }

    pub fn is_playing(&self) -> bool {
        self.is_playing.load(Ordering::Relaxed)
    }

    pub fn take_clipped(&self) -> bool {
        self.clipped.swap(false, Ordering::Relaxed)
    }

    pub fn faulted(&self) -> bool {
        self.faulted.load(Ordering::Relaxed)
    }

    pub(crate) fn set_faulted(&self) {
        self.faulted.store(true, Ordering::Relaxed);
    }
}

/// Pure pull-based realtime audio engine.
/// Never allocates, locks, or drops heap memory during `process()`.
pub struct AudioEngine {
    sample_rate: u32,
    playhead_samples: u64,
    /// Render position that advances during the brief pause fade-out tail without moving `playhead_samples`.
    render_pos: u64,
    applied_seek_gen: u64,
    is_playing: bool,
    snapshot: Box<ArrangementSnapshot>,

    cmd_rx: Consumer<EngineCommand>,
    drop_tx: Producer<Box<ArrangementSnapshot>>,
    telemetry: Arc<Telemetry>,

    track_gain_smoothers: Vec<Smoother>,
    track_gain_block: Vec<f32>,
    play_fade: Smoother,
    seek_xfade: Option<SeekCrossfade>,
    seek_xfade_frames: usize,
    xfade_buf: AudioBuffer,
    clip_fade_frames: u64,
    sanitizer: Sanitizer,
}

impl AudioEngine {
    pub fn new(
        sample_rate: u32,
        initial_snapshot: Box<ArrangementSnapshot>,
        cmd_rx: Consumer<EngineCommand>,
        drop_tx: Producer<Box<ArrangementSnapshot>>,
        telemetry: Arc<Telemetry>,
    ) -> Self {
        let sr = sample_rate as f32;
        let mut track_gain_smoothers = Vec::with_capacity(MAX_TRACK_SMOOTHERS);
        for i in 0..MAX_TRACK_SMOOTHERS {
            let init = initial_snapshot
                .tracks
                .get(i)
                .map(|t| t.effective_gain)
                .unwrap_or(0.0);
            track_gain_smoothers.push(Smoother::new(sr, GAIN_SMOOTH_MS, init));
        }

        let seek_xfade_frames = ((SEEK_XFADE_MS * 0.001 * sr).round() as usize).max(1);
        let clip_fade_frames = ((CLIP_FADE_MS * 0.001 * sr).round() as u64).max(1);

        Self {
            sample_rate,
            playhead_samples: 0,
            render_pos: 0,
            applied_seek_gen: 0,
            is_playing: false,
            snapshot: initial_snapshot,
            cmd_rx,
            drop_tx,
            telemetry,
            track_gain_smoothers,
            track_gain_block: vec![0.0; MAX_BLOCK_SIZE],
            play_fade: Smoother::new(sr, PLAY_FADE_MS, 0.0),
            seek_xfade: None,
            seek_xfade_frames,
            xfade_buf: AudioBuffer::stereo(MAX_BLOCK_SIZE),
            clip_fade_frames,
            sanitizer: Sanitizer::new(2, sr),
        }
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn playhead_samples(&self) -> u64 {
        self.playhead_samples
    }

    fn drain_commands(&mut self) {
        let prev_render_pos = self.render_pos;
        let was_audible = self.is_playing || self.play_fade.current() > 1e-5;
        let mut did_seek = false;

        while let Ok(cmd) = self.cmd_rx.pop() {
            match cmd {
                EngineCommand::Play => {
                    self.is_playing = true;
                    self.render_pos = self.playhead_samples;
                    self.play_fade.set_target(1.0);
                }
                EngineCommand::Pause => {
                    self.is_playing = false;
                    self.play_fade.set_target(0.0);
                }
                EngineCommand::Seek { sample, generation } => {
                    self.playhead_samples = sample;
                    self.render_pos = sample;
                    self.applied_seek_gen = generation;
                    did_seek = true;
                }
                EngineCommand::SwapSnapshot(new_snap) => {
                    for (i, track) in new_snap.tracks.iter().enumerate() {
                        if let Some(sm) = self.track_gain_smoothers.get_mut(i) {
                            sm.set_target(track.effective_gain);
                        }
                    }
                    let old = std::mem::replace(&mut self.snapshot, new_snap);
                    // Send replaced snapshot back to the control thread for deallocation.
                    let _ = self.drop_tx.push(old);
                }
            }
        }

        if did_seek && was_audible && self.render_pos != prev_render_pos {
            // Overlap-crossfade from the exact outgoing sample position into the new seek target.
            self.seek_xfade = Some(SeekCrossfade {
                old_pos: prev_render_pos,
                elapsed: 0,
                total: self.seek_xfade_frames,
            });
        }
    }

    /// Render up to `MAX_BLOCK_SIZE` planar stereo frames into `out`.
    pub fn process(&mut self, out: &mut AudioBuffer, frames: usize) {
        let frames = frames.min(out.max_frames()).min(MAX_BLOCK_SIZE);
        self.drain_commands();
        out.clear(frames);

        let should_render = self.is_playing || self.play_fade.current() > 1e-5;
        if should_render && frames > 0 {
            let block_start = self.render_pos;
            let block_end = block_start + frames as u64;
            let xfade_frames = self
                .seek_xfade
                .map(|xf| (xf.total - xf.elapsed).min(frames))
                .unwrap_or(0);
            if xfade_frames > 0 {
                self.xfade_buf.clear(xfade_frames);
            }

            let num_tracks = self
                .snapshot
                .tracks
                .len()
                .min(self.track_gain_smoothers.len());

            for track_idx in 0..num_tracks {
                // Advance every track smoother once per block so gains stay continuous even across silence.
                let smoother = &mut self.track_gain_smoothers[track_idx];
                for dst in &mut self.track_gain_block[..frames] {
                    *dst = smoother.next();
                }

                let track = &self.snapshot.tracks[track_idx];
                let (pan_l, pan_r) = constant_power_pan(track.pan);

                for clip in &self.snapshot.clips {
                    if clip.track_index != track_idx {
                        continue;
                    }
                    if clip.end_sample > block_start && clip.start_sample < block_end {
                        mix_clip_into_stereo(
                            clip,
                            block_start,
                            frames,
                            &self.track_gain_block[..frames],
                            pan_l,
                            pan_r,
                            self.clip_fade_frames,
                            out,
                        );
                    }
                    if let Some(xf) = self.seek_xfade {
                        let old_start = xf.old_pos;
                        let old_end = old_start + xfade_frames as u64;
                        if xfade_frames > 0
                            && clip.end_sample > old_start
                            && clip.start_sample < old_end
                        {
                            mix_clip_into_stereo(
                                clip,
                                old_start,
                                xfade_frames,
                                &self.track_gain_block[..xfade_frames],
                                pan_l,
                                pan_r,
                                self.clip_fade_frames,
                                &mut self.xfade_buf,
                            );
                        }
                    }
                }
            }

            if let Some(mut xf) = self.seek_xfade {
                let (out_l, out_r) = out.stereo_mut(xfade_frames);
                let old_l = self.xfade_buf.channel(0);
                let old_r = self.xfade_buf.channel(1);
                let inv_total = 1.0 / xf.total as f32;
                for i in 0..xfade_frames {
                    let t = (xf.elapsed + i) as f32 * inv_total;
                    let fade_in = 0.5 - 0.5 * (std::f32::consts::PI * t).cos();
                    let fade_out = 1.0 - fade_in;
                    out_l[i] = out_l[i] * fade_in + old_l[i] * fade_out;
                    out_r[i] = out_r[i] * fade_in + old_r[i] * fade_out;
                }
                xf.old_pos += xfade_frames as u64;
                xf.elapsed += xfade_frames;
                self.seek_xfade = if xf.elapsed >= xf.total {
                    None
                } else {
                    Some(xf)
                };
            }

            // Apply master play/pause de-click fade.
            let (out_l, out_r) = out.stereo_mut(frames);
            for i in 0..frames {
                let g = self.play_fade.next();
                out_l[i] *= g;
                out_r[i] *= g;
            }

            self.render_pos = block_end;
            if self.is_playing {
                self.playhead_samples = block_end;
            }
        } else {
            self.seek_xfade = None;
        }

        let (out_l, out_r) = out.stereo_mut(frames);
        let rep_l = self.sanitizer.process_channel(0, out_l);
        let rep_r = self.sanitizer.process_channel(1, out_r);
        if rep_l.clipped || rep_r.clipped {
            self.telemetry.clipped.store(true, Ordering::Relaxed);
        }

        self.telemetry
            .playhead_samples
            .store(self.playhead_samples, Ordering::Relaxed);
        self.telemetry
            .applied_seek_gen
            .store(self.applied_seek_gen, Ordering::Release);
        self.telemetry
            .is_playing
            .store(self.is_playing, Ordering::Relaxed);
    }
}

#[inline]
fn constant_power_pan(pan: f32) -> (f32, f32) {
    let angle = (pan.clamp(-1.0, 1.0) + 1.0) * 0.25 * std::f32::consts::PI;
    (angle.cos() * std::f32::consts::SQRT_2, angle.sin() * std::f32::consts::SQRT_2)
}

#[inline]
fn sample_channel_lerp(channel: &[f32], pos: f64) -> f32 {
    if pos < 0.0 || channel.is_empty() {
        return 0.0;
    }
    let idx = pos as usize;
    if idx >= channel.len() {
        return 0.0;
    }
    let s0 = channel[idx];
    let s1 = channel.get(idx + 1).copied().unwrap_or(0.0);
    let frac = (pos - idx as f64) as f32;
    s0 + (s1 - s0) * frac
}

#[allow(clippy::too_many_arguments)]
fn mix_clip_into_stereo(
    clip: &SnapshotClip,
    block_start: u64,
    frames: usize,
    track_gains: &[f32],
    pan_l: f32,
    pan_r: f32,
    clip_fade_frames: u64,
    out: &mut AudioBuffer,
) {
    let block_end = block_start + frames as u64;
    let overlap_start = clip.start_sample.max(block_start);
    let overlap_end = clip.end_sample.min(block_end);
    if overlap_end <= overlap_start {
        return;
    }

    let clip_len = clip.end_sample - clip.start_sample;
    let channels = &clip.asset.channels;
    if channels.is_empty() {
        return;
    }
    let src_l = &channels[0];
    let src_r = if channels.len() >= 2 {
        &channels[1]
    } else {
        &channels[0]
    };

    let (out_l, out_r) = out.stereo_mut(frames);
    let start_i = (overlap_start - block_start) as usize;
    let end_i = (overlap_end - block_start) as usize;

    for i in start_i..end_i {
        let abs_sample = block_start + i as u64;
        let frame_in_clip = abs_sample - clip.start_sample;
        let src_pos = clip.source_offset_samples + frame_in_clip as f64 * clip.sample_rate_ratio;

        let fade = clip_edge_fade(frame_in_clip, clip_len, clip_fade_frames);
        let gain = track_gains[i] * clip.gain * fade;

        let l = sample_channel_lerp(src_l, src_pos);
        let r = sample_channel_lerp(src_r, src_pos);
        out_l[i] += l * gain * pan_l;
        out_r[i] += r * gain * pan_r;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtrb::RingBuffer;
    use tempo_model::{AudioData, ColorRgb, Project, Tick};

    #[test]
    fn renders_clip_at_exact_sample_offset() {
        let sr = 48_000;
        let mut project = Project::empty(120.0);
        let track_id = project.add_track("Test", ColorRgb::new(255, 255, 255), 1.0, false);

        // Constant 0.5 signal (1000 samples) placed at sample 64.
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
        let telemetry = Arc::new(Telemetry::default());

        let mut engine = AudioEngine::new(sr, snap, cmd_rx, drop_tx, telemetry);
        cmd_tx.push(EngineCommand::Play).unwrap();

        let mut buf = AudioBuffer::stereo(MAX_BLOCK_SIZE);
        engine.process(&mut buf, 128);

        // First 64 samples before clip start must be silent.
        assert!(buf.channel(0)[..64].iter().all(|&s| s.abs() < 1e-6));
        // Samples after the clip starts (and fades in) must be non-zero.
        assert!(buf.channel(0)[100..128].iter().any(|&s| s > 0.01));
        assert_eq!(engine.playhead_samples(), 128);

        // Seek back to 0 and pause.
        cmd_tx
            .push(EngineCommand::Seek {
                sample: 0,
                generation: 1,
            })
            .unwrap();
        cmd_tx.push(EngineCommand::Pause).unwrap();
        engine.process(&mut buf, 128);
        assert_eq!(engine.playhead_samples(), 0);
        let _ = Tick::ZERO;
    }

    #[test]
    fn seek_mid_clip_crossfades_without_step_click() {
        let sr = 48_000;
        let mut project = Project::empty(120.0);
        let track_id = project.add_track("Test", ColorRgb::new(255, 255, 255), 1.0, false);

        // 100 Hz sine wave (1 second) so any mid-clip seek creates a phase jump unless crossfaded.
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
        let telemetry = Arc::new(Telemetry::default());

        let mut engine = AudioEngine::new(sr, snap, cmd_rx, drop_tx, telemetry);
        cmd_tx.push(EngineCommand::Play).unwrap();

        let mut buf = AudioBuffer::stereo(MAX_BLOCK_SIZE);
        // Play past initial fade-in so we are at full amplitude (~20 ms).
        for _ in 0..8 {
            engine.process(&mut buf, 128);
        }
        let last_before_seek = buf.channel(0)[127];

        // Seek to an opposite-phase sample mid-clip.
        cmd_tx
            .push(EngineCommand::Seek {
                sample: 10_000,
                generation: 1,
            })
            .unwrap();
        engine.process(&mut buf, 128);

        // Across the seek boundary, adjacent samples must remain smooth (no step discontinuity).
        let mut prev = last_before_seek;
        for &s in &buf.channel(0)[..128] {
            assert!(
                (s - prev).abs() < 0.03,
                "discontinuity across seek: prev={prev}, curr={s}"
            );
            prev = s;
        }
    }
}

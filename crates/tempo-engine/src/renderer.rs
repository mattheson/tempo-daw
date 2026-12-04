use tempo_dsp::{AudioBuffer, MAX_BLOCK_SIZE, Sanitizer, Smoother, clip_edge_fade};
use tempo_model::TrackId;

use crate::snapshot::{ArrangementSnapshot, SnapshotClip};
use crate::telemetry::{MAX_METER_TRACKS, Telemetry, measure_stereo_block};
use crate::transport::Transport;

const GAIN_SMOOTH_MS: f32 = 5.0;
const PAN_SMOOTH_MS: f32 = 5.0;
const PLAY_FADE_MS: f32 = 3.0;
const SEEK_XFADE_MS: f32 = 5.0;
const CLIP_FADE_MS: f32 = 2.5;

#[derive(Clone, Copy)]
struct SeekCrossfade {
    old_pos: u64,
    elapsed: usize,
    total: usize,
}

#[derive(Clone, Copy)]
struct TrackSmootherSlot {
    track_id: Option<TrackId>,
    gain: Smoother,
    pan: Smoother,
}

/// Pure, zero-alloc, pull-based audio renderer shared by realtime playback, unit tests, and offline bounce.
pub struct AudioRenderer {
    sample_rate: u32,
    transport: Transport,
    track_slots: Vec<TrackSmootherSlot>,
    track_gain_block: Vec<f32>,
    track_pan_l_block: Vec<f32>,
    track_pan_r_block: Vec<f32>,
    track_buf: AudioBuffer,
    xfade_buf: AudioBuffer,
    play_fade: Smoother,
    seek_xfade: Option<SeekCrossfade>,
    seek_xfade_frames: usize,
    clip_fade_frames: u64,
    sanitizer: Sanitizer,
}

impl AudioRenderer {
    pub fn new(sample_rate: u32, initial_snapshot: &ArrangementSnapshot) -> Self {
        let sr = sample_rate.max(1) as f32;
        let mut track_slots = Vec::with_capacity(MAX_METER_TRACKS);
        for i in 0..MAX_METER_TRACKS {
            if let Some(track) = initial_snapshot.tracks.get(i) {
                track_slots.push(TrackSmootherSlot {
                    track_id: Some(track.id),
                    gain: Smoother::new(sr, GAIN_SMOOTH_MS, track.effective_gain),
                    pan: Smoother::new(sr, PAN_SMOOTH_MS, track.pan),
                });
            } else {
                track_slots.push(TrackSmootherSlot {
                    track_id: None,
                    gain: Smoother::new(sr, GAIN_SMOOTH_MS, 0.0),
                    pan: Smoother::new(sr, PAN_SMOOTH_MS, 0.0),
                });
            }
        }

        let mut transport = Transport::default();
        transport.set_loop(
            initial_snapshot.loop_start_sample,
            initial_snapshot.loop_end_sample,
            initial_snapshot.loop_enabled,
        );

        let seek_xfade_frames = ((SEEK_XFADE_MS * 0.001 * sr).round() as usize).max(1);
        let clip_fade_frames = ((CLIP_FADE_MS * 0.001 * sr).round() as u64).max(1);

        Self {
            sample_rate,
            transport,
            track_slots,
            track_gain_block: vec![0.0; MAX_BLOCK_SIZE],
            track_pan_l_block: vec![0.0; MAX_BLOCK_SIZE],
            track_pan_r_block: vec![0.0; MAX_BLOCK_SIZE],
            track_buf: AudioBuffer::stereo(MAX_BLOCK_SIZE),
            xfade_buf: AudioBuffer::stereo(MAX_BLOCK_SIZE),
            play_fade: Smoother::new(sr, PLAY_FADE_MS, 0.0),
            seek_xfade: None,
            seek_xfade_frames,
            clip_fade_frames,
            sanitizer: Sanitizer::new(2, sr),
        }
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn playhead_samples(&self) -> u64 {
        self.transport.playhead_samples
    }

    pub fn is_playing(&self) -> bool {
        self.transport.is_playing
    }

    pub fn is_audible(&self) -> bool {
        self.transport.is_playing || self.play_fade.current() > 1e-5
    }

    pub fn play(&mut self) {
        let prev_pos = self.transport.render_pos;
        let tail_active = !self.transport.is_playing && self.play_fade.current() > 1e-5;
        self.transport.is_playing = true;
        self.transport.render_pos = self.transport.playhead_samples;
        self.play_fade.set_target(1.0);
        // Crossfade seamlessly if Play arrives before a Pause fade-out tail finishes.
        if tail_active && prev_pos != self.transport.render_pos {
            self.start_crossfade(prev_pos);
        }
    }

    pub fn pause(&mut self) {
        self.transport.is_playing = false;
        self.play_fade.set_target(0.0);
    }

    pub fn seek(&mut self, sample: u64) {
        self.transport.playhead_samples = sample;
        self.transport.render_pos = sample;
    }

    /// Configure the renderer for linear offline bounce starting at `start_sample` at unity gain.
    pub fn start_offline(&mut self, start_sample: u64) {
        self.transport.is_playing = true;
        self.transport.playhead_samples = start_sample;
        self.transport.render_pos = start_sample;
        self.transport.loop_enabled = false;
        self.seek_xfade = None;
        self.play_fade.reset(1.0);
    }

    /// Begin an overlap crossfade from `old_pos` into the current `render_pos`.
    pub fn start_crossfade(&mut self, old_pos: u64) {
        if let Some(existing) = self.seek_xfade {
            // If a crossfade just started, keep the original outgoing tail fading out smoothly
            // rather than jumping the outgoing stream during rapid ruler scrubbing.
            if existing.elapsed < existing.total / 2 {
                return;
            }
        }
        self.seek_xfade = Some(SeekCrossfade {
            old_pos,
            elapsed: 0,
            total: self.seek_xfade_frames,
        });
    }

    /// Update per-track smoothers (matched by `TrackId`) and loop settings from a new snapshot.
    pub fn sync_snapshot(&mut self, snapshot: &ArrangementSnapshot) {
        self.transport.set_loop(
            snapshot.loop_start_sample,
            snapshot.loop_end_sample,
            snapshot.loop_enabled,
        );
        let snap_now = !self.is_audible();

        // Update existing slots by TrackId and allocate free slots for newly created tracks.
        for track in &snapshot.tracks {
            if let Some(slot) = self
                .track_slots
                .iter_mut()
                .find(|s| s.track_id == Some(track.id))
            {
                if snap_now {
                    slot.gain.reset(track.effective_gain);
                    slot.pan.reset(track.pan);
                } else {
                    slot.gain.set_target(track.effective_gain);
                    slot.pan.set_target(track.pan);
                }
            } else if let Some(free) = self.track_slots.iter_mut().find(|s| s.track_id.is_none()) {
                free.track_id = Some(track.id);
                free.gain.reset(track.effective_gain);
                free.pan.reset(track.pan);
            }
        }

        // Release slots belonging to deleted tracks so their TrackId slots can be reused.
        for slot in &mut self.track_slots {
            if let Some(id) = slot.track_id {
                if !snapshot.tracks.iter().any(|t| t.id == id) {
                    slot.track_id = None;
                    slot.gain.reset(0.0);
                    slot.pan.reset(0.0);
                }
            }
        }
    }

    /// Render up to `MAX_BLOCK_SIZE` planar stereo frames into `out`.
    pub fn render_block(
        &mut self,
        snapshot: &ArrangementSnapshot,
        out: &mut AudioBuffer,
        frames: usize,
        telemetry: Option<&Telemetry>,
    ) {
        let frames = frames.min(out.max_frames()).min(MAX_BLOCK_SIZE);
        out.clear(frames);

        if frames == 0 {
            return;
        }

        let should_render = self.is_audible();
        if !should_render {
            self.seek_xfade = None;
            // Snap smoothers to target while paused so mute/gain edits never leak a burst on Play.
            for track in &snapshot.tracks {
                if let Some(slot) = self
                    .track_slots
                    .iter_mut()
                    .find(|s| s.track_id == Some(track.id))
                {
                    slot.gain.reset(track.effective_gain);
                    slot.pan.reset(track.pan);
                }
            }
            let (out_l, out_r) = out.stereo_mut(frames);
            let rep_l = self.sanitizer.process_channel(0, out_l);
            let rep_r = self.sanitizer.process_channel(1, out_r);
            if let Some(tel) = telemetry {
                if rep_l.clipped || rep_r.clipped {
                    tel.set_clipped();
                }
                tel.record_master_meter(0.0, 0.0, 0.0, 0.0);
            }
            return;
        }

        let (slices, next_pos) = if self.transport.is_playing {
            self.transport.split_block(self.transport.render_pos, frames)
        } else {
            let end = self.transport.render_pos + frames as u64;
            (
                [
                    Some(crate::transport::TransportSlice {
                        start_sample: self.transport.render_pos,
                        out_offset: 0,
                        frames,
                    }),
                    None,
                ],
                end,
            )
        };

        if let Some(s0) = slices[0] {
            self.render_monotonic_slice(
                snapshot,
                s0.start_sample,
                s0.out_offset,
                s0.frames,
                out,
                telemetry,
            );
            let hit_loop_end = self.transport.is_playing
                && self.transport.loop_enabled
                && s0.start_sample + s0.frames as u64 == self.transport.loop_end;
            if slices[1].is_some() || hit_loop_end {
                // Overlap-crossfade seamlessly from loop_end into loop_start at the wrap sample.
                self.start_crossfade(self.transport.loop_end);
            }
        }

        if let Some(s1) = slices[1] {
            self.render_monotonic_slice(
                snapshot,
                s1.start_sample,
                s1.out_offset,
                s1.frames,
                out,
                telemetry,
            );
        }

        // Apply master play/pause de-click fade.
        let (out_l, out_r) = out.stereo_mut(frames);
        for i in 0..frames {
            let g = self.play_fade.next();
            out_l[i] *= g;
            out_r[i] *= g;
        }

        self.transport.render_pos = next_pos;
        if self.transport.is_playing {
            self.transport.playhead_samples = next_pos;
        }

        let (out_l, out_r) = out.stereo_mut(frames);
        let rep_l = self.sanitizer.process_channel(0, out_l);
        let rep_r = self.sanitizer.process_channel(1, out_r);
        if let Some(tel) = telemetry {
            if rep_l.clipped || rep_r.clipped {
                tel.set_clipped();
            }
            let (pk_l, pk_r, rms_l, rms_r) = measure_stereo_block(out_l, out_r, frames);
            tel.record_master_meter(pk_l, pk_r, rms_l, rms_r);
        }
    }

    fn render_monotonic_slice(
        &mut self,
        snapshot: &ArrangementSnapshot,
        slice_start: u64,
        out_offset: usize,
        slice_frames: usize,
        out: &mut AudioBuffer,
        telemetry: Option<&Telemetry>,
    ) {
        if slice_frames == 0 {
            return;
        }

        let slice_end = slice_start + slice_frames as u64;
        let xfade = self.seek_xfade;
        let xfade_frames = xfade
            .map(|xf| (xf.total - xf.elapsed).min(slice_frames))
            .unwrap_or(0);

        for (track_idx, track) in snapshot.tracks.iter().enumerate() {
            // Advance per-track gain and pan smoothers once per slice.
            if let Some(slot) = self
                .track_slots
                .iter_mut()
                .find(|s| s.track_id == Some(track.id))
            {
                for i in 0..slice_frames {
                    self.track_gain_block[i] = slot.gain.next();
                    let (pl, pr) = constant_power_pan(slot.pan.next());
                    self.track_pan_l_block[i] = pl;
                    self.track_pan_r_block[i] = pr;
                }
            } else {
                let (pl, pr) = constant_power_pan(track.pan);
                self.track_gain_block[..slice_frames].fill(track.effective_gain);
                self.track_pan_l_block[..slice_frames].fill(pl);
                self.track_pan_r_block[..slice_frames].fill(pr);
            }

            let mut track_has_new = false;
            let mut track_has_old = false;

            for clip in &snapshot.clips {
                if clip.track_index != track_idx {
                    continue;
                }
                if clip.end_sample > slice_start && clip.start_sample < slice_end {
                    if !track_has_new {
                        self.track_buf.clear(slice_frames);
                        track_has_new = true;
                    }
                    mix_clip_into_stereo(
                        clip,
                        slice_start,
                        0,
                        slice_frames,
                        &self.track_gain_block[..slice_frames],
                        &self.track_pan_l_block[..slice_frames],
                        &self.track_pan_r_block[..slice_frames],
                        self.clip_fade_frames,
                        &mut self.track_buf,
                    );
                }
                if let Some(xf) = xfade {
                    let old_start = xf.old_pos;
                    let old_end = old_start + xfade_frames as u64;
                    if xfade_frames > 0 && clip.end_sample > old_start && clip.start_sample < old_end
                    {
                        if !track_has_old {
                            self.xfade_buf.clear(xfade_frames);
                            track_has_old = true;
                        }
                        mix_clip_into_stereo(
                            clip,
                            old_start,
                            0,
                            xfade_frames,
                            &self.track_gain_block[..xfade_frames],
                            &self.track_pan_l_block[..xfade_frames],
                            &self.track_pan_r_block[..xfade_frames],
                            self.clip_fade_frames,
                            &mut self.xfade_buf,
                        );
                    }
                }
            }

            if !track_has_new && !track_has_old {
                continue;
            }
            if !track_has_new {
                self.track_buf.clear(slice_frames);
            }

            if let Some(xf) = xfade {
                let (tr_l, tr_r) = self.track_buf.stereo_mut(xfade_frames);
                let inv_total = 1.0 / xf.total as f32;
                if track_has_old {
                    let old_l = self.xfade_buf.channel(0);
                    let old_r = self.xfade_buf.channel(1);
                    for i in 0..xfade_frames {
                        let t = (xf.elapsed + i) as f32 * inv_total;
                        let fade_in = 0.5 - 0.5 * (std::f32::consts::PI * t).cos();
                        let fade_out = 1.0 - fade_in;
                        tr_l[i] = tr_l[i] * fade_in + old_l[i] * fade_out;
                        tr_r[i] = tr_r[i] * fade_in + old_r[i] * fade_out;
                    }
                } else {
                    for i in 0..xfade_frames {
                        let t = (xf.elapsed + i) as f32 * inv_total;
                        let fade_in = 0.5 - 0.5 * (std::f32::consts::PI * t).cos();
                        tr_l[i] *= fade_in;
                        tr_r[i] *= fade_in;
                    }
                }
            }

            let tr_l = self.track_buf.channel(0);
            let tr_r = self.track_buf.channel(1);
            if let Some(tel) = telemetry {
                let fade_scale = self.play_fade.current();
                let (pk_l, pk_r, rms_l, rms_r) = measure_stereo_block(tr_l, tr_r, slice_frames);
                tel.record_track_meter(
                    track_idx,
                    pk_l * fade_scale,
                    pk_r * fade_scale,
                    rms_l * fade_scale,
                    rms_r * fade_scale,
                );
            }

            let (out_l, out_r) = out.stereo_mut(out_offset + slice_frames);
            for i in 0..slice_frames {
                out_l[out_offset + i] += tr_l[i];
                out_r[out_offset + i] += tr_r[i];
            }
        }

        if let Some(mut xf) = xfade {
            xf.old_pos += xfade_frames as u64;
            xf.elapsed += xfade_frames;
            self.seek_xfade = if xf.elapsed >= xf.total {
                None
            } else {
                Some(xf)
            };
        }
    }
}

#[inline]
fn constant_power_pan(pan: f32) -> (f32, f32) {
    let angle = (pan.clamp(-1.0, 1.0) + 1.0) * 0.25 * std::f32::consts::PI;
    (
        angle.cos() * std::f32::consts::SQRT_2,
        angle.sin() * std::f32::consts::SQRT_2,
    )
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
    slice_start: u64,
    out_offset: usize,
    slice_frames: usize,
    track_gains: &[f32],
    pan_l: &[f32],
    pan_r: &[f32],
    clip_fade_frames: u64,
    out: &mut AudioBuffer,
) {
    let slice_end = slice_start + slice_frames as u64;
    let overlap_start = clip.start_sample.max(slice_start);
    let overlap_end = clip.end_sample.min(slice_end);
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

    let (out_l, out_r) = out.stereo_mut(out_offset + slice_frames);
    let start_i = (overlap_start - slice_start) as usize;
    let end_i = (overlap_end - slice_start) as usize;

    for i in start_i..end_i {
        let out_i = out_offset + i;
        let abs_sample = slice_start + i as u64;
        let frame_in_clip = abs_sample - clip.start_sample;
        let src_pos = clip.source_offset_samples + frame_in_clip as f64 * clip.sample_rate_ratio;

        let fade = clip_edge_fade(frame_in_clip, clip_len, clip_fade_frames);
        let gain = track_gains[out_i] * clip.gain * fade;

        let l = sample_channel_lerp(src_l, src_pos);
        let r = sample_channel_lerp(src_r, src_pos);
        out_l[out_i] += l * gain * pan_l[out_i];
        out_r[out_i] += r * gain * pan_r[out_i];
    }
}

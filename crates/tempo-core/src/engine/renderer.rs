//! Pure, zero-allocation stereo audio renderer ([`AudioRenderer`]) shared by realtime playback,
//! offline WAV bounce, and unit tests.

use crate::dsp::{
    MAX_BLOCK_SIZE, Smoother, StereoBuffer, clip_edge_fade, sanitize_slice, sanitize_track_slice,
};
use crate::model::TrackId;

use super::snapshot::{ArrangementSnapshot, SnapshotClip};
use super::telemetry::{AudibleSlice, MAX_METER_TRACKS, Telemetry, measure_stereo_block};

/// One monotonic half-open interval `[start_sample, start_sample + frames)` in output-device
/// sample frames that never crosses a loop boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TransportSlice {
    start_sample: u64,
    frames: usize,
    wrapped_loop: bool,
}

/// Pure sample-domain transport clock with loop-boundary monotonic slicing.
#[derive(Clone, Copy, Debug, Default)]
struct Transport {
    /// Authoritative playhead position in output-device sample frames.
    playhead_samples: u64,
    /// Render cursor (output-device frames) that keeps advancing through pause fade-out tails
    /// while `playhead_samples` stays parked.
    render_pos: u64,
    is_playing: bool,
    loop_start: u64,
    loop_end: u64,
    loop_enabled: bool,
}

impl Transport {
    fn set_loop(&mut self, start: u64, end: u64, enabled: bool) {
        self.loop_start = start;
        self.loop_end = end;
        self.loop_enabled = enabled && end > start;
    }

    /// Return the next monotonic [`TransportSlice`] of up to `max_frames` without crossing
    /// `loop_end`, paired with the cursor position after the slice (wrapping to `loop_start` on
    /// boundary hit).
    fn next_slice(&self, start_sample: u64, max_frames: usize) -> (TransportSlice, u64) {
        if max_frames == 0 {
            return (
                TransportSlice {
                    start_sample,
                    frames: 0,
                    wrapped_loop: false,
                },
                start_sample,
            );
        }
        if !self.loop_enabled || self.loop_end <= self.loop_start || start_sample >= self.loop_end {
            let end = start_sample + max_frames as u64;
            return (
                TransportSlice {
                    start_sample,
                    frames: max_frames,
                    wrapped_loop: false,
                },
                end,
            );
        }

        let until_loop_end = (self.loop_end - start_sample) as usize;
        if max_frames >= until_loop_end {
            (
                TransportSlice {
                    start_sample,
                    frames: until_loop_end,
                    wrapped_loop: true,
                },
                self.loop_start,
            )
        } else {
            (
                TransportSlice {
                    start_sample,
                    frames: max_frames,
                    wrapped_loop: false,
                },
                start_sample + max_frames as u64,
            )
        }
    }
}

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
    /// When set (loop wrap), outgoing tail excludes clips that begin at or after this sample.
    max_clip_start: Option<u64>,
}

#[derive(Clone, Copy)]
struct TrackSmootherSlot {
    track_id: Option<TrackId>,
    gain: Smoother,
    pan: Smoother,
}

struct TrackMixBlock<'a> {
    gains: &'a [f32],
    pan_l: &'a [f32],
    pan_r: &'a [f32],
}

/// Audible DAC presentation timing and command generations for a single realtime
/// [`AudioRenderer::render_block_timed`] call.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BlockTiming {
    /// Monotonic nanoseconds since [`super::host::AudioHost`] startup when frame 0 of this block
    /// becomes audible at the DAC.
    pub block_start_ns: u64,
    pub seek_gen: u64,
    pub play_gen: u64,
}

/// Pure, zero-allocation, pull-based stereo audio renderer shared by realtime playback, unit
/// tests, and offline bounce.
///
/// # Thread / RT Contract
/// [`AudioRenderer::new`] allocates fixed-size scratch buffers and smoother slots for up to
/// [`MAX_METER_TRACKS`] tracks. Every method after construction is RT-safe (zero heap allocation,
/// zero locks, zero drops).
pub struct AudioRenderer {
    sample_rate: u32,
    transport: Transport,
    /// Per-track smoother slots aligned 1:1 with `snapshot.tracks[0..active_slot_count]` by
    /// [`AudioRenderer::sync_snapshot`].
    track_slots: Vec<TrackSmootherSlot>,
    scratch_slots: Vec<TrackSmootherSlot>,
    active_slot_count: usize,
    track_gain_block: [f32; MAX_BLOCK_SIZE],
    track_pan_l_block: [f32; MAX_BLOCK_SIZE],
    track_pan_r_block: [f32; MAX_BLOCK_SIZE],
    xfade_gain_block: [f32; MAX_BLOCK_SIZE],
    track_buf: StereoBuffer,
    xfade_buf: StereoBuffer,
    play_fade: Smoother,
    seek_xfade: Option<SeekCrossfade>,
    seek_xfade_frames: usize,
    clip_fade_frames: u64,
}

impl AudioRenderer {
    /// Allocate fixed-capacity scratch buffers and smoother state seeded from `initial_snapshot`.
    ///
    /// `sample_rate` is clamped to `>= 1` Hz. Call on the control or worker thread before entering
    /// the RT audio loop.
    pub fn new(sample_rate: u32, initial_snapshot: &ArrangementSnapshot) -> Self {
        let sample_rate = sample_rate.max(1);
        let sr = sample_rate as f32;
        let empty_slot = TrackSmootherSlot {
            track_id: None,
            gain: Smoother::new(sr, GAIN_SMOOTH_MS, 0.0),
            pan: Smoother::new(sr, PAN_SMOOTH_MS, 0.0),
        };
        let mut track_slots = vec![empty_slot; MAX_METER_TRACKS];
        let scratch_slots = vec![empty_slot; MAX_METER_TRACKS];
        let active_slot_count = initial_snapshot.tracks.len().min(MAX_METER_TRACKS);
        for (slot, track) in track_slots
            .iter_mut()
            .zip(initial_snapshot.tracks.iter())
            .take(active_slot_count)
        {
            slot.track_id = Some(track.id);
            slot.gain.reset(track.effective_gain);
            slot.pan.reset(track.pan);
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
            scratch_slots,
            active_slot_count,
            track_gain_block: [0.0; MAX_BLOCK_SIZE],
            track_pan_l_block: [0.0; MAX_BLOCK_SIZE],
            track_pan_r_block: [0.0; MAX_BLOCK_SIZE],
            xfade_gain_block: [0.0; MAX_BLOCK_SIZE],
            track_buf: StereoBuffer::new(),
            xfade_buf: StereoBuffer::new(),
            play_fade: Smoother::new(sr, PLAY_FADE_MS, 0.0),
            seek_xfade: None,
            seek_xfade_frames,
            clip_fade_frames,
        }
    }

    /// Current playhead position in output-device sample frames.
    pub fn playhead_samples(&self) -> u64 {
        self.transport.playhead_samples
    }

    pub fn render_pos(&self) -> u64 {
        self.transport.render_pos
    }

    /// Restore `render_pos` without moving `playhead_samples` so pause fade-out tails continue
    /// from the outgoing position after a same-block seek + pause.
    pub fn restore_render_pos(&mut self, pos: u64) {
        self.transport.render_pos = pos;
    }

    pub fn is_playing(&self) -> bool {
        self.transport.is_playing
    }

    /// Return `true` while playing or while a pause fade-out tail remains above the `1e-5` floor.
    pub fn is_audible(&self) -> bool {
        self.transport.is_playing || self.play_fade.current() > 1e-5
    }

    pub fn play(&mut self) {
        let prev_pos = self.transport.render_pos;
        let was_playing = self.transport.is_playing;
        let tail_active = !was_playing && self.play_fade.current() > 1e-5;
        self.transport.is_playing = true;
        self.transport.render_pos = self.transport.playhead_samples;
        self.play_fade.set_target(1.0);
        // Crossfade seamlessly if Play arrives before a Pause fade-out tail finishes.
        if tail_active && prev_pos != self.transport.render_pos {
            self.start_crossfade(prev_pos, false, None);
        }
    }

    pub fn pause(&mut self) {
        self.transport.is_playing = false;
        self.play_fade.set_target(0.0);
    }

    /// Jump both `playhead_samples` and `render_pos` to `sample` (output-device frames).
    pub fn seek(&mut self, sample: u64) {
        self.transport.playhead_samples = sample;
        self.transport.render_pos = sample;
    }

    /// Rescale the sample playhead by `old_bpm / new_bpm` on live tempo edits to preserve musical
    /// position atomically on the RT thread.
    pub fn rescale_for_bpm(&mut self, old_bpm: f64, new_bpm: f64) {
        let ratio = old_bpm / new_bpm;
        let rescaled = (self.transport.playhead_samples as f64 * ratio).round() as u64;
        self.transport.playhead_samples = rescaled;
        self.transport.render_pos = rescaled;
    }

    /// Configure the renderer for linear offline bounce from `start_sample` (output-device frames)
    /// at unity gain with looping disabled.
    pub fn start_offline(&mut self, start_sample: u64) {
        self.transport.is_playing = true;
        self.transport.playhead_samples = start_sample;
        self.transport.render_pos = start_sample;
        self.transport.loop_enabled = false;
        self.seek_xfade = None;
        self.play_fade.reset(1.0);
    }

    /// Begin a raised-cosine overlap crossfade (`SEEK_XFADE_MS`) from `old_pos` (output-device
    /// frames) into current `render_pos`.
    ///
    /// When `force` is `false` (rapid ruler scrubbing), an active crossfade under 50% complete is
    /// preserved to avoid re-triggering clicks. `max_clip_start` excludes clips starting at or
    /// after `loop_end` from the outgoing loop-wrap tail.
    pub fn start_crossfade(&mut self, old_pos: u64, force: bool, max_clip_start: Option<u64>) {
        if !force {
            if let Some(existing) = self.seek_xfade {
                if existing.elapsed < existing.total / 2 {
                    return;
                }
            }
        }
        self.seek_xfade = Some(SeekCrossfade {
            old_pos,
            elapsed: 0,
            total: self.seek_xfade_frames,
            max_clip_start,
        });
    }

    /// Align per-track smoothers 1:1 with `snapshot.tracks` (preserving state by [`TrackId`]) and
    /// update loop bounds (RT-safe).
    ///
    /// Snaps smoother values immediately while inaudible so mute or gain edits made while paused
    /// never leak a transient burst on resume.
    pub fn sync_snapshot(&mut self, snapshot: &ArrangementSnapshot) {
        self.transport.set_loop(
            snapshot.loop_start_sample,
            snapshot.loop_end_sample,
            snapshot.loop_enabled,
        );
        let snap_now = !self.is_audible();
        let prev_count = self.active_slot_count;
        std::mem::swap(&mut self.track_slots, &mut self.scratch_slots);

        let next_count = snapshot.tracks.len().min(self.track_slots.len());
        for (i, track) in snapshot.tracks.iter().take(next_count).enumerate() {
            if let Some(prev) = self.scratch_slots[..prev_count]
                .iter()
                .find(|s| s.track_id == Some(track.id))
            {
                let mut slot = *prev;
                if snap_now {
                    slot.gain.reset(track.effective_gain);
                    slot.pan.reset(track.pan);
                } else {
                    slot.gain.set_target(track.effective_gain);
                    slot.pan.set_target(track.pan);
                }
                self.track_slots[i] = slot;
            } else {
                let slot = &mut self.track_slots[i];
                slot.track_id = Some(track.id);
                slot.gain.reset(track.effective_gain);
                slot.pan.reset(track.pan);
            }
        }
        self.active_slot_count = next_count;
    }

    /// Render up to [`MAX_BLOCK_SIZE`] planar stereo frames into `out` (RT-safe).
    pub fn render_block(
        &mut self,
        snapshot: &ArrangementSnapshot,
        out: &mut StereoBuffer,
        frames: usize,
        telemetry: Option<&Telemetry>,
    ) {
        self.render_block_inner(snapshot, out, frames, telemetry, None);
    }

    /// Render up to [`MAX_BLOCK_SIZE`] planar stereo frames and push each monotonic playing slice
    /// with its half-open DAC presentation interval `[start_ns, end_ns)` into `telemetry`
    /// (RT-safe).
    pub(crate) fn render_block_timed(
        &mut self,
        snapshot: &ArrangementSnapshot,
        out: &mut StereoBuffer,
        frames: usize,
        telemetry: Option<&Telemetry>,
        timing: BlockTiming,
    ) {
        self.render_block_inner(snapshot, out, frames, telemetry, Some(timing));
    }

    fn render_block_inner(
        &mut self,
        snapshot: &ArrangementSnapshot,
        out: &mut StereoBuffer,
        frames: usize,
        telemetry: Option<&Telemetry>,
        timing: Option<BlockTiming>,
    ) {
        let frames = frames.min(MAX_BLOCK_SIZE);
        out.clear(frames);

        if frames == 0 {
            return;
        }

        if !self.is_audible() {
            self.seek_xfade = None;
            // Snap smoothers to target while paused so mute/gain edits never leak a burst on Play.
            for (slot, track) in self
                .track_slots
                .iter_mut()
                .take(self.active_slot_count)
                .zip(snapshot.tracks.iter())
            {
                slot.gain.reset(track.effective_gain);
                slot.pan.reset(track.pan);
            }
            if let Some(tel) = telemetry {
                tel.record_master_meter(0.0, 0.0, 0.0, 0.0);
            }
            return;
        }

        let sr = self.sample_rate as u128;
        let mut cur_pos = self.transport.render_pos;
        let mut out_offset = 0;
        while out_offset < frames {
            let remaining = frames - out_offset;
            let (slice, next_pos) = self.transport.next_slice(cur_pos, remaining);

            self.render_monotonic_slice(
                snapshot,
                slice.start_sample,
                out_offset,
                slice.frames,
                out,
                telemetry,
            );
            if self.transport.is_playing && slice.frames > 0 {
                if let (Some(tel), Some(t)) = (telemetry, timing) {
                    let start_ns = t
                        .block_start_ns
                        .saturating_add(((out_offset as u128 * 1_000_000_000) / sr) as u64);
                    let end_ns = t.block_start_ns.saturating_add(
                        (((out_offset + slice.frames) as u128 * 1_000_000_000) / sr) as u64,
                    );
                    tel.push_audible_slice(AudibleSlice {
                        start_ns,
                        end_ns,
                        start_sample: slice.start_sample,
                        frames: slice.frames as u32,
                        bpm: snapshot.bpm,
                        seek_gen: t.seek_gen,
                        play_gen: t.play_gen,
                    });
                }
            }
            if slice.wrapped_loop {
                // Crossfade only clips already sounding before `loop_end` so clips starting
                // right at `loop_end` never bleed into a silent loop region.
                self.start_crossfade(
                    self.transport.loop_end,
                    true,
                    Some(self.transport.loop_end),
                );
            }

            out_offset += slice.frames;
            cur_pos = next_pos;
        }

        // Apply master play/pause de-click fade.
        let (out_l, out_r) = out.stereo_mut(frames);
        for i in 0..frames {
            let g = self.play_fade.next();
            out_l[i] *= g;
            out_r[i] *= g;
        }

        self.transport.render_pos = cur_pos;
        if self.transport.is_playing {
            self.transport.playhead_samples = cur_pos;
        }

        let (out_l, out_r) = out.stereo_mut(frames);
        let clipped_l = sanitize_slice(out_l);
        let clipped_r = sanitize_slice(out_r);
        if let Some(tel) = telemetry {
            if clipped_l || clipped_r {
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
        out: &mut StereoBuffer,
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
        if let Some(xf) = xfade {
            let inv_total = 1.0 / xf.total as f32;
            for i in 0..xfade_frames {
                let t = (xf.elapsed + i) as f32 * inv_total;
                self.xfade_gain_block[i] = 0.5 - 0.5 * (std::f32::consts::PI * t).cos();
            }
        }

        for (track_idx, track) in snapshot.tracks.iter().enumerate() {
            // Advance per-track gain and pan smoothers once per slice (avoiding trig at steady pan).
            let mut track_muted = false;
            if let Some(slot) = self.track_slots[..self.active_slot_count].get_mut(track_idx) {
                if slot.gain.is_settled() {
                    let g = slot.gain.current();
                    if g == 0.0 {
                        track_muted = true;
                    } else {
                        self.track_gain_block[..slice_frames].fill(g);
                    }
                } else {
                    for g in &mut self.track_gain_block[..slice_frames] {
                        *g = slot.gain.next();
                    }
                }
                if slot.pan.is_settled() {
                    if !track_muted {
                        let (pl, pr) = constant_power_pan(slot.pan.current());
                        self.track_pan_l_block[..slice_frames].fill(pl);
                        self.track_pan_r_block[..slice_frames].fill(pr);
                    }
                } else if track_muted {
                    for _ in 0..slice_frames {
                        let _ = slot.pan.next();
                    }
                } else {
                    for i in 0..slice_frames {
                        let (pl, pr) = constant_power_pan(slot.pan.next());
                        self.track_pan_l_block[i] = pl;
                        self.track_pan_r_block[i] = pr;
                    }
                }
            } else if track.effective_gain == 0.0 {
                track_muted = true;
            } else {
                let (pl, pr) = constant_power_pan(track.pan);
                self.track_gain_block[..slice_frames].fill(track.effective_gain);
                self.track_pan_l_block[..slice_frames].fill(pl);
                self.track_pan_r_block[..slice_frames].fill(pr);
            }

            if track_muted {
                continue;
            }

            let track_clips = &snapshot.clips[track.clip_range.clone()];
            if track_clips.is_empty() {
                continue;
            }

            let mut track_has_new = false;
            let mut track_has_old = false;
            let mix_block = TrackMixBlock {
                gains: &self.track_gain_block[..slice_frames],
                pan_l: &self.track_pan_l_block[..slice_frames],
                pan_r: &self.track_pan_r_block[..slice_frames],
            };
            let xfade_mix_block = TrackMixBlock {
                gains: &self.track_gain_block[..xfade_frames],
                pan_l: &self.track_pan_l_block[..xfade_frames],
                pan_r: &self.track_pan_r_block[..xfade_frames],
            };

            for clip in track_clips {
                if clip.end_sample > slice_start && clip.start_sample < slice_end {
                    if !track_has_new {
                        self.track_buf.clear(slice_frames);
                        track_has_new = true;
                    }
                    mix_clip_into_stereo(
                        clip,
                        slice_start,
                        slice_frames,
                        &mix_block,
                        self.clip_fade_frames,
                        &mut self.track_buf,
                    );
                }
                if let Some(xf) = xfade {
                    let excluded = xf
                        .max_clip_start
                        .is_some_and(|limit| clip.start_sample >= limit);
                    let old_start = xf.old_pos;
                    let old_end = old_start + xfade_frames as u64;
                    if !excluded
                        && xfade_frames > 0
                        && clip.end_sample > old_start
                        && clip.start_sample < old_end
                    {
                        if !track_has_old {
                            self.xfade_buf.clear(xfade_frames);
                            track_has_old = true;
                        }
                        mix_clip_into_stereo(
                            clip,
                            old_start,
                            xfade_frames,
                            &xfade_mix_block,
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

            if xfade_frames > 0 {
                let (tr_l, tr_r) = self.track_buf.stereo_mut(xfade_frames);
                if track_has_old {
                    let old_l = self.xfade_buf.left();
                    let old_r = self.xfade_buf.right();
                    for i in 0..xfade_frames {
                        let fade_in = self.xfade_gain_block[i];
                        let fade_out = 1.0 - fade_in;
                        tr_l[i] = tr_l[i] * fade_in + old_l[i] * fade_out;
                        tr_r[i] = tr_r[i] * fade_in + old_r[i] * fade_out;
                    }
                } else {
                    for i in 0..xfade_frames {
                        let fade_in = self.xfade_gain_block[i];
                        tr_l[i] *= fade_in;
                        tr_r[i] *= fade_in;
                    }
                }
            }

            // Isolate non-finite, subnormal, and overflow-prone values per track before metering
            // and master summing while preserving internal >0 dBFS mixing headroom.
            {
                let (tr_l, tr_r) = self.track_buf.stereo_mut(slice_frames);
                sanitize_track_slice(tr_l);
                sanitize_track_slice(tr_r);
            }

            let tr_l = self.track_buf.left();
            let tr_r = self.track_buf.right();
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

/// Map stereo pan in `[-1.0, 1.0]` to constant-power linear `(left, right)` gains normalized to
/// `(1.0, 1.0)` at center (`0.0`).
#[inline]
fn constant_power_pan(pan: f32) -> (f32, f32) {
    let angle = (pan.clamp(-1.0, 1.0) + 1.0) * 0.25 * std::f32::consts::PI;
    (
        angle.cos() * std::f32::consts::SQRT_2,
        angle.sin() * std::f32::consts::SQRT_2,
    )
}

/// Linearly interpolate `channel` at fractional asset-native frame index `pos`, returning `0.0`
/// for negative, `NaN`, or out-of-bounds positions.
#[inline]
fn sample_channel_lerp(channel: &[f32], pos: f64) -> f32 {
    if !(pos >= 0.0) || channel.is_empty() {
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

/// Mix the overlap between `clip` and `[slice_start, slice_start + slice_frames)` (output-device
/// frames) into `out` using linear resampling and [`clip_edge_fade`].
fn mix_clip_into_stereo(
    clip: &SnapshotClip,
    slice_start: u64,
    slice_frames: usize,
    mix: &TrackMixBlock<'_>,
    clip_fade_frames: u64,
    out: &mut StereoBuffer,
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

    let (out_l, out_r) = out.stereo_mut(slice_frames);
    let start_i = (overlap_start - slice_start) as usize;
    let end_i = (overlap_end - slice_start) as usize;

    for i in start_i..end_i {
        let abs_sample = slice_start + i as u64;
        let frame_in_clip = abs_sample - clip.start_sample;
        let src_pos = clip.source_offset_samples + frame_in_clip as f64 * clip.sample_rate_ratio;

        let fade = clip_edge_fade(frame_in_clip, clip_len, clip_fade_frames);
        let gain = mix.gains[i] * clip.gain * fade;

        let l = sample_channel_lerp(src_l, src_pos);
        let r = sample_channel_lerp(src_r, src_pos);
        out_l[i] += l * gain * mix.pan_l[i];
        out_r[i] += r * gain * mix.pan_r[i];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_loop_shorter_than_block_without_overrunning_loop_end() {
        let mut t = Transport::default();
        t.set_loop(100, 104, true);

        let mut pos = 103;
        let mut remaining = 10;
        let mut slices = Vec::new();
        while remaining > 0 {
            let (slice, next) = t.next_slice(pos, remaining);
            assert!(slice.start_sample + slice.frames as u64 <= 104);
            slices.push(slice);
            pos = next;
            remaining -= slice.frames;
        }
        assert_eq!(
            slices,
            vec![
                TransportSlice {
                    start_sample: 103,
                    frames: 1,
                    wrapped_loop: true
                },
                TransportSlice {
                    start_sample: 100,
                    frames: 4,
                    wrapped_loop: true
                },
                TransportSlice {
                    start_sample: 100,
                    frames: 4,
                    wrapped_loop: true
                },
                TransportSlice {
                    start_sample: 100,
                    frames: 1,
                    wrapped_loop: false
                },
            ]
        );
        assert_eq!(pos, 101);
    }
}

//! Immutable, pre-resolved arrangement snapshots compiled on the control thread for lock-free
//! realtime rendering and offline bounce.

use std::ops::Range;
use std::sync::Arc;

use crate::model::{AssetStore, AudioData, Project, TrackId};

/// Pre-resolved track mix parameters for the audio thread, referencing a contiguous slice of
/// [`ArrangementSnapshot::clips`].
#[derive(Clone, Debug)]
pub struct SnapshotTrack {
    pub id: TrackId,
    /// Linear amplitude in `[0.0, 1.0]`, already resolved against mute/solo (`0.0` when muted or
    /// solo-suppressed).
    pub effective_gain: f32,
    /// Stereo pan in `[-1.0, 1.0]` (`-1.0` full left, `0.0` center, `+1.0` full right).
    pub pan: f32,
    /// Half-open index range `[start, end)` into [`ArrangementSnapshot::clips`].
    pub clip_range: Range<usize>,
}

/// Pre-resolved audio clip positioned in output-device sample frames for lock-free playback.
#[derive(Clone, Debug)]
pub struct SnapshotClip {
    /// Shared PCM asset; control thread retains [`AssetStore`] references and reclaims retired
    /// snapshots so the RT thread never drops the last [`Arc`].
    pub asset: Arc<AudioData>,
    /// Inclusive timeline start in output-device sample frames.
    pub start_sample: u64,
    /// Exclusive timeline end in output-device sample frames, capped at asset EOF.
    pub end_sample: u64,
    /// Starting offset inside `asset` in asset-native sample frames.
    pub source_offset_samples: f64,
    /// Resampling ratio `asset.sample_rate / engine_sample_rate` (source frames per output frame).
    pub sample_rate_ratio: f64,
    /// Non-negative linear clip amplitude (defaults to `1.0` if the source gain was non-finite).
    pub gain: f32,
}

/// Immutable, RT-safe snapshot of a [`Project`] compiled on the control thread.
///
/// Published across the control-to-RT boundary via [`super::AudioHost::sync_project`] and
/// read immutably on the CoreAudio RT thread or offline bounce worker.
#[derive(Clone, Debug)]
pub struct ArrangementSnapshot {
    /// Output device sample rate in Hz used to precompute all timeline sample positions.
    pub sample_rate: u32,
    /// Project tempo in beats per minute at snapshot compile time.
    pub bpm: f64,
    /// Inclusive loop start in output-device sample frames.
    pub loop_start_sample: u64,
    /// Exclusive loop end in output-device sample frames.
    pub loop_end_sample: u64,
    /// `true` only when looping is enabled and `loop_end_sample > loop_start_sample`.
    pub loop_enabled: bool,
    pub tracks: Vec<SnapshotTrack>,
    /// Clips grouped contiguously by track index so each [`SnapshotTrack`] slices
    /// `clips[track.clip_range]`.
    pub clips: Vec<SnapshotClip>,
}

impl ArrangementSnapshot {
    /// Compile an immutable [`ArrangementSnapshot`] from `project` and `assets` at
    /// `engine_sample_rate` Hz.
    ///
    /// Runs on the control thread. Resolves mute/solo audibility, clamps non-finite gains and
    /// pans, converts musical [`crate::model::Tick`] spans into half-open output-frame intervals
    /// `[start_sample, end_sample)`, and caps clip ends at asset EOF.
    pub fn from_project(project: &Project, assets: &AssetStore, engine_sample_rate: u32) -> Self {
        let any_solo = project.any_solo();
        let track_count = project.tracks.len();
        let mut per_track: Vec<Vec<SnapshotClip>> = vec![Vec::new(); track_count];

        for clip in &project.clips {
            let Some(asset_id) = clip.asset_id else {
                continue;
            };
            let Some(asset) = assets.get(asset_id) else {
                continue;
            };
            let Some(track_index) = project.track_index(clip.track_id) else {
                continue;
            };

            let start_sample = project.tempo.tick_to_samples(clip.start, engine_sample_rate);
            let timeline_end = project
                .tempo
                .tick_to_samples(clip.end(), engine_sample_rate)
                .max(start_sample);
            let sample_rate_ratio =
                asset.sample_rate.max(1) as f64 / engine_sample_rate.max(1) as f64;
            let source_offset_samples = clip.source_offset_samples as f64;
            let remaining_src = (asset.frame_count() as f64 - source_offset_samples).max(0.0);
            let playable_out_frames = (remaining_src / sample_rate_ratio).floor() as u64;
            // Cap clip end at asset EOF so clip-edge micro-fades always reach 0.0 before silence.
            let end_sample = timeline_end.min(start_sample.saturating_add(playable_out_frames));
            if end_sample <= start_sample {
                continue;
            }

            per_track[track_index].push(SnapshotClip {
                asset: Arc::clone(asset),
                start_sample,
                end_sample,
                source_offset_samples,
                sample_rate_ratio,
                gain: if clip.gain.is_finite() {
                    clip.gain.max(0.0)
                } else {
                    1.0
                },
            });
        }

        let total_clips: usize = per_track.iter().map(Vec::len).sum();
        let mut clips = Vec::with_capacity(total_clips);
        let tracks = project
            .tracks
            .iter()
            .zip(per_track)
            .map(|(t, mut track_clips)| {
                let start = clips.len();
                clips.append(&mut track_clips);
                let end = clips.len();
                let audible = t.is_audible(any_solo);
                let gain = if t.gain.is_finite() {
                    t.gain.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let pan = if t.pan.is_finite() {
                    t.pan.clamp(-1.0, 1.0)
                } else {
                    0.0
                };
                SnapshotTrack {
                    id: t.id,
                    effective_gain: if audible { gain } else { 0.0 },
                    pan,
                    clip_range: start..end,
                }
            })
            .collect();

        let loop_start_sample = project
            .tempo
            .tick_to_samples(project.loop_region.start, engine_sample_rate);
        let loop_end_sample = project
            .tempo
            .tick_to_samples(project.loop_region.end, engine_sample_rate);

        Self {
            sample_rate: engine_sample_rate,
            bpm: project.tempo.bpm,
            loop_start_sample,
            loop_end_sample,
            loop_enabled: project.loop_region.enabled && loop_end_sample > loop_start_sample,
            tracks,
            clips,
        }
    }
}

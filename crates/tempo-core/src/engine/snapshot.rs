use std::ops::Range;
use std::sync::Arc;

use crate::model::{AssetStore, AudioData, Project, TrackId};

/// Pre-resolved track mix parameters for the audio thread, with a contiguous slice into `clips`.
#[derive(Clone, Debug)]
pub struct SnapshotTrack {
    pub id: TrackId,
    pub effective_gain: f32,
    pub pan: f32,
    pub clip_range: Range<usize>,
}

/// Pre-resolved audio clip positioned in output device samples for lock-free playback.
#[derive(Clone, Debug)]
pub struct SnapshotClip {
    pub asset: Arc<AudioData>,
    pub start_sample: u64,
    pub end_sample: u64,
    pub source_offset_samples: f64,
    pub sample_rate_ratio: f64,
    pub gain: f32,
}

/// Immutable, RT-safe snapshot of a `Project` compiled on the control thread and swapped onto the audio thread.
#[derive(Clone, Debug)]
pub struct ArrangementSnapshot {
    pub sample_rate: u32,
    pub bpm: f64,
    pub loop_start_sample: u64,
    pub loop_end_sample: u64,
    pub loop_enabled: bool,
    pub tracks: Vec<SnapshotTrack>,
    /// Clips grouped contiguously by track index so each track slices `clips[track.clip_range]`.
    pub clips: Vec<SnapshotClip>,
}

impl ArrangementSnapshot {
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

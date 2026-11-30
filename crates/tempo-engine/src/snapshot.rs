use std::sync::Arc;

use tempo_model::{AudioData, Project, TrackId};

/// Pre-resolved track mix parameters for the audio thread.
#[derive(Clone, Debug)]
pub struct SnapshotTrack {
    pub id: TrackId,
    pub effective_gain: f32,
    pub pan: f32,
}

/// Pre-resolved audio clip positioned in output device samples for lock-free playback.
#[derive(Clone, Debug)]
pub struct SnapshotClip {
    pub asset: Arc<AudioData>,
    pub track_index: usize,
    pub start_sample: u64,
    pub end_sample: u64,
    pub source_offset_samples: f64,
    pub sample_rate_ratio: f64,
    pub gain: f32,
}

/// Immutable, RT-safe snapshot of a `Project` compiled on the control thread and swapped onto the audio thread.
#[derive(Clone, Debug)]
pub struct ArrangementSnapshot {
    pub bpm: f64,
    pub sample_rate: u32,
    pub tracks: Vec<SnapshotTrack>,
    pub clips: Vec<SnapshotClip>,
}

impl ArrangementSnapshot {
    pub fn empty(sample_rate: u32) -> Self {
        Self {
            bpm: 120.0,
            sample_rate,
            tracks: Vec::new(),
            clips: Vec::new(),
        }
    }

    pub fn from_project(project: &Project, engine_sample_rate: u32) -> Self {
        let tracks = project
            .tracks
            .iter()
            .map(|t| {
                let audible = project.is_track_audible(t.id);
                SnapshotTrack {
                    id: t.id,
                    effective_gain: if audible { t.gain } else { 0.0 },
                    pan: t.pan.clamp(-1.0, 1.0),
                }
            })
            .collect();

        let mut clips = Vec::new();
        for clip in &project.clips {
            let Some(asset_id) = clip.asset_id else {
                continue;
            };
            let Some(asset) = project.asset(asset_id) else {
                continue;
            };
            let Some(track_index) = project.track_index(clip.track_id) else {
                continue;
            };

            let start_sample = project.tempo.tick_to_samples(clip.start, engine_sample_rate);
            let end_sample = project
                .tempo
                .tick_to_samples(clip.end(), engine_sample_rate)
                .max(start_sample);
            if end_sample == start_sample {
                continue;
            }

            clips.push(SnapshotClip {
                asset: Arc::clone(asset),
                track_index,
                start_sample,
                end_sample,
                source_offset_samples: clip.source_offset_samples as f64,
                sample_rate_ratio: asset.sample_rate as f64 / engine_sample_rate.max(1) as f64,
                gain: clip.gain,
            });
        }

        Self {
            bpm: project.tempo.bpm,
            sample_rate: engine_sample_rate,
            tracks,
            clips,
        }
    }
}

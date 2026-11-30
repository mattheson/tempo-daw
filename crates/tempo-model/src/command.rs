use crate::project::{
    AudioAssetId, AudioClip, ClipId, DEFAULT_SAMPLE_RATE, MIN_CLIP_LENGTH, Project, TrackId,
};
use crate::time::Tick;

/// Typed project mutations forming the control-plane boundary for UI edits, undo/redo, and audio sync.
#[derive(Clone, Debug)]
pub enum Command {
    ToggleTrackMute(TrackId),
    ToggleTrackSolo(TrackId),
    SetTrackGain {
        track_id: TrackId,
        gain: f32,
    },
    SetPlayhead(Tick),
    SetTempo(f64),
    AddAudioClip {
        track_id: TrackId,
        name: String,
        asset_id: AudioAssetId,
        start: Tick,
        length: Tick,
    },
    MoveClip {
        clip_id: ClipId,
        track_id: TrackId,
        start: Tick,
    },
    TrimClipLeft {
        clip_id: ClipId,
        new_start: Tick,
    },
    TrimClipRight {
        clip_id: ClipId,
        new_length: Tick,
    },
    DuplicateClip {
        clip_id: ClipId,
        track_id: TrackId,
        start: Tick,
    },
    DeleteClip(ClipId),
}

/// Optional result returned when applying a `Command`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandOutcome {
    Applied,
    CreatedClip(ClipId),
    NoOp,
}

impl Project {
    pub fn apply(&mut self, cmd: Command) -> CommandOutcome {
        match cmd {
            Command::ToggleTrackMute(track_id) => {
                if let Some(track) = self.track_mut(track_id) {
                    track.muted = !track.muted;
                    CommandOutcome::Applied
                } else {
                    CommandOutcome::NoOp
                }
            }
            Command::ToggleTrackSolo(track_id) => {
                if let Some(track) = self.track_mut(track_id) {
                    track.soloed = !track.soloed;
                    CommandOutcome::Applied
                } else {
                    CommandOutcome::NoOp
                }
            }
            Command::SetTrackGain { track_id, gain } => {
                if let Some(track) = self.track_mut(track_id) {
                    track.gain = gain.clamp(0.0, 1.0);
                    CommandOutcome::Applied
                } else {
                    CommandOutcome::NoOp
                }
            }
            Command::SetPlayhead(tick) => {
                self.playhead = tick.max(Tick::ZERO);
                CommandOutcome::Applied
            }
            Command::SetTempo(bpm) => {
                let clamped = bpm.clamp(20.0, 400.0);
                if (self.tempo.bpm - clamped).abs() < 1e-6 {
                    CommandOutcome::NoOp
                } else {
                    self.tempo.bpm = clamped;
                    CommandOutcome::Applied
                }
            }
            Command::AddAudioClip {
                track_id,
                name,
                asset_id,
                start,
                length,
            } => {
                if self.track(track_id).is_none() || self.asset(asset_id).is_none() {
                    return CommandOutcome::NoOp;
                }
                let id = self.add_audio_clip(track_id, name, asset_id, start, length);
                CommandOutcome::CreatedClip(id)
            }
            Command::MoveClip {
                clip_id,
                track_id,
                start,
            } => {
                if self.track(track_id).is_none() {
                    return CommandOutcome::NoOp;
                }
                if let Some(clip) = self.clip_mut(clip_id) {
                    clip.track_id = track_id;
                    clip.start = start.max(Tick::ZERO);
                    CommandOutcome::Applied
                } else {
                    CommandOutcome::NoOp
                }
            }
            Command::TrimClipLeft { clip_id, new_start } => {
                let tempo = self.tempo.clone();
                let asset_sr = self
                    .clip(clip_id)
                    .and_then(|c| c.asset_id)
                    .and_then(|aid| self.asset(aid))
                    .map(|a| a.sample_rate);
                let sample_rate = asset_sr.unwrap_or(DEFAULT_SAMPLE_RATE);

                let Some(clip) = self.clip_mut(clip_id) else {
                    return CommandOutcome::NoOp;
                };
                let end = clip.end();
                let max_start = end - MIN_CLIP_LENGTH;
                // Asset-backed clips cannot extend earlier than sample 0 of the source file.
                let min_start = if asset_sr.is_some() {
                    let available_left = tempo.samples_to_tick(clip.source_offset_samples, sample_rate);
                    (clip.start - available_left).max(Tick::ZERO)
                } else {
                    Tick::ZERO
                };
                let clamped_start = new_start.max(min_start).min(max_start);
                let delta = clamped_start - clip.start;
                if delta == Tick::ZERO {
                    return CommandOutcome::NoOp;
                }

                let delta_samples = tempo.tick_delta_to_samples(delta, sample_rate);
                let next_offset = (clip.source_offset_samples as i64 + delta_samples).max(0) as u64;

                clip.start = clamped_start;
                clip.length = end - clamped_start;
                clip.source_offset_samples = next_offset;
                CommandOutcome::Applied
            }
            Command::TrimClipRight {
                clip_id,
                new_length,
            } => {
                let tempo = self.tempo.clone();
                let max_length = self.clip(clip_id).and_then(|c| {
                    let asset = self.asset(c.asset_id?)?;
                    let remaining = asset
                        .frame_count()
                        .saturating_sub(c.source_offset_samples as usize);
                    Some(
                        tempo
                            .samples_to_tick(remaining as u64, asset.sample_rate)
                            .max(MIN_CLIP_LENGTH),
                    )
                });
                let Some(clip) = self.clip_mut(clip_id) else {
                    return CommandOutcome::NoOp;
                };
                let clamped = match max_length {
                    Some(max_len) => new_length.clamp(MIN_CLIP_LENGTH, max_len),
                    None => new_length.max(MIN_CLIP_LENGTH),
                };
                clip.length = clamped;
                CommandOutcome::Applied
            }
            Command::DuplicateClip {
                clip_id,
                track_id,
                start,
            } => {
                if self.track(track_id).is_none() {
                    return CommandOutcome::NoOp;
                }
                let Some(src) = self.clip(clip_id).cloned() else {
                    return CommandOutcome::NoOp;
                };
                let new_id = ClipId(self.alloc_id());
                self.clips.push(AudioClip {
                    id: new_id,
                    track_id,
                    start: start.max(Tick::ZERO),
                    ..src
                });
                CommandOutcome::CreatedClip(new_id)
            }
            Command::DeleteClip(clip_id) => {
                let before = self.clips.len();
                self.clips.retain(|c| c.id != clip_id);
                if self.clips.len() != before {
                    CommandOutcome::Applied
                } else {
                    CommandOutcome::NoOp
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::ColorRgb;

    #[test]
    fn move_trim_duplicate_and_delete_clip() {
        let mut p = Project::empty(120.0);
        let t0 = p.add_track("Kick", ColorRgb::new(255, 0, 0), 0.8, false);
        let t1 = p.add_track("808", ColorRgb::new(128, 0, 255), 0.8, false);
        let c0 = p.add_clip(t0, "808.wav", Tick::from_beats(4.0), Tick::from_beats(8.0));

        // Move across tracks and clamp to Tick::ZERO.
        p.apply(Command::MoveClip {
            clip_id: c0,
            track_id: t1,
            start: Tick::from_beats(-2.0),
        });
        assert_eq!(p.clip(c0).unwrap().track_id, t1);
        assert_eq!(p.clip(c0).unwrap().start, Tick::ZERO);

        // Trim left edge right by 2 beats (1.0s at 120 BPM = 48,000 samples).
        p.apply(Command::TrimClipLeft {
            clip_id: c0,
            new_start: Tick::from_beats(2.0),
        });
        let c = p.clip(c0).unwrap();
        assert_eq!(c.start, Tick::from_beats(2.0));
        assert_eq!(c.length, Tick::from_beats(6.0));
        assert_eq!(c.source_offset_samples, 48_000);

        // Trim right edge clamps to MIN_CLIP_LENGTH.
        p.apply(Command::TrimClipRight {
            clip_id: c0,
            new_length: Tick::ZERO,
        });
        assert_eq!(p.clip(c0).unwrap().length, MIN_CLIP_LENGTH);

        // Duplicate preserves source_offset_samples and assigns a fresh ClipId.
        let CommandOutcome::CreatedClip(c1) = p.apply(Command::DuplicateClip {
            clip_id: c0,
            track_id: t0,
            start: Tick::from_beats(8.0),
        }) else {
            panic!("expected CreatedClip");
        };
        assert_ne!(c0, c1);
        assert_eq!(p.clip(c1).unwrap().source_offset_samples, 48_000);

        // Delete removes only the target clip.
        p.apply(Command::DeleteClip(c0));
        assert!(p.clip(c0).is_none());
        assert!(p.clip(c1).is_some());
    }
}

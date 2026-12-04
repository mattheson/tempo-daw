use crate::project::{
    AudioAssetId, AudioClip, ClipId, DEFAULT_SAMPLE_RATE, MIN_CLIP_LENGTH, Project, TrackId,
};
use crate::time::Tick;

/// Immutable drag-origin anchor used by left-edge trim so repeated drag frames never drift.
#[derive(Clone, Copy, Debug)]
pub struct TrimAnchor {
    pub start: Tick,
    pub source_offset_samples: u64,
}

/// Typed project mutations forming the control-plane boundary for UI edits, undo/redo, and audio sync.
#[derive(Clone, Debug)]
pub enum Command {
    ToggleTrackMute(TrackId),
    ToggleTrackSolo(TrackId),
    SetTrackGain {
        track_id: TrackId,
        gain: f32,
    },
    SetTempo(f64),
    ToggleLoop,
    SetLoopRegion {
        start: Tick,
        end: Tick,
        enabled: Option<bool>,
    },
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
        anchor: Option<TrimAnchor>,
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
    SplitClip {
        clip_id: ClipId,
        split_at: Tick,
    },
    DeleteClip(ClipId),
}

/// How applying a `Command` must be synchronized with the real-time audio engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioSync {
    None,
    Snapshot,
    SnapshotAndSeek,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommandEffects {
    pub undoable: bool,
    pub audio_sync: AudioSync,
}

impl Command {
    pub fn effects(&self) -> CommandEffects {
        match self {
            Command::ToggleTrackMute(_)
            | Command::ToggleTrackSolo(_)
            | Command::SetTrackGain { .. }
            | Command::ToggleLoop
            | Command::SetLoopRegion { .. }
            | Command::AddAudioClip { .. }
            | Command::MoveClip { .. }
            | Command::TrimClipLeft { .. }
            | Command::TrimClipRight { .. }
            | Command::DuplicateClip { .. }
            | Command::SplitClip { .. }
            | Command::DeleteClip(_) => CommandEffects {
                undoable: true,
                audio_sync: AudioSync::Snapshot,
            },
            Command::SetTempo(_) => CommandEffects {
                undoable: true,
                audio_sync: AudioSync::SnapshotAndSeek,
            },
        }
    }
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
                if !gain.is_finite() {
                    return CommandOutcome::NoOp;
                }
                let clamped = gain.clamp(0.0, 1.0);
                if let Some(track) = self.track_mut(track_id) {
                    if (track.gain - clamped).abs() < 1e-6 {
                        return CommandOutcome::NoOp;
                    }
                    track.gain = clamped;
                    CommandOutcome::Applied
                } else {
                    CommandOutcome::NoOp
                }
            }
            Command::SetTempo(bpm) => {
                if !bpm.is_finite() {
                    return CommandOutcome::NoOp;
                }
                let clamped = bpm.clamp(20.0, 400.0);
                if (self.tempo.bpm - clamped).abs() < 1e-6 {
                    CommandOutcome::NoOp
                } else {
                    self.tempo.bpm = clamped;
                    CommandOutcome::Applied
                }
            }
            Command::ToggleLoop => {
                self.loop_region.enabled = !self.loop_region.enabled;
                CommandOutcome::Applied
            }
            Command::SetLoopRegion {
                start,
                end,
                enabled,
            } => {
                let start = start.max(Tick::ZERO);
                let end = end.max(start + MIN_CLIP_LENGTH);
                let next_enabled = enabled.unwrap_or(self.loop_region.enabled);
                if self.loop_region.start == start
                    && self.loop_region.end == end
                    && self.loop_region.enabled == next_enabled
                {
                    return CommandOutcome::NoOp;
                }
                self.loop_region.start = start;
                self.loop_region.end = end;
                self.loop_region.enabled = next_enabled;
                CommandOutcome::Applied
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
                let clamped = start.max(Tick::ZERO);
                if let Some(clip) = self.clip_mut(clip_id) {
                    if clip.track_id == track_id && clip.start == clamped {
                        return CommandOutcome::NoOp;
                    }
                    clip.track_id = track_id;
                    clip.start = clamped;
                    CommandOutcome::Applied
                } else {
                    CommandOutcome::NoOp
                }
            }
            Command::TrimClipLeft {
                clip_id,
                new_start,
                anchor,
            } => {
                let tempo = self.tempo.clone();
                let asset_info = self
                    .clip(clip_id)
                    .and_then(|c| c.asset_id)
                    .and_then(|aid| self.asset(aid))
                    .map(|a| (a.sample_rate, a.frame_count() as u64));
                let sample_rate = asset_info.map(|(sr, _)| sr).unwrap_or(DEFAULT_SAMPLE_RATE);

                let Some(clip) = self.clip_mut(clip_id) else {
                    return CommandOutcome::NoOp;
                };
                let end = clip.end();
                let base_start = anchor.map(|a| a.start).unwrap_or(clip.start);
                let base_offset = anchor
                    .map(|a| a.source_offset_samples)
                    .unwrap_or(clip.source_offset_samples);

                let max_start = end - MIN_CLIP_LENGTH;
                // Asset-backed clips cannot extend earlier than sample 0 or past asset EOF.
                let min_start = if asset_info.is_some() {
                    let available_left = tempo.samples_to_tick(base_offset, sample_rate);
                    (base_start - available_left).max(Tick::ZERO)
                } else {
                    Tick::ZERO
                };
                let max_start = if let Some((_, total_frames)) = asset_info {
                    let remaining_from_anchor = total_frames.saturating_sub(base_offset);
                    let max_right =
                        base_start + tempo.samples_to_tick(remaining_from_anchor, sample_rate);
                    max_start.min(max_right)
                } else {
                    max_start
                };
                let clamped_start = new_start.max(min_start).min(max_start.max(min_start));
                let delta_from_anchor = clamped_start - base_start;
                let delta_samples = tempo.tick_delta_to_samples(delta_from_anchor, sample_rate);
                let next_offset = (base_offset as i64 + delta_samples).max(0) as u64;
                let next_offset = if let Some((_, total_frames)) = asset_info {
                    next_offset.min(total_frames)
                } else {
                    next_offset
                };
                let next_length = end - clamped_start;

                if clamped_start == clip.start
                    && next_length == clip.length
                    && next_offset == clip.source_offset_samples
                {
                    return CommandOutcome::NoOp;
                }

                clip.start = clamped_start;
                clip.length = next_length;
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
                            .max(Tick(1)),
                    )
                });
                let Some(clip) = self.clip_mut(clip_id) else {
                    return CommandOutcome::NoOp;
                };
                let clamped = match max_length {
                    Some(max_len) => {
                        let min_len = MIN_CLIP_LENGTH.min(max_len);
                        new_length.clamp(min_len, max_len)
                    }
                    None => new_length.max(MIN_CLIP_LENGTH),
                };
                if clamped == clip.length {
                    return CommandOutcome::NoOp;
                }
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
            Command::SplitClip { clip_id, split_at } => {
                let Some(src) = self.clip(clip_id).cloned() else {
                    return CommandOutcome::NoOp;
                };
                let left_len = split_at - src.start;
                let right_len = src.end() - split_at;
                if left_len < MIN_CLIP_LENGTH || right_len < MIN_CLIP_LENGTH {
                    return CommandOutcome::NoOp;
                }

                let asset_info = src
                    .asset_id
                    .and_then(|aid| self.asset(aid))
                    .map(|a| (a.sample_rate, a.frame_count() as u64));
                let sample_rate = asset_info.map(|(sr, _)| sr).unwrap_or(DEFAULT_SAMPLE_RATE);
                let delta_samples = self.tempo.tick_delta_to_samples(left_len, sample_rate);
                let mut right_offset =
                    (src.source_offset_samples as i64 + delta_samples).max(0) as u64;
                if let Some((_, total_frames)) = asset_info {
                    right_offset = right_offset.min(total_frames);
                }

                let right_id = ClipId(self.alloc_id());
                if let Some(left) = self.clip_mut(clip_id) {
                    left.length = left_len;
                }
                self.clips.push(AudioClip {
                    id: right_id,
                    start: split_at,
                    length: right_len,
                    source_offset_samples: right_offset,
                    ..src
                });
                CommandOutcome::CreatedClip(right_id)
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
            anchor: None,
        });
        let c = p.clip(c0).unwrap();
        assert_eq!(c.start, Tick::from_beats(2.0));
        assert_eq!(c.length, Tick::from_beats(6.0));
        assert_eq!(c.source_offset_samples, 48_000);

        // No-op move returns NoOp (prevents redundant audio snapshot swaps).
        assert_eq!(
            p.apply(Command::MoveClip {
                clip_id: c0,
                track_id: t1,
                start: Tick::from_beats(2.0),
            }),
            CommandOutcome::NoOp
        );

        // NaN gain and tempo are rejected cleanly.
        assert_eq!(
            p.apply(Command::SetTrackGain {
                track_id: t1,
                gain: f32::NAN,
            }),
            CommandOutcome::NoOp
        );
        assert_eq!(p.apply(Command::SetTempo(f64::NAN)), CommandOutcome::NoOp);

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

    #[test]
    fn split_clip_preserves_continuity_and_rejects_short_halves() {
        let mut p = Project::empty(120.0);
        let t0 = p.add_track("808", ColorRgb::new(198, 92, 232), 0.8, false);
        let c0 = p.add_clip(t0, "808.wav", Tick::ZERO, Tick::from_beats(8.0));

        // Splitting outside bounds or leaving a half shorter than MIN_CLIP_LENGTH is a NoOp.
        assert_eq!(
            p.apply(Command::SplitClip {
                clip_id: c0,
                split_at: Tick::ZERO,
            }),
            CommandOutcome::NoOp
        );
        assert_eq!(
            p.apply(Command::SplitClip {
                clip_id: c0,
                split_at: Tick::from_beats(8.0),
            }),
            CommandOutcome::NoOp
        );

        // Split at beat 3 (1.5s at 120 BPM = 72,000 samples at 48 kHz).
        let CommandOutcome::CreatedClip(c_right) = p.apply(Command::SplitClip {
            clip_id: c0,
            split_at: Tick::from_beats(3.0),
        }) else {
            panic!("expected CreatedClip");
        };

        let left = p.clip(c0).unwrap();
        let right = p.clip(c_right).unwrap();
        assert_eq!(left.start, Tick::ZERO);
        assert_eq!(left.length, Tick::from_beats(3.0));
        assert_eq!(left.source_offset_samples, 0);
        assert_eq!(right.start, Tick::from_beats(3.0));
        assert_eq!(right.length, Tick::from_beats(5.0));
        assert_eq!(right.source_offset_samples, 72_000);
    }
}

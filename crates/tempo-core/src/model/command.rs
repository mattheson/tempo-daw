//! Typed project mutation commands ([`Command`]) and [`Project::apply`] execution.

use super::project::{
    AssetStore, AudioAssetId, AudioClip, ClipId, DEFAULT_SAMPLE_RATE, MIN_CLIP_LENGTH, Project,
    TrackId,
};
use super::time::Tick;

/// Immutable drag-origin anchor used by [`Command::TrimClipLeft`] so repeated drag frames never
/// accumulate rounding drift.
#[derive(Clone, Copy, Debug)]
pub struct TrimAnchor {
    /// Clip start [`Tick`] when the drag began.
    pub start: Tick,
    /// Clip `source_offset_samples` in asset native frames when the drag began.
    pub source_offset_samples: u64,
}

/// Typed project mutations forming the control-plane boundary for UI edits, undo/redo, and audio sync.
#[derive(Clone, Debug)]
pub enum Command {
    ToggleTrackMute(TrackId),
    ToggleTrackSolo(TrackId),
    /// Set a track's linear amplitude gain (clamped to `0.0..=1.0`; non-finite values are a no-op).
    SetTrackGain {
        track_id: TrackId,
        gain: f32,
    },
    /// Set project tempo in BPM (clamped to `20.0..=400.0`; non-finite values are a no-op).
    SetTempo(f64),
    ToggleLoop,
    /// Set the half-open `[start, end)` loop range (`start >= Tick::ZERO`,
    /// `end >= start + MIN_CLIP_LENGTH`); `enabled: None` preserves the current toggle state.
    SetLoopRegion {
        start: Tick,
        end: Tick,
        enabled: Option<bool>,
    },
    /// Insert an asset-backed clip and immediately punch out overlapping clips on `track_id`.
    AddAudioClip {
        track_id: TrackId,
        name: String,
        asset_id: AudioAssetId,
        start: Tick,
        length: Tick,
    },
    /// Move a clip to `track_id` and `start` (clamped to `>= Tick::ZERO`).
    ///
    /// Does not resolve overlaps until [`Command::ResolveClipOverlaps`] is applied.
    MoveClip {
        clip_id: ClipId,
        track_id: TrackId,
        start: Tick,
    },
    /// Move a clip's left edge to `new_start`, advancing `source_offset_samples` in asset native
    /// frames while clamping to sample `0`, asset EOF, and minimum clip length.
    TrimClipLeft {
        clip_id: ClipId,
        new_start: Tick,
        anchor: Option<TrimAnchor>,
    },
    /// Resize a clip's right edge to `new_length`, clamping to [`MIN_CLIP_LENGTH`] and remaining
    /// asset frames when asset-backed.
    TrimClipRight {
        clip_id: ClipId,
        new_length: Tick,
    },
    DuplicateClip {
        clip_id: ClipId,
        track_id: TrackId,
        start: Tick,
    },
    /// Split `clip_id` at `split_at` into `[start, split_at)` (keeping `clip_id`) and
    /// `[split_at, end)` (new [`ClipId`]); no-op if either half is shorter than [`MIN_CLIP_LENGTH`].
    SplitClip {
        clip_id: ClipId,
        split_at: Tick,
    },
    /// Punch out any other clips on the same track overlapping `clip_id`.
    ResolveClipOverlaps(ClipId),
    DeleteClip(ClipId),
}

/// Result returned by [`Project::apply`], allowing callers to skip redundant undo entries and
/// audio snapshot swaps on [`CommandOutcome::NoOp`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandOutcome {
    Applied,
    CreatedClip(ClipId),
    NoOp,
}

fn asset_info(assets: &AssetStore, asset_id: Option<AudioAssetId>) -> Option<(u32, u64)> {
    assets
        .get(asset_id?)
        .map(|a| (a.sample_rate, a.frame_count() as u64))
}

/// Advance a clip's `source_offset_samples` across `[from, to]` in its asset's native sample rate
/// (falling back to [`DEFAULT_SAMPLE_RATE`]), clamping to `[0, eof]`.
///
/// Uses [`super::time::TempoMap::samples_between_ticks`] so repeated splits and trims telescope
/// without cumulative rounding drift.
fn shifted_source_offset(
    tempo: &super::time::TempoMap,
    assets: &AssetStore,
    asset_id: Option<AudioAssetId>,
    base_offset: u64,
    from: Tick,
    to: Tick,
) -> u64 {
    let info = asset_info(assets, asset_id);
    let sample_rate = info.map(|(sr, _)| sr).unwrap_or(DEFAULT_SAMPLE_RATE);
    let delta = tempo.samples_between_ticks(from, to, sample_rate);
    let eof = info.map(|(_, total)| total).unwrap_or(u64::MAX);
    (i128::from(base_offset) + delta).clamp(0, i128::from(eof)) as u64
}

impl Project {
    fn clip_asset_info(&self, assets: &AssetStore, clip_id: ClipId) -> Option<(u32, u64)> {
        asset_info(assets, self.clip(clip_id)?.asset_id)
    }

    /// Execute a [`Command`] against the project using `assets` for native sample rate and EOF
    /// bounds.
    ///
    /// Returns [`CommandOutcome::NoOp`] when the target does not exist, an input is non-finite,
    /// or the clamped result leaves project state unchanged.
    pub fn apply(&mut self, cmd: Command, assets: &AssetStore) -> CommandOutcome {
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
                if self.track(track_id).is_none() || assets.get(asset_id).is_none() {
                    return CommandOutcome::NoOp;
                }
                let id = self.add_audio_clip(track_id, name, asset_id, start, length);
                self.resolve_clip_overlaps(id, assets);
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
                let asset_info = self.clip_asset_info(assets, clip_id);
                let sample_rate = asset_info.map(|(sr, _)| sr).unwrap_or(DEFAULT_SAMPLE_RATE);

                let Some(clip) = self.clip_mut(clip_id) else {
                    return CommandOutcome::NoOp;
                };
                let end = clip.end();
                let base_start = anchor.map(|a| a.start).unwrap_or(clip.start);
                let base_offset = anchor
                    .map(|a| a.source_offset_samples)
                    .unwrap_or(clip.source_offset_samples);

                let min_len = MIN_CLIP_LENGTH.min(clip.length);
                let max_start = end - min_len;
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
                let next_offset = shifted_source_offset(
                    &tempo,
                    assets,
                    clip.asset_id,
                    base_offset,
                    base_start,
                    clamped_start,
                );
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
                let max_length =
                    self.clip_asset_info(assets, clip_id)
                        .and_then(|(sr, total_frames)| {
                    let offset = self.clip(clip_id)?.source_offset_samples;
                    let remaining = total_frames.saturating_sub(offset);
                    Some(tempo.samples_to_tick(remaining, sr).max(Tick(1)))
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

                let right_offset = shifted_source_offset(
                    &self.tempo,
                    assets,
                    src.asset_id,
                    src.source_offset_samples,
                    src.start,
                    split_at,
                );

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
            Command::ResolveClipOverlaps(clip_id) => {
                if self.resolve_clip_overlaps(clip_id, assets) {
                    CommandOutcome::Applied
                } else {
                    CommandOutcome::NoOp
                }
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

    /// Trim, split, or remove any other clips on the same track overlapping `winner_id`'s
    /// half-open `[start, end)` range.
    ///
    /// Touching boundaries (`end == start`) are preserved; remainders shorter than
    /// [`MIN_CLIP_LENGTH`] are dropped.
    fn resolve_clip_overlaps(&mut self, winner_id: ClipId, assets: &AssetStore) -> bool {
        let Some(winner) = self.clip(winner_id) else {
            return false;
        };
        let track_id = winner.track_id;
        let w_start = winner.start;
        let w_end = winner.end();
        if w_end <= w_start {
            return false;
        }

        let tempo = self.tempo.clone();
        let mut changed = false;
        let mut split_rights: Vec<AudioClip> = Vec::new();
        let old_clips = std::mem::take(&mut self.clips);
        let mut next_clips = Vec::with_capacity(old_clips.len());

        for mut clip in old_clips {
            if clip.id == winner_id || clip.track_id != track_id {
                next_clips.push(clip);
                continue;
            }
            let c_start = clip.start;
            let c_end = clip.end();
            if c_end <= w_start || c_start >= w_end {
                next_clips.push(clip);
                continue;
            }

            changed = true;
            let left_len = w_start - c_start;
            let right_len = c_end - w_end;
            let keep_left = left_len >= MIN_CLIP_LENGTH;
            let keep_right = right_len >= MIN_CLIP_LENGTH;

            let right_offset = if keep_right {
                shifted_source_offset(
                    &tempo,
                    assets,
                    clip.asset_id,
                    clip.source_offset_samples,
                    c_start,
                    w_end,
                )
            } else {
                0
            };

            match (keep_left, keep_right) {
                (false, false) => {}
                (true, false) => {
                    clip.length = left_len;
                    next_clips.push(clip);
                }
                (false, true) => {
                    clip.start = w_end;
                    clip.length = right_len;
                    clip.source_offset_samples = right_offset;
                    next_clips.push(clip);
                }
                (true, true) => {
                    let right_id = ClipId(self.alloc_id());
                    let right = AudioClip {
                        id: right_id,
                        start: w_end,
                        length: right_len,
                        source_offset_samples: right_offset,
                        ..clip.clone()
                    };
                    clip.length = left_len;
                    next_clips.push(clip);
                    split_rights.push(right);
                }
            }
        }

        next_clips.extend(split_rights);
        self.clips = next_clips;
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::project::ColorRgb;

    #[test]
    fn move_trim_duplicate_and_delete_clip() {
        let mut p = Project::empty(120.0);
        let assets = AssetStore::new();
        let t0 = p.add_track("Kick", ColorRgb::new(255, 0, 0), 0.8, false);
        let t1 = p.add_track("808", ColorRgb::new(128, 0, 255), 0.8, false);
        let c0 = p.add_clip(t0, "808.wav", Tick::from_beats(4.0), Tick::from_beats(8.0));

        // Move across tracks and clamp to Tick::ZERO.
        p.apply(
            Command::MoveClip {
                clip_id: c0,
                track_id: t1,
                start: Tick::from_beats(-2.0),
            },
            &assets,
        );
        assert_eq!(p.clip(c0).unwrap().track_id, t1);
        assert_eq!(p.clip(c0).unwrap().start, Tick::ZERO);

        // Trim left edge right by 2 beats (1.0s at 120 BPM = 48,000 samples).
        p.apply(
            Command::TrimClipLeft {
                clip_id: c0,
                new_start: Tick::from_beats(2.0),
                anchor: None,
            },
            &assets,
        );
        let c = p.clip(c0).unwrap();
        assert_eq!(c.start, Tick::from_beats(2.0));
        assert_eq!(c.length, Tick::from_beats(6.0));
        assert_eq!(c.source_offset_samples, 48_000);

        // No-op move returns NoOp (prevents redundant audio snapshot swaps).
        assert_eq!(
            p.apply(
                Command::MoveClip {
                    clip_id: c0,
                    track_id: t1,
                    start: Tick::from_beats(2.0),
                },
                &assets,
            ),
            CommandOutcome::NoOp
        );

        // NaN gain and tempo are rejected cleanly.
        assert_eq!(
            p.apply(
                Command::SetTrackGain {
                    track_id: t1,
                    gain: f32::NAN,
                },
                &assets,
            ),
            CommandOutcome::NoOp
        );
        assert_eq!(p.apply(Command::SetTempo(f64::NAN), &assets), CommandOutcome::NoOp);

        // Trim right edge clamps to MIN_CLIP_LENGTH.
        p.apply(
            Command::TrimClipRight {
                clip_id: c0,
                new_length: Tick::ZERO,
            },
            &assets,
        );
        assert_eq!(p.clip(c0).unwrap().length, MIN_CLIP_LENGTH);

        // Duplicate preserves source_offset_samples and assigns a fresh ClipId.
        let CommandOutcome::CreatedClip(c1) = p.apply(
            Command::DuplicateClip {
                clip_id: c0,
                track_id: t0,
                start: Tick::from_beats(8.0),
            },
            &assets,
        ) else {
            panic!("expected CreatedClip");
        };
        assert_ne!(c0, c1);
        assert_eq!(p.clip(c1).unwrap().source_offset_samples, 48_000);

        // Delete removes only the target clip.
        p.apply(Command::DeleteClip(c0), &assets);
        assert!(p.clip(c0).is_none());
        assert!(p.clip(c1).is_some());
    }

    #[test]
    fn split_clip_preserves_continuity_and_rejects_short_halves() {
        let mut p = Project::empty(120.0);
        let assets = AssetStore::new();
        let t0 = p.add_track("808", ColorRgb::new(198, 92, 232), 0.8, false);
        let c0 = p.add_clip(t0, "808.wav", Tick::ZERO, Tick::from_beats(8.0));

        // Splitting outside bounds or leaving a half shorter than MIN_CLIP_LENGTH is a NoOp.
        assert_eq!(
            p.apply(
                Command::SplitClip {
                    clip_id: c0,
                    split_at: Tick::ZERO,
                },
                &assets,
            ),
            CommandOutcome::NoOp
        );
        assert_eq!(
            p.apply(
                Command::SplitClip {
                    clip_id: c0,
                    split_at: Tick::from_beats(8.0),
                },
                &assets,
            ),
            CommandOutcome::NoOp
        );

        // Split at beat 3 (1.5s at 120 BPM = 72,000 samples at 48 kHz).
        let CommandOutcome::CreatedClip(c_right) = p.apply(
            Command::SplitClip {
                clip_id: c0,
                split_at: Tick::from_beats(3.0),
            },
            &assets,
        ) else {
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

    #[test]
    fn split_clip_is_independent_of_split_history() {
        let assets = AssetStore::new();
        fn setup() -> (Project, ClipId) {
            let mut p = Project::empty(123.0);
            let t = p.add_track("test", ColorRgb::new(198, 92, 232), 0.8, false);
            let c = p.add_clip(t, "test.wav", Tick::ZERO, Tick::from_beats(16.0));
            (p, c)
        }
        fn split(p: &mut Project, assets: &AssetStore, clip_id: ClipId, beat: f64) -> ClipId {
            match p.apply(
                Command::SplitClip {
                    clip_id,
                    split_at: Tick::from_beats(beat),
                },
                assets,
            ) {
                CommandOutcome::CreatedClip(id) => id,
                other => panic!("expected CreatedClip, got {other:?}"),
            }
        }

        // Direct half-beat split vs. two sequential quarter-beat splits at 123 BPM / 48 kHz.
        let (mut direct, a) = setup();
        let a = split(&mut direct, &assets, a, 0.5);

        let (mut repeated, mut b) = setup();
        b = split(&mut repeated, &assets, b, 0.25);
        b = split(&mut repeated, &assets, b, 0.5);

        let a_clip = direct.clip(a).unwrap();
        let b_clip = repeated.clip(b).unwrap();
        assert_eq!(a_clip.start, b_clip.start);
        assert_eq!(a_clip.length, b_clip.length);
        assert_eq!(a_clip.source_offset_samples, 11_707);
        assert_eq!(a_clip.source_offset_samples, b_clip.source_offset_samples);

        // 32 quarter-beat splits must match a single direct 8-beat split with zero cumulative drift.
        let (mut direct_8, d8) = setup();
        let d8 = split(&mut direct_8, &assets, d8, 8.0);
        let (mut sliced_32, mut cur) = setup();
        for step in 1..=32 {
            cur = split(&mut sliced_32, &assets, cur, step as f64 * 0.25);
        }
        assert_eq!(
            direct_8.clip(d8).unwrap().source_offset_samples,
            sliced_32.clip(cur).unwrap().source_offset_samples
        );
    }

    #[test]
    fn split_clip_asset_backed_uses_asset_rate_and_clamps_eof() {
        use std::sync::Arc;
        use crate::model::audio::AudioData;

        fn setup_44k(frames: usize) -> (Project, AssetStore, ClipId) {
            let mut p = Project::empty(123.0);
            let mut assets = AssetStore::new();
            let t = p.add_track("stem", ColorRgb::new(74, 178, 238), 0.8, false);
            let asset = assets.register(Arc::new(AudioData {
                sample_rate: 44_100,
                channels: vec![vec![0.0; frames]; 2],
                mono_mix: vec![0.0; frames],
            }));
            let CommandOutcome::CreatedClip(cid) = p.apply(
                Command::AddAudioClip {
                    track_id: t,
                    name: "stem.wav".to_string(),
                    asset_id: asset,
                    start: Tick::ZERO,
                    length: Tick::from_beats(4.0),
                },
                &assets,
            ) else {
                panic!("expected CreatedClip");
            };
            (p, assets, cid)
        }

        // 44.1 kHz asset with plenty of frames: repeated splits match direct split.
        let (mut direct, a_assets, a) = setup_44k(100_000);
        let CommandOutcome::CreatedClip(a) = direct.apply(
            Command::SplitClip {
                clip_id: a,
                split_at: Tick::from_beats(0.5),
            },
            &a_assets,
        ) else {
            panic!("expected CreatedClip");
        };
        let (mut repeated, b_assets, b) = setup_44k(100_000);
        let CommandOutcome::CreatedClip(b) = repeated.apply(
            Command::SplitClip {
                clip_id: b,
                split_at: Tick::from_beats(0.25),
            },
            &b_assets,
        ) else {
            panic!("expected CreatedClip");
        };
        let CommandOutcome::CreatedClip(b) = repeated.apply(
            Command::SplitClip {
                clip_id: b,
                split_at: Tick::from_beats(0.5),
            },
            &b_assets,
        ) else {
            panic!("expected CreatedClip");
        };
        assert_eq!(
            direct.clip(a).unwrap().source_offset_samples,
            repeated.clip(b).unwrap().source_offset_samples
        );

        // Short asset (8,000 frames): forward splits past EOF clamp identically.
        let (mut short_direct, sa_assets, sa) = setup_44k(8_000);
        let CommandOutcome::CreatedClip(sa) = short_direct.apply(
            Command::SplitClip {
                clip_id: sa,
                split_at: Tick::from_beats(0.5),
            },
            &sa_assets,
        ) else {
            panic!("expected CreatedClip");
        };
        let (mut short_rep, sb_assets, sb) = setup_44k(8_000);
        let CommandOutcome::CreatedClip(sb) = short_rep.apply(
            Command::SplitClip {
                clip_id: sb,
                split_at: Tick::from_beats(0.25),
            },
            &sb_assets,
        ) else {
            panic!("expected CreatedClip");
        };
        let CommandOutcome::CreatedClip(sb) = short_rep.apply(
            Command::SplitClip {
                clip_id: sb,
                split_at: Tick::from_beats(0.5),
            },
            &sb_assets,
        ) else {
            panic!("expected CreatedClip");
        };
        assert_eq!(short_direct.clip(sa).unwrap().source_offset_samples, 8_000);
        assert_eq!(short_rep.clip(sb).unwrap().source_offset_samples, 8_000);
    }

    #[test]
    fn trim_clip_left_is_independent_of_trim_history() {
        let assets = AssetStore::new();
        let mut direct = Project::empty(123.0);
        let t0 = direct.add_track("test", ColorRgb::new(198, 92, 232), 0.8, false);
        let c0 = direct.add_clip(t0, "test.wav", Tick::ZERO, Tick::from_beats(8.0));
        direct.apply(
            Command::TrimClipLeft {
                clip_id: c0,
                new_start: Tick::from_beats(0.5),
                anchor: None,
            },
            &assets,
        );

        let mut repeated = Project::empty(123.0);
        let t1 = repeated.add_track("test", ColorRgb::new(198, 92, 232), 0.8, false);
        let c1 = repeated.add_clip(t1, "test.wav", Tick::ZERO, Tick::from_beats(8.0));
        repeated.apply(
            Command::TrimClipLeft {
                clip_id: c1,
                new_start: Tick::from_beats(0.25),
                anchor: None,
            },
            &assets,
        );
        repeated.apply(
            Command::TrimClipLeft {
                clip_id: c1,
                new_start: Tick::from_beats(0.5),
                anchor: None,
            },
            &assets,
        );

        assert_eq!(direct.clip(c0).unwrap().source_offset_samples, 11_707);
        assert_eq!(
            direct.clip(c0).unwrap().source_offset_samples,
            repeated.clip(c1).unwrap().source_offset_samples
        );
    }

    #[test]
    fn trim_clip_left_on_short_clip_does_not_expand_leftward() {
        let mut p = Project::empty(120.0);
        let assets = AssetStore::new();
        let t0 = p.add_track("short", ColorRgb::new(100, 200, 100), 0.8, false);
        let c0 = p.add_clip(t0, "tick.wav", Tick::from_beats(2.0), Tick::from_beats(1.0));
        if let Some(clip) = p.clip_mut(c0) {
            clip.length = Tick(30);
            clip.source_offset_samples = 4_000;
        }
        let outcome = p.apply(
            Command::TrimClipLeft {
                clip_id: c0,
                new_start: Tick::from_beats(2.0) + Tick(10),
                anchor: None,
            },
            &assets,
        );
        assert_eq!(outcome, CommandOutcome::NoOp);
        assert_eq!(p.clip(c0).unwrap().start, Tick::from_beats(2.0));
        assert_eq!(p.clip(c0).unwrap().length, Tick(30));
    }

    #[test]
    fn resolve_overlaps_handles_all_four_cases_and_touching_boundaries() {
        let mut p = Project::empty(120.0);
        let assets = AssetStore::new();
        let t0 = p.add_track("Main", ColorRgb::new(200, 100, 100), 0.8, false);
        let t1 = p.add_track("Other", ColorRgb::new(100, 200, 100), 0.8, false);

        // Touching clips and clips on other tracks are never modified.
        let left_touch = p.add_clip(t0, "left", Tick::ZERO, Tick::from_beats(2.0));
        let winner = p.add_clip(t0, "win", Tick::from_beats(2.0), Tick::from_beats(2.0));
        let right_touch = p.add_clip(t0, "right", Tick::from_beats(4.0), Tick::from_beats(2.0));
        let other_track = p.add_clip(t1, "other", Tick::from_beats(2.0), Tick::from_beats(2.0));
        assert_eq!(
            p.apply(Command::ResolveClipOverlaps(winner), &assets),
            CommandOutcome::NoOp
        );
        assert_eq!(p.clip(left_touch).unwrap().length, Tick::from_beats(2.0));
        assert_eq!(p.clip(right_touch).unwrap().start, Tick::from_beats(4.0));
        assert_eq!(p.clip(other_track).unwrap().start, Tick::from_beats(2.0));

        // 1) Right-edge trim: winner [1, 3) cuts left_touch [0, 2) -> [0, 1).
        p.apply(
            Command::MoveClip {
                clip_id: winner,
                track_id: t0,
                start: Tick::from_beats(1.0),
            },
            &assets,
        );
        assert_eq!(
            p.apply(Command::ResolveClipOverlaps(winner), &assets),
            CommandOutcome::Applied
        );
        let lt = p.clip(left_touch).unwrap();
        assert_eq!(lt.start, Tick::ZERO);
        assert_eq!(lt.length, Tick::from_beats(1.0));
        assert_eq!(lt.source_offset_samples, 0);

        // 2) Left-edge trim: winner [3, 5) cuts right_touch [4, 6) -> [5, 6), offset +1 beat (24,000 smp at 120 BPM).
        p.apply(
            Command::MoveClip {
                clip_id: winner,
                track_id: t0,
                start: Tick::from_beats(3.0),
            },
            &assets,
        );
        assert_eq!(
            p.apply(Command::ResolveClipOverlaps(winner), &assets),
            CommandOutcome::Applied
        );
        let rt = p.clip(right_touch).unwrap();
        assert_eq!(rt.start, Tick::from_beats(5.0));
        assert_eq!(rt.length, Tick::from_beats(1.0));
        assert_eq!(rt.source_offset_samples, 24_000);

        // 3) Full cover: winner [5, 7) deletes right_touch [5, 6).
        p.apply(
            Command::MoveClip {
                clip_id: winner,
                track_id: t0,
                start: Tick::from_beats(5.0),
            },
            &assets,
        );
        assert_eq!(
            p.apply(Command::ResolveClipOverlaps(winner), &assets),
            CommandOutcome::Applied
        );
        assert!(p.clip(right_touch).is_none());

        // 4) Middle split: wide [8, 16) punched by winner [10, 12) -> [8, 10) + new [12, 16) with offset 4 beats (96,000 smp).
        let wide = p.add_clip(t0, "wide", Tick::from_beats(8.0), Tick::from_beats(8.0));
        p.apply(
            Command::MoveClip {
                clip_id: winner,
                track_id: t0,
                start: Tick::from_beats(10.0),
            },
            &assets,
        );
        assert_eq!(
            p.apply(Command::ResolveClipOverlaps(winner), &assets),
            CommandOutcome::Applied
        );

        let left_half = p.clip(wide).unwrap();
        assert_eq!(left_half.start, Tick::from_beats(8.0));
        assert_eq!(left_half.length, Tick::from_beats(2.0));
        assert_eq!(left_half.source_offset_samples, 0);

        let right_half = p
            .clips
            .iter()
            .find(|c| c.track_id == t0 && c.name == "wide" && c.id != wide)
            .expect("split right half created");
        assert_eq!(right_half.start, Tick::from_beats(12.0));
        assert_eq!(right_half.length, Tick::from_beats(4.0));
        assert_eq!(right_half.source_offset_samples, 96_000);
        // Other track clip remains untouched throughout.
        assert_eq!(p.clip(other_track).unwrap().length, Tick::from_beats(2.0));
    }

    #[test]
    fn resolve_overlaps_spans_multiple_clips_and_drops_sub_min_slivers() {
        let mut p = Project::empty(120.0);
        let assets = AssetStore::new();
        let t0 = p.add_track("Main", ColorRgb::new(200, 100, 100), 0.8, false);

        // Multi-clip punch: [0, 2), [2, 4), [4, 6) overlapped by winner [1, 5).
        let b1 = p.add_clip(t0, "b1", Tick::ZERO, Tick::from_beats(2.0));
        let b2 = p.add_clip(t0, "b2", Tick::from_beats(2.0), Tick::from_beats(2.0));
        let b3 = p.add_clip(t0, "b3", Tick::from_beats(4.0), Tick::from_beats(2.0));
        let win = p.add_clip(t0, "win", Tick::from_beats(1.0), Tick::from_beats(4.0));
        assert_eq!(
            p.apply(Command::ResolveClipOverlaps(win), &assets),
            CommandOutcome::Applied
        );

        assert_eq!(p.clip(b1).unwrap().start, Tick::ZERO);
        assert_eq!(p.clip(b1).unwrap().length, Tick::from_beats(1.0));
        assert!(p.clip(b2).is_none());
        let b3_after = p.clip(b3).unwrap();
        assert_eq!(b3_after.start, Tick::from_beats(5.0));
        assert_eq!(b3_after.length, Tick::from_beats(1.0));
        assert_eq!(b3_after.source_offset_samples, 24_000);

        // Sliver on left (< MIN_CLIP_LENGTH) is dropped while valid right half keeps original ClipId.
        let mut p2 = Project::empty(120.0);
        let t = p2.add_track("Sliver", ColorRgb::new(100, 100, 200), 0.8, false);
        let base = p2.add_clip(t, "base", Tick::ZERO, Tick::from_beats(4.0));
        let sliver_start = Tick(MIN_CLIP_LENGTH.0 - 1);
        let punch = p2.add_clip(t, "punch", sliver_start, Tick::from_beats(2.0) - sliver_start);
        assert_eq!(
            p2.apply(Command::ResolveClipOverlaps(punch), &assets),
            CommandOutcome::Applied
        );

        assert_eq!(p2.clips.len(), 2);
        let surviving = p2.clip(base).unwrap();
        assert_eq!(surviving.start, Tick::from_beats(2.0));
        assert_eq!(surviving.length, Tick::from_beats(2.0));
        assert_eq!(surviving.source_offset_samples, 48_000);
    }

    #[test]
    fn resolve_overlaps_respects_asset_rate_eof_and_add_audio_clip() {
        use std::sync::Arc;
        use crate::model::audio::AudioData;

        let mut p = Project::empty(123.0);
        let mut assets = AssetStore::new();
        let t0 = p.add_track("Stem", ColorRgb::new(80, 180, 240), 0.8, false);

        let asset_44k = assets.register(Arc::new(AudioData {
            sample_rate: 44_100,
            channels: vec![vec![0.0; 40_000]; 2],
            mono_mix: vec![0.0; 40_000],
        }));
        let asset_doomed = assets.register(Arc::new(AudioData {
            sample_rate: 48_000,
            channels: vec![vec![0.0; 4_800]; 2],
            mono_mix: vec![0.0; 4_800],
        }));

        // Add base 44.1 kHz clip [0, 4 beats) and doomed clip [6, 7 beats).
        let CommandOutcome::CreatedClip(base_id) = p.apply(
            Command::AddAudioClip {
                track_id: t0,
                name: "stem.wav".to_string(),
                asset_id: asset_44k,
                start: Tick::ZERO,
                length: Tick::from_beats(4.0),
            },
            &assets,
        ) else {
            panic!("expected CreatedClip");
        };
        let CommandOutcome::CreatedClip(doomed_id) = p.apply(
            Command::AddAudioClip {
                track_id: t0,
                name: "doomed.wav".to_string(),
                asset_id: asset_doomed,
                start: Tick::from_beats(6.0),
                length: Tick::from_beats(1.0),
            },
            &assets,
        ) else {
            panic!("expected CreatedClip");
        };

        // AddAudioClip at [0.5, 1.0) auto-splits base_id and computes 44.1 kHz offset at 123 BPM.
        let CommandOutcome::CreatedClip(_punch_id) = p.apply(
            Command::AddAudioClip {
                track_id: t0,
                name: "punch.wav".to_string(),
                asset_id: asset_44k,
                start: Tick::from_beats(0.5),
                length: Tick::from_beats(0.5),
            },
            &assets,
        ) else {
            panic!("expected CreatedClip");
        };
        let right_split = p
            .clips
            .iter()
            .find(|c| c.name == "stem.wav" && c.id != base_id)
            .expect("auto-split right half");
        let right_split_id = right_split.id;
        let expected_offset = p
            .tempo
            .samples_between_ticks(Tick::ZERO, Tick::from_beats(1.0), 44_100)
            as u64;
        assert!(expected_offset < 40_000);
        assert_eq!(right_split.start, Tick::from_beats(1.0));
        assert_eq!(right_split.source_offset_samples, expected_offset);
        assert_eq!(p.clip(base_id).unwrap().length, Tick::from_beats(0.5));

        // Covering doomed_id removes all references to asset_doomed while keeping asset_44k referenced.
        let cover_doomed = p.add_clip(t0, "cover_doomed", Tick::from_beats(5.5), Tick::from_beats(2.0));
        assert_eq!(
            p.apply(Command::ResolveClipOverlaps(cover_doomed), &assets),
            CommandOutcome::Applied
        );
        assert!(p.clip(doomed_id).is_none());
        assert!(!p.references_asset(asset_doomed));
        assert!(p.references_asset(asset_44k));

        // Cutting past EOF on the 44.1 kHz asset clamps cleanly to total frames (40,000).
        let short_cover = p.add_clip(t0, "cover", Tick::from_beats(1.0), Tick::from_beats(2.0));
        assert_eq!(
            p.apply(Command::ResolveClipOverlaps(short_cover), &assets),
            CommandOutcome::Applied
        );
        let right_after = p.clip(right_split_id).unwrap();
        assert_eq!(right_after.start, Tick::from_beats(3.0));
        assert_eq!(right_after.source_offset_samples, 40_000);
    }
}

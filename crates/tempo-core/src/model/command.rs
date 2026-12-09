//! Typed project mutation commands ([`Command`]) and [`Project::apply`] execution.

use std::ops::Range;

use crate::gain::Gain;

use super::project::{
    AssetStore, AudioAssetId, AudioClip, ClipId, DEFAULT_SAMPLE_RATE, MAX_START_TICK,
    MIN_CLIP_LENGTH, Project, TrackId,
};
use super::time::{AssetSample, TempoMap, Tick};

/// Immutable drag-origin anchor used by [`Command::TrimClipLeft`] so repeated drag frames never
/// accumulate rounding drift.
#[derive(Clone, Copy, Debug)]
pub struct TrimAnchor {
    /// Clip start [`Tick`] when the drag began.
    pub start: Tick,
    /// Clip [`AudioClip::source_offset`] in asset native frames when the drag began.
    pub source_offset: AssetSample,
}

/// Typed project mutations forming the control-plane boundary for UI edits, undo/redo, and audio sync.
#[derive(Clone, Debug)]
pub enum Command {
    ToggleTrackMute(TrackId),
    ToggleTrackSolo(TrackId),
    /// Set a track's linear amplitude [`Gain`] (clamped to `0.0..=1.0`).
    SetTrackGain {
        track_id: TrackId,
        gain: Gain,
    },
    /// Set project tempo in BPM (clamped to `20.0..=400.0`; non-finite values are a no-op).
    SetTempo(f64),
    ToggleLoop,
    /// Set the half-open `span` (`start >= Tick::ZERO`, `end >= start + MIN_CLIP_LENGTH`);
    /// `enabled: None` preserves the current toggle state.
    SetLoopRegion {
        span: Range<Tick>,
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
    /// Move a clip's left edge to `new_start`, advancing [`AudioClip::source_offset`] in asset
    /// native frames while clamping to sample `0`, asset EOF, and minimum clip length.
    TrimClipLeft {
        clip_id: ClipId,
        new_start: Tick,
        anchor: Option<TrimAnchor>,
    },
    /// Resize a clip's right edge to `new_length`, clamping to [`MIN_CLIP_LENGTH`] (or asset
    /// length when shorter) and remaining asset frames when asset-backed.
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

fn asset_info(assets: &AssetStore, asset_id: Option<AudioAssetId>) -> Option<(u32, AssetSample)> {
    assets
        .get(asset_id?)
        .map(|a| (a.sample_rate(), a.total_samples()))
}

/// Advance a clip's [`AudioClip::source_offset`] across `[from, to]` in its asset's native sample
/// rate (falling back to [`DEFAULT_SAMPLE_RATE`]), clamping only at `0` (preserving logical offsets
/// past asset EOF so silent tails align accurately on subsequent left trims).
///
/// Uses [`TempoMap::samples_between_ticks`] so repeated splits and trims telescope without
/// cumulative rounding drift.
fn shifted_source_offset(
    tempo: &TempoMap,
    assets: &AssetStore,
    asset_id: Option<AudioAssetId>,
    base_offset: AssetSample,
    from: Tick,
    to: Tick,
) -> AssetSample {
    let sample_rate = asset_info(assets, asset_id)
        .map(|(sr, _)| sr)
        .unwrap_or(DEFAULT_SAMPLE_RATE);
    let delta = tempo.samples_between_ticks(from, to, sample_rate);
    base_offset.shifted_clamped(delta, AssetSample(u64::MAX))
}

impl Project {
    fn clip_asset_info(&self, assets: &AssetStore, clip_id: ClipId) -> Option<(u32, AssetSample)> {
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
                let Some(clamped) = Gain::try_clamped(gain.as_f32(), 1.0) else {
                    return CommandOutcome::NoOp;
                };
                if let Some(track) = self.track_mut(track_id) {
                    // Always honor an explicit transition to exact silence even from tiny sub-1e-6 gains.
                    let unchanged = if clamped == Gain::SILENCE {
                        track.gain == Gain::SILENCE
                    } else {
                        (track.gain.as_f32() - clamped.as_f32()).abs() < 1e-6
                    };
                    if unchanged {
                        return CommandOutcome::NoOp;
                    }
                    track.gain = clamped;
                    CommandOutcome::Applied
                } else {
                    CommandOutcome::NoOp
                }
            }
            Command::SetTempo(bpm) => {
                if self.tempo.set_bpm(bpm) {
                    CommandOutcome::Applied
                } else {
                    CommandOutcome::NoOp
                }
            }
            Command::ToggleLoop => {
                self.loop_region.enabled = !self.loop_region.enabled;
                CommandOutcome::Applied
            }
            Command::SetLoopRegion { span, enabled } => {
                let start = span.start.clamp(Tick::ZERO, MAX_START_TICK);
                let end = span.end.max(start + MIN_CLIP_LENGTH);
                let next_span = start..end;
                let next_enabled = enabled.unwrap_or(self.loop_region.enabled);
                if self.loop_region.span == next_span && self.loop_region.enabled == next_enabled {
                    return CommandOutcome::NoOp;
                }
                self.loop_region.span = next_span;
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
                let Some(asset) = assets.get(asset_id) else {
                    return CommandOutcome::NoOp;
                };
                if self.track(track_id).is_none() {
                    return CommandOutcome::NoOp;
                }
                let asset_len = self
                    .tempo
                    .asset_samples_to_tick(asset.total_samples(), asset.sample_rate())
                    .max(Tick(1));
                let min_len = MIN_CLIP_LENGTH.min(asset_len);
                let clamped_len = length.max(min_len);
                let id = self.add_audio_clip(track_id, name, asset_id, start, clamped_len);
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
                if let Some(clip) = self.clip_mut(clip_id) {
                    let max_start = (Tick(i64::MAX) - clip.length).max(Tick::ZERO);
                    let clamped = start.clamp(Tick::ZERO, max_start);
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
            } => self.trim_clip_left(clip_id, new_start, anchor, assets),
            Command::TrimClipRight {
                clip_id,
                new_length,
            } => self.trim_clip_right(clip_id, new_length, assets),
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
            Command::SplitClip { clip_id, split_at } => self.split_clip(clip_id, split_at, assets),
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

    fn trim_clip_left(
        &mut self,
        clip_id: ClipId,
        new_start: Tick,
        anchor: Option<TrimAnchor>,
        assets: &AssetStore,
    ) -> CommandOutcome {
        let tempo = self.tempo.clone();
        let asset_info = self.clip_asset_info(assets, clip_id);
        let Some(clip) = self.clip_mut(clip_id) else {
            return CommandOutcome::NoOp;
        };

        let end = clip.end();
        let base_start = anchor.map_or(clip.start, |a| a.start);
        let base_offset = anchor.map_or(clip.source_offset, |a| a.source_offset);
        let min_len = MIN_CLIP_LENGTH.min(clip.length);

        let (earliest, latest) = match asset_info {
            Some((sr, total_frames)) => {
                let available_left = tempo.asset_samples_to_tick(base_offset, sr);
                let earliest = (base_start - available_left).max(Tick::ZERO);
                let remaining_from_anchor = total_frames.saturating_sub(base_offset);
                let max_right = base_start + tempo.asset_samples_to_tick(remaining_from_anchor, sr);
                let latest = (end - min_len).min(max_right);
                (earliest, latest)
            }
            None => (Tick::ZERO, end - min_len),
        };

        // Reject stale anchors whose valid start range no longer intersects the clip.
        if earliest > latest {
            return CommandOutcome::NoOp;
        }

        let clamped_start = new_start.clamp(earliest, latest);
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
            && next_offset == clip.source_offset
        {
            return CommandOutcome::NoOp;
        }

        clip.start = clamped_start;
        clip.length = next_length;
        clip.source_offset = next_offset;
        CommandOutcome::Applied
    }

    fn trim_clip_right(
        &mut self,
        clip_id: ClipId,
        new_length: Tick,
        assets: &AssetStore,
    ) -> CommandOutcome {
        let tempo = self.tempo.clone();
        let max_length =
            self.clip_asset_info(assets, clip_id)
                .and_then(|(sr, total_frames)| {
                    let clip = self.clip(clip_id)?;
                    let remaining = total_frames.saturating_sub(clip.source_offset).as_u64();
                    // Compute the maximum end against the same absolute endpoint conversion used
                    // by `samples_between_ticks` so trimming right never overshoots EOF by 1 frame.
                    let start_frame = tempo.tick_to_asset_samples(clip.start, sr).as_u64();
                    let target_end = AssetSample(start_frame.saturating_add(remaining));
                    let mut max_end = tempo.asset_samples_to_tick(target_end, sr);
                    while max_end > clip.start
                        && tempo.samples_between_ticks(clip.start, max_end, sr)
                            > i128::from(remaining)
                    {
                        max_end = max_end - Tick(1);
                    }
                    Some((max_end - clip.start).max(Tick(1)))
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

    fn split_clip(
        &mut self,
        clip_id: ClipId,
        split_at: Tick,
        assets: &AssetStore,
    ) -> CommandOutcome {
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
            src.source_offset,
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
            source_offset: right_offset,
            ..src
        });
        CommandOutcome::CreatedClip(right_id)
    }

    /// Trim, split, or remove any other clips on the same track overlapping `winner_id`'s
    /// half-open `[start, end)` span.
    ///
    /// Touching boundaries (`end == start`) are preserved; remainders shorter than
    /// [`MIN_CLIP_LENGTH`] are dropped.
    fn resolve_clip_overlaps(&mut self, winner_id: ClipId, assets: &AssetStore) -> bool {
        let Some(winner) = self.clip(winner_id) else {
            return false;
        };
        let track_id = winner.track_id;
        let w_span = winner.span();
        if w_span.end <= w_span.start {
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
            let c_span = clip.span();
            if c_span.end <= w_span.start || c_span.start >= w_span.end {
                next_clips.push(clip);
                continue;
            }

            changed = true;
            let left_len = w_span.start - c_span.start;
            let right_len = c_span.end - w_span.end;
            let keep_left = left_len >= MIN_CLIP_LENGTH;
            let keep_right = right_len >= MIN_CLIP_LENGTH;

            let right_offset = if keep_right {
                shifted_source_offset(
                    &tempo,
                    assets,
                    clip.asset_id,
                    clip.source_offset,
                    c_span.start,
                    w_span.end,
                )
            } else {
                AssetSample::ZERO
            };

            match (keep_left, keep_right) {
                (false, false) => {}
                (true, false) => {
                    clip.length = left_len;
                    next_clips.push(clip);
                }
                (false, true) => {
                    clip.start = w_span.end;
                    clip.length = right_len;
                    clip.source_offset = right_offset;
                    next_clips.push(clip);
                }
                (true, true) => {
                    let right_id = ClipId(self.alloc_id());
                    let right = AudioClip {
                        id: right_id,
                        start: w_span.end,
                        length: right_len,
                        source_offset: right_offset,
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
    use std::sync::Arc;

    use super::*;
    use crate::model::audio::AudioData;
    use crate::model::project::ColorRgb;

    #[test]
    fn move_trim_duplicate_and_delete_clip() {
        let mut p = Project::empty(120.0);
        let assets = AssetStore::new();
        let t0 = p.add_track("Kick", ColorRgb::new(255, 0, 0), Gain::clamped(0.8, 1.0), false);
        let t1 = p.add_track("808", ColorRgb::new(128, 0, 255), Gain::clamped(0.8, 1.0), false);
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

        // Trim left edge right by 2 beats (1.0s at 120 BPM = 48,000 asset samples).
        p.apply(
            Command::TrimClipLeft {
                clip_id: c0,
                new_start: Tick::from_beats(2.0),
                anchor: None,
            },
            &assets,
        );
        let c = p.clip(c0).unwrap();
        assert_eq!(c.span(), Tick::from_beats(2.0)..Tick::from_beats(8.0));
        assert_eq!(c.source_offset, AssetSample(48_000));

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

        // Non-finite tempo is rejected cleanly.
        assert_eq!(
            p.apply(Command::SetTempo(f64::NAN), &assets),
            CommandOutcome::NoOp
        );

        // Trim right edge clamps to MIN_CLIP_LENGTH.
        p.apply(
            Command::TrimClipRight {
                clip_id: c0,
                new_length: Tick::ZERO,
            },
            &assets,
        );
        assert_eq!(p.clip(c0).unwrap().length, MIN_CLIP_LENGTH);

        // Duplicate preserves source_offset and assigns a fresh ClipId.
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
        assert_eq!(p.clip(c1).unwrap().source_offset, AssetSample(48_000));

        // Delete removes only the target clip.
        p.apply(Command::DeleteClip(c0), &assets);
        assert!(p.clip(c0).is_none());
        assert!(p.clip(c1).is_some());
    }

    #[test]
    fn split_clip_preserves_continuity_and_rejects_short_halves() {
        let mut p = Project::empty(120.0);
        let assets = AssetStore::new();
        let t0 = p.add_track("808", ColorRgb::new(198, 92, 232), Gain::clamped(0.8, 1.0), false);
        let c0 = p.add_clip(t0, "808.wav", Tick::ZERO, Tick::from_beats(8.0));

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
        assert_eq!(left.span(), Tick::ZERO..Tick::from_beats(3.0));
        assert_eq!(left.source_offset, AssetSample::ZERO);
        assert_eq!(right.span(), Tick::from_beats(3.0)..Tick::from_beats(8.0));
        assert_eq!(right.source_offset, AssetSample(72_000));
    }

    #[test]
    fn split_clip_is_independent_of_split_history() {
        let assets = AssetStore::new();
        fn setup() -> (Project, ClipId) {
            let mut p = Project::empty(123.0);
            let t = p.add_track("test", ColorRgb::new(198, 92, 232), Gain::clamped(0.8, 1.0), false);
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

        let (mut direct, a) = setup();
        let a = split(&mut direct, &assets, a, 0.5);

        let (mut repeated, mut b) = setup();
        b = split(&mut repeated, &assets, b, 0.25);
        b = split(&mut repeated, &assets, b, 0.5);

        assert_eq!(direct.clip(a).unwrap().source_offset, AssetSample(11_707));
        assert_eq!(
            direct.clip(a).unwrap().source_offset,
            repeated.clip(b).unwrap().source_offset
        );

        let (mut direct_8, d8) = setup();
        let d8 = split(&mut direct_8, &assets, d8, 8.0);
        let (mut sliced_32, mut cur) = setup();
        for step in 1..=32 {
            cur = split(&mut sliced_32, &assets, cur, step as f64 * 0.25);
        }
        assert_eq!(
            direct_8.clip(d8).unwrap().source_offset,
            sliced_32.clip(cur).unwrap().source_offset
        );
    }

    #[test]
    fn split_clip_asset_backed_uses_asset_rate_and_clamps_eof() {
        fn setup_44k(frames: usize) -> (Project, AssetStore, ClipId) {
            let mut p = Project::empty(123.0);
            let mut assets = AssetStore::new();
            let t = p.add_track("stem", ColorRgb::new(74, 178, 238), Gain::clamped(0.8, 1.0), false);
            let asset = assets.register(Arc::new(
                AudioData::from_planar(44_100, vec![vec![0.0; frames]; 2]).unwrap(),
            ));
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
            direct.clip(a).unwrap().source_offset,
            repeated.clip(b).unwrap().source_offset
        );

        // Short asset (8,000 frames): forward splits past EOF preserve the exact logical offset so
        // untrimming left later aligns accurately with the silent tail instead of pulling audio early.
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
        let expected_half_beat = short_direct
            .tempo
            .tick_to_asset_samples(Tick::from_beats(0.5), 44_100);
        assert!(expected_half_beat > AssetSample(8_000));
        assert_eq!(short_direct.clip(sa).unwrap().source_offset, expected_half_beat);
        assert_eq!(short_rep.clip(sb).unwrap().source_offset, expected_half_beat);

        // Untrimming left after splitting past EOF preserves silent-tail alignment.
        assert_eq!(
            short_direct.apply(
                Command::TrimClipLeft {
                    clip_id: sa,
                    new_start: Tick::from_beats(0.25),
                    anchor: None,
                },
                &sa_assets,
            ),
            CommandOutcome::Applied
        );
        let expected_quarter_beat = short_direct
            .tempo
            .tick_to_asset_samples(Tick::from_beats(0.25), 44_100);
        assert_eq!(
            short_direct.clip(sa).unwrap().source_offset,
            expected_quarter_beat
        );
    }

    #[test]
    fn trim_clip_left_rejects_stale_anchor_and_trim_right_never_overshoots_eof() {
        let mut p = Project::empty(123.0);
        let mut assets = AssetStore::new();
        let t0 = p.add_track("stem", ColorRgb::new(80, 180, 240), Gain::clamped(0.8, 1.0), false);
        let asset = assets.register(Arc::new(
            AudioData::from_planar(44_100, vec![vec![0.0; 8_000]; 2]).unwrap(),
        ));

        // Stale anchor after moving clip from [4, 5) to [0, 1) must NoOp rather than produce negative length.
        let CommandOutcome::CreatedClip(cid) = p.apply(
            Command::AddAudioClip {
                track_id: t0,
                name: "stem.wav".to_string(),
                asset_id: asset,
                start: Tick::from_beats(4.0),
                length: Tick::from_beats(1.0),
            },
            &assets,
        ) else {
            panic!("expected CreatedClip");
        };
        let stale_anchor = TrimAnchor {
            start: Tick::from_beats(4.0),
            source_offset: AssetSample::ZERO,
        };
        p.apply(
            Command::MoveClip {
                clip_id: cid,
                track_id: t0,
                start: Tick::ZERO,
            },
            &assets,
        );
        assert_eq!(
            p.apply(
                Command::TrimClipLeft {
                    clip_id: cid,
                    new_start: Tick::from_beats(0.5),
                    anchor: Some(stale_anchor),
                },
                &assets,
            ),
            CommandOutcome::NoOp
        );
        assert_eq!(p.clip(cid).unwrap().length, Tick::from_beats(1.0));

        // TrimClipRight on an 8,000-frame asset at 123 BPM / 44.1 kHz starting at Tick(156) must
        // never exceed 8,000 frames under `samples_between_ticks`.
        p.apply(
            Command::MoveClip {
                clip_id: cid,
                track_id: t0,
                start: Tick(156),
            },
            &assets,
        );
        p.apply(
            Command::TrimClipRight {
                clip_id: cid,
                new_length: Tick::from_beats(10.0),
            },
            &assets,
        );
        let c = p.clip(cid).unwrap();
        let span_frames = p.tempo.samples_between_ticks(c.start, c.end(), 44_100);
        assert!(span_frames <= 8_000, "trim right overshot EOF: {span_frames} > 8000");
        assert!(span_frames >= 7_999);
    }

    #[test]
    fn trim_clip_left_is_independent_of_trim_history_and_guards_short_clips() {
        let assets = AssetStore::new();
        let mut direct = Project::empty(123.0);
        let t0 = direct.add_track("test", ColorRgb::new(198, 92, 232), Gain::clamped(0.8, 1.0), false);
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
        let t1 = repeated.add_track("test", ColorRgb::new(198, 92, 232), Gain::clamped(0.8, 1.0), false);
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
        assert_eq!(direct.clip(c0).unwrap().source_offset, AssetSample(11_707));
        assert_eq!(
            direct.clip(c0).unwrap().source_offset,
            repeated.clip(c1).unwrap().source_offset
        );

        // Short clip (< MIN_CLIP_LENGTH) must not expand leftward on a rightward trim attempt.
        let mut short = Project::empty(120.0);
        let ts = short.add_track("short", ColorRgb::new(100, 200, 100), Gain::clamped(0.8, 1.0), false);
        let cs = short.add_clip(ts, "tick.wav", Tick::from_beats(2.0), Tick::from_beats(1.0));
        if let Some(clip) = short.clip_mut(cs) {
            clip.length = Tick(30);
            clip.source_offset = AssetSample(4_000);
        }
        assert_eq!(
            short.apply(
                Command::TrimClipLeft {
                    clip_id: cs,
                    new_start: Tick::from_beats(2.0) + Tick(10),
                    anchor: None,
                },
                &assets,
            ),
            CommandOutcome::NoOp
        );
        assert_eq!(short.clip(cs).unwrap().start, Tick::from_beats(2.0));
        assert_eq!(short.clip(cs).unwrap().length, Tick(30));
    }

    #[test]
    fn resolve_overlaps_handles_all_four_cases_slivers_and_asset_eof() {
        let mut p = Project::empty(120.0);
        let mut assets = AssetStore::new();
        let t0 = p.add_track("Main", ColorRgb::new(200, 100, 100), Gain::clamped(0.8, 1.0), false);
        let t1 = p.add_track("Other", ColorRgb::new(100, 200, 100), Gain::clamped(0.8, 1.0), false);

        // Touching clips and other tracks are preserved.
        let left_touch = p.add_clip(t0, "left", Tick::ZERO, Tick::from_beats(2.0));
        let winner = p.add_clip(t0, "win", Tick::from_beats(2.0), Tick::from_beats(2.0));
        let right_touch = p.add_clip(t0, "right", Tick::from_beats(4.0), Tick::from_beats(2.0));
        let other_track = p.add_clip(t1, "other", Tick::from_beats(2.0), Tick::from_beats(2.0));
        assert_eq!(
            p.apply(Command::ResolveClipOverlaps(winner), &assets),
            CommandOutcome::NoOp
        );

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
        assert_eq!(p.clip(left_touch).unwrap().span(), Tick::ZERO..Tick::from_beats(1.0));

        // 2) Left-edge trim: winner [3, 5) cuts right_touch [4, 6) -> [5, 6), offset +24,000.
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
        assert_eq!(rt.span(), Tick::from_beats(5.0)..Tick::from_beats(6.0));
        assert_eq!(rt.source_offset, AssetSample(24_000));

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

        // 4) Middle split: wide [8, 16) punched by winner [10, 12) -> [8, 10) + [12, 16) offset 96,000.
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
        assert_eq!(p.clip(wide).unwrap().span(), Tick::from_beats(8.0)..Tick::from_beats(10.0));
        let right_half = p
            .clips
            .iter()
            .find(|c| c.track_id == t0 && c.name == "wide" && c.id != wide)
            .expect("split right half created");
        assert_eq!(right_half.span(), Tick::from_beats(12.0)..Tick::from_beats(16.0));
        assert_eq!(right_half.source_offset, AssetSample(96_000));
        assert_eq!(p.clip(other_track).unwrap().length, Tick::from_beats(2.0));

        // Sliver (< MIN_CLIP_LENGTH) on left is dropped while valid right half survives.
        let mut p2 = Project::empty(120.0);
        let ts = p2.add_track("Sliver", ColorRgb::new(100, 100, 200), Gain::clamped(0.8, 1.0), false);
        let base = p2.add_clip(ts, "base", Tick::ZERO, Tick::from_beats(4.0));
        let sliver_start = Tick(MIN_CLIP_LENGTH.0 - 1);
        let punch = p2.add_clip(ts, "punch", sliver_start, Tick::from_beats(2.0) - sliver_start);
        assert_eq!(
            p2.apply(Command::ResolveClipOverlaps(punch), &assets),
            CommandOutcome::Applied
        );
        assert_eq!(p2.clips.len(), 2);
        let surviving = p2.clip(base).unwrap();
        assert_eq!(surviving.span(), Tick::from_beats(2.0)..Tick::from_beats(4.0));
        assert_eq!(surviving.source_offset, AssetSample(48_000));

        // Importing a short 10 ms click touching a neighbor keeps its actual asset span without
        // bloating to MIN_CLIP_LENGTH and erasing frames from the neighbor.
        let mut p_short = Project::empty(120.0);
        let t_click = p_short.add_track(
            "Clicks",
            ColorRgb::new(100, 100, 200),
            Gain::clamped(0.8, 1.0),
            false,
        );
        let click_asset = assets.register(Arc::new(
            AudioData::from_planar(48_000, vec![vec![0.5; 480]]).unwrap(),
        ));
        let click_len = p_short.tempo.asset_samples_to_tick(AssetSample(480), 48_000);
        assert!(click_len < MIN_CLIP_LENGTH);
        let neighbor = p_short.add_clip(t_click, "kick", click_len, Tick::from_beats(2.0));
        let CommandOutcome::CreatedClip(click_id) = p_short.apply(
            Command::AddAudioClip {
                track_id: t_click,
                name: "click.wav".to_string(),
                asset_id: click_asset,
                start: Tick::ZERO,
                length: click_len,
            },
            &assets,
        ) else {
            panic!("expected CreatedClip");
        };
        assert_eq!(p_short.clip(click_id).unwrap().span(), Tick::ZERO..click_len);
        assert_eq!(p_short.clip(neighbor).unwrap().start, click_len);
        assert_eq!(p_short.clip(neighbor).unwrap().source_offset, AssetSample::ZERO);

        // Asset-backed overlap respects native sample rate and clamps past EOF.
        let mut p3 = Project::empty(123.0);
        let t3 = p3.add_track("Stem", ColorRgb::new(80, 180, 240), Gain::clamped(0.8, 1.0), false);
        let asset_44k = assets.register(Arc::new(
            AudioData::from_planar(44_100, vec![vec![0.0; 40_000]; 2]).unwrap(),
        ));
        let CommandOutcome::CreatedClip(base_id) = p3.apply(
            Command::AddAudioClip {
                track_id: t3,
                name: "stem.wav".to_string(),
                asset_id: asset_44k,
                start: Tick::ZERO,
                length: Tick::from_beats(4.0),
            },
            &assets,
        ) else {
            panic!("expected CreatedClip");
        };
        let cover = p3.add_clip(t3, "cover", Tick::ZERO, Tick::from_beats(2.5));
        assert_eq!(
            p3.apply(Command::ResolveClipOverlaps(cover), &assets),
            CommandOutcome::Applied
        );
        let expected_offset = p3.tempo.tick_to_asset_samples(Tick::from_beats(2.5), 44_100);
        assert!(expected_offset > AssetSample(40_000));
        assert_eq!(p3.clip(base_id).unwrap().source_offset, expected_offset);
    }

    #[test]
    fn set_loop_region_caps_start_and_set_track_gain_honors_explicit_silence() {
        let mut p = Project::empty(120.0);
        let assets = AssetStore::new();
        let t0 = p.add_track(
            "Quiet",
            ColorRgb::new(100, 100, 100),
            Gain::from_linear(5e-7),
            false,
        );

        // Explicit silence from 5e-7 must apply instead of being swallowed by epsilon tolerance.
        assert_eq!(
            p.apply(
                Command::SetTrackGain {
                    track_id: t0,
                    gain: Gain::SILENCE,
                },
                &assets,
            ),
            CommandOutcome::Applied
        );
        assert_eq!(p.track(t0).unwrap().gain, Gain::SILENCE);
        assert_eq!(
            p.apply(
                Command::SetTrackGain {
                    track_id: t0,
                    gain: Gain::SILENCE,
                },
                &assets,
            ),
            CommandOutcome::NoOp
        );

        // Saturating start near i64::MAX must never create an empty enabled loop.
        assert_eq!(
            p.apply(
                Command::SetLoopRegion {
                    span: Tick(i64::MAX)..Tick(i64::MAX),
                    enabled: Some(true),
                },
                &assets,
            ),
            CommandOutcome::Applied
        );
        assert!(p.loop_region.enabled);
        assert!(p.loop_region.len() >= MIN_CLIP_LENGTH);
        assert!(p.loop_region.end() > p.loop_region.start());
    }
}

//! Core arrangement document types ([`Project`], [`Track`], [`AudioClip`], [`LoopRegion`]) and
//! the separate [`AssetStore`] media pool.

use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use crate::gain::Gain;

use super::audio::AudioData;
use super::time::{AssetSample, PPQN, TempoMap, Tick};

/// Minimum editing length for clips, overlap remainders, and loop regions (1/32nd note, `PPQN / 8` ticks).
///
/// Naturally shorter asset-backed clips may keep their own asset duration down to `Tick(1)`.
pub const MIN_CLIP_LENGTH: Tick = Tick(PPQN / 8);

/// Largest valid start tick leaving room for at least [`MIN_CLIP_LENGTH`] without saturating `i64`.
pub const MAX_START_TICK: Tick = Tick(i64::MAX - MIN_CLIP_LENGTH.0);

/// Fallback sample rate (`48_000` Hz) used when converting tick deltas into
/// [`AudioClip::source_offset`] for clips without an attached [`AudioData`] asset.
pub const DEFAULT_SAMPLE_RATE: u32 = 48_000;

/// Opaque monotonic identifier for a [`Track`] within a [`Project`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TrackId(pub(crate) u64);

impl TrackId {
    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// Opaque monotonic identifier for an [`AudioClip`] within a [`Project`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ClipId(pub(crate) u64);

impl ClipId {
    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// Opaque monotonic identifier for a decoded [`AudioData`] entry in [`AssetStore`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AudioAssetId(u64);

impl AudioAssetId {
    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// Non-undoable media pool mapping monotonic [`AudioAssetId`]s to decoded [`AudioData`].
///
/// Kept separate from [`Project`] so undo/redo snapshots stay pure document state and asset IDs
/// never rewind or collide across history operations.
#[derive(Debug)]
pub struct AssetStore {
    entries: HashMap<AudioAssetId, Arc<AudioData>>,
    next_id: u64,
}

impl Default for AssetStore {
    fn default() -> Self {
        Self::new()
    }
}

impl AssetStore {
    pub fn new() -> Self {
        Self {
            entries: HashMap::new(),
            next_id: 1,
        }
    }

    pub fn register(&mut self, data: Arc<AudioData>) -> AudioAssetId {
        let id = AudioAssetId(self.next_id);
        self.next_id += 1;
        self.entries.insert(id, data);
        id
    }

    pub fn get(&self, id: AudioAssetId) -> Option<&Arc<AudioData>> {
        self.entries.get(&id)
    }

    /// Drop any assets not satisfying `keep` (e.g. unreferenced by both the live [`Project`] and
    /// undo history).
    pub fn retain(&mut self, keep: impl Fn(AudioAssetId) -> bool) {
        self.entries.retain(|&id, _| keep(id));
    }
}

/// 8-bit sRGB color stored in project data, independent of any GPU color type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColorRgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl ColorRgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Convert an OKLCH color (`l` in `0.0..=1.0`, `c >= 0.0`, `h_deg` in degrees) to clamped 8-bit sRGB.
    pub fn from_oklch(l: f32, c: f32, h_deg: f32) -> Self {
        let h = h_deg.to_radians();
        let a = c * h.cos();
        let b = c * h.sin();
        let l_ = l + 0.396_337_78 * a + 0.215_803_76 * b;
        let m_ = l - 0.105_561_346 * a - 0.063_854_17 * b;
        let s_ = l - 0.089_484_18 * a - 1.291_485_5 * b;
        let lv = l_ * l_ * l_;
        let mv = m_ * m_ * m_;
        let sv = s_ * s_ * s_;
        let r = 4.076_741_7 * lv - 3.307_711_6 * mv + 0.230_969_94 * sv;
        let g = -1.268_438 * lv + 2.609_757_4 * mv - 0.341_319_38 * sv;
        let b_rgb = -0.004_196_086_3 * lv - 0.703_418_6 * mv + 1.707_614_7 * sv;
        Self {
            r: linear_to_srgb_u8(r),
            g: linear_to_srgb_u8(g),
            b: linear_to_srgb_u8(b_rgb),
        }
    }

    /// Uniform-lightness track hue from the 12-step OKLCH palette (`L = 0.75`, `C = 0.13`).
    pub fn track_hue(h_deg: f32) -> Self {
        Self::from_oklch(0.75, 0.13, h_deg)
    }
}

fn linear_to_srgb_u8(v: f32) -> u8 {
    let v = v.clamp(0.0, 1.0);
    let s = if v <= 0.003_130_8 {
        12.92 * v
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round() as u8
}

/// Single mixer lane owning [`AudioClip`]s on the arrangement timeline.
#[derive(Clone, Debug)]
pub struct Track {
    pub id: TrackId,
    pub name: String,
    pub color: ColorRgb,
    /// Linear amplitude multiplier in `0.0..=1.0`.
    pub gain: Gain,
    /// Stereo pan position in `-1.0..=1.0` (`-1.0` hard left, `0.0` center, `1.0` hard right).
    pub pan: f32,
    pub muted: bool,
    pub soloed: bool,
}

impl Track {
    /// Return whether this track is audible given the project-wide `any_solo` flag.
    ///
    /// When any track in the project is soloed, solo takes precedence over `muted`.
    #[inline]
    pub fn is_audible(&self, any_solo: bool) -> bool {
        if any_solo {
            self.soloed
        } else {
            !self.muted
        }
    }
}

/// Arrangement timeline region referencing an optional [`AudioAssetId`] on a [`Track`].
#[derive(Clone, Debug)]
pub struct AudioClip {
    pub id: ClipId,
    pub track_id: TrackId,
    /// Backing decoded audio in [`AssetStore`], or `None` for unbacked placeholder clips.
    pub asset_id: Option<AudioAssetId>,
    pub name: String,
    /// Inclusive timeline start of this clip's half-open `[start, end)` span.
    pub start: Tick,
    /// Duration of this clip in [`Tick`]s (at least [`MIN_CLIP_LENGTH`] for unbacked clips, or
    /// the asset's own duration down to `Tick(1)` for naturally shorter assets).
    pub length: Tick,
    /// Playback start offset into the referenced [`AudioData`] in frames at the **asset's native
    /// sample rate** (falling back to [`DEFAULT_SAMPLE_RATE`] for unbacked clips).
    pub source_offset: AssetSample,
    /// Per-clip linear amplitude multiplier ([`Gain::UNITY`] = `0 dB`).
    pub gain: Gain,
}

impl AudioClip {
    /// Exclusive end position (`start + length`) of this clip's half-open `[start, end)` span.
    pub fn end(&self) -> Tick {
        self.start + self.length
    }

    /// Half-open `[start, end)` timeline interval in [`Tick`]s.
    pub fn span(&self) -> Range<Tick> {
        self.start..self.end()
    }
}

/// Half-open `[start, end)` musical loop cycle in [`Tick`]s.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoopRegion {
    pub span: Range<Tick>,
    pub enabled: bool,
}

impl LoopRegion {
    pub fn start(&self) -> Tick {
        self.span.start
    }

    pub fn end(&self) -> Tick {
        self.span.end
    }

    pub fn len(&self) -> Tick {
        self.span.end - self.span.start
    }
}

/// Pure, cloneable arrangement document state suitable for snapshot-based undo/redo.
///
/// Mutate via [`Project::apply`] for command-level invariants and overlap resolution; decoded PCM
/// buffers live outside `Project` in [`AssetStore`].
#[derive(Clone, Debug)]
pub struct Project {
    pub tempo: TempoMap,
    pub loop_region: LoopRegion,
    pub tracks: Vec<Track>,
    pub clips: Vec<AudioClip>,
    next_id: u64,
}

impl Project {
    /// Create an empty project at `bpm` (clamped via [`TempoMap::constant`]) with a disabled
    /// 4-bar (`[0, 16)` beats) default [`LoopRegion`].
    pub fn empty(bpm: f64) -> Self {
        Self {
            tempo: TempoMap::constant(bpm),
            loop_region: LoopRegion {
                span: Tick::ZERO..Tick::from_beats(16.0),
                enabled: false,
            },
            tracks: Vec::new(),
            clips: Vec::new(),
            next_id: 1,
        }
    }

    /// Build a populated 10-track demo arrangement, loading workspace `808.wav` if present on disk.
    pub fn demo() -> (Self, AssetStore) {
        let mut p = Self::empty(120.0);
        let mut assets = AssetStore::new();

        let track_defs = [
            ("Kick", ColorRgb::track_hue(25.0), false, 0.78),
            ("Snare", ColorRgb::track_hue(55.0), false, 0.70),
            ("Hi-Hats", ColorRgb::track_hue(85.0), false, 0.56),
            ("808 Bass", ColorRgb::track_hue(305.0), false, 0.84),
            ("Rhodes", ColorRgb::track_hue(245.0), false, 0.64),
            ("Lead", ColorRgb::track_hue(155.0), false, 0.62),
            ("Vocal Chop", ColorRgb::track_hue(335.0), false, 0.58),
            ("Texture", ColorRgb::track_hue(185.0), true, 0.45),
            ("Pad", ColorRgb::track_hue(275.0), false, 0.60),
            ("Perc", ColorRgb::track_hue(120.0), false, 0.66),
        ];

        let mut track_ids = Vec::with_capacity(track_defs.len());
        for (name, color, muted, gain) in track_defs {
            let id = p.add_track(name, color, Gain::clamped(gain, 1.0), muted);
            track_ids.push(id);
        }

        // Load workspace `808.wav` if present so the 808 track displays real waveforms immediately.
        let asset_808 = [Path::new("808.wav"), Path::new("../../808.wav")]
            .into_iter()
            .find_map(|path| AudioData::decode_file(path).ok())
            .map(|data| {
                let dur_ticks = p.tempo.seconds_to_tick(data.duration_seconds());
                let id = assets.register(Arc::new(data));
                (id, dur_ticks)
            });

        let clip_defs = [
            ("kick_a.wav", 0, 0.0, 8.0),
            ("kick_b.wav", 0, 8.0, 8.0),
            ("kick_drop.wav", 0, 16.0, 8.0),
            ("snare_loop.wav", 1, 0.0, 16.0),
            ("snare_fill.wav", 1, 16.0, 8.0),
            ("hat_16th.wav", 2, 4.0, 12.0),
            ("hat_open.wav", 2, 18.0, 6.0),
            ("808.wav", 3, 0.0, 4.0),
            ("808.wav", 3, 4.0, 4.0),
            ("808_slide.wav", 3, 8.0, 8.0),
            ("808_drop.wav", 3, 16.0, 8.0),
            ("rhodes_A.wav", 4, 0.0, 16.0),
            ("rhodes_B.wav", 4, 16.0, 16.0),
            ("lead_hook.wav", 5, 8.0, 8.0),
            ("lead_var.wav", 5, 20.0, 8.0),
            ("vox_01.wav", 6, 6.0, 2.0),
            ("vox_02.wav", 6, 14.0, 2.0),
            ("vox_tail.wav", 6, 22.0, 4.0),
            ("vinyl_noise.wav", 7, 0.0, 24.0),
            ("pad_swell.wav", 8, 16.0, 16.0),
            ("shaker.wav", 9, 4.0, 8.0),
            ("rim_loop.wav", 9, 16.0, 12.0),
        ];

        for (name, track_idx, start_beats, len_beats) in clip_defs {
            if name == "808.wav" {
                if let Some((asset_id, dur_ticks)) = asset_808 {
                    let len = dur_ticks.min(Tick::from_beats(len_beats)).max(Tick(1));
                    p.add_audio_clip(
                        track_ids[track_idx],
                        name,
                        asset_id,
                        Tick::from_beats(start_beats),
                        len,
                    );
                    continue;
                }
            }
            p.add_clip(
                track_ids[track_idx],
                name,
                Tick::from_beats(start_beats),
                Tick::from_beats(len_beats),
            );
        }

        (p, assets)
    }

    pub(crate) fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn references_asset(&self, id: AudioAssetId) -> bool {
        self.clips.iter().any(|c| c.asset_id == Some(id))
    }

    /// Append a track with `gain` clamped to `0.0..=1.0` and centered pan (`0.0`).
    pub fn add_track(
        &mut self,
        name: impl Into<String>,
        color: ColorRgb,
        gain: Gain,
        muted: bool,
    ) -> TrackId {
        let id = TrackId(self.alloc_id());
        self.tracks.push(Track {
            id,
            name: name.into(),
            color,
            gain: Gain::clamped(gain.as_f32(), 1.0),
            pan: 0.0,
            muted,
            soloed: false,
        });
        id
    }

    fn insert_clip(
        &mut self,
        track_id: TrackId,
        name: impl Into<String>,
        asset_id: Option<AudioAssetId>,
        start: Tick,
        length: Tick,
        min_length: Tick,
    ) -> ClipId {
        let id = ClipId(self.alloc_id());
        let start = start.clamp(Tick::ZERO, MAX_START_TICK);
        let max_len = Tick(i64::MAX) - start;
        let min_len = min_length.max(Tick(1)).min(max_len);
        self.clips.push(AudioClip {
            id,
            track_id,
            asset_id,
            name: name.into(),
            start,
            length: length.clamp(min_len, max_len),
            source_offset: AssetSample::ZERO,
            gain: Gain::UNITY,
        });
        id
    }

    /// Insert an unbacked clip clamped to `start >= Tick::ZERO` and `length >= MIN_CLIP_LENGTH`.
    ///
    /// Does not resolve overlaps with existing clips on `track_id`.
    pub fn add_clip(
        &mut self,
        track_id: TrackId,
        name: impl Into<String>,
        start: Tick,
        length: Tick,
    ) -> ClipId {
        self.insert_clip(track_id, name, None, start, length, MIN_CLIP_LENGTH)
    }

    /// Insert an asset-backed clip clamped to `start >= Tick::ZERO` and `length >= Tick(1)`.
    ///
    /// Does not resolve overlaps; apply [`super::Command::AddAudioClip`] to punch out overlaps.
    pub fn add_audio_clip(
        &mut self,
        track_id: TrackId,
        name: impl Into<String>,
        asset_id: AudioAssetId,
        start: Tick,
        length: Tick,
    ) -> ClipId {
        self.insert_clip(track_id, name, Some(asset_id), start, length, Tick(1))
    }

    pub fn track(&self, id: TrackId) -> Option<&Track> {
        self.tracks.iter().find(|t| t.id == id)
    }

    pub fn track_mut(&mut self, id: TrackId) -> Option<&mut Track> {
        self.tracks.iter_mut().find(|t| t.id == id)
    }

    pub fn track_index(&self, id: TrackId) -> Option<usize> {
        self.tracks.iter().position(|t| t.id == id)
    }

    pub fn clip(&self, id: ClipId) -> Option<&AudioClip> {
        self.clips.iter().find(|c| c.id == id)
    }

    pub fn clip_mut(&mut self, id: ClipId) -> Option<&mut AudioClip> {
        self.clips.iter_mut().find(|c| c.id == id)
    }

    pub fn any_solo(&self) -> bool {
        self.tracks.iter().any(|t| t.soloed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asset_store_ids_are_monotonic_across_gc() {
        let mut store = AssetStore::new();
        let make = || Arc::new(AudioData::from_planar(48_000, vec![vec![0.0; 8]]).unwrap());
        let a = store.register(make());
        let b = store.register(make());
        assert_ne!(a, b);
        store.retain(|id| id == b);
        assert!(store.get(a).is_none());
        assert!(store.get(b).is_some());
        let c = store.register(make());
        assert_ne!(c, a);
        assert_ne!(c, b);
    }
}

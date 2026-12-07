use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use super::audio::AudioData;
use super::time::{TempoMap, Tick};

/// Minimum allowed clip length (1/32nd note).
pub const MIN_CLIP_LENGTH: Tick = Tick(super::time::PPQN / 8);

/// Nominal sample rate used when converting left-edge trims into `source_offset_samples`.
pub const DEFAULT_SAMPLE_RATE: u32 = 48_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TrackId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ClipId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AudioAssetId(pub u64);

/// Lifecycle state of an audio asset in `AssetStore`.
#[derive(Clone, Debug)]
pub enum AudioAssetEntry {
    Loading,
    Ready(Arc<AudioData>),
}

/// Non-undoable media pool mapping monotonic `AudioAssetId`s to decoded or in-flight audio.
/// Kept separate from `Project` so undo/redo snapshots stay pure document state and asset IDs
/// never rewind or collide across history operations.
#[derive(Debug)]
pub struct AssetStore {
    entries: HashMap<AudioAssetId, AudioAssetEntry>,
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

    fn alloc_id(&mut self) -> AudioAssetId {
        let id = AudioAssetId(self.next_id);
        self.next_id += 1;
        id
    }

    pub fn register(&mut self, data: Arc<AudioData>) -> AudioAssetId {
        let id = self.alloc_id();
        self.entries.insert(id, AudioAssetEntry::Ready(data));
        id
    }

    pub fn register_loading(&mut self) -> AudioAssetId {
        let id = self.alloc_id();
        self.entries.insert(id, AudioAssetEntry::Loading);
        id
    }

    pub fn contains(&self, id: AudioAssetId) -> bool {
        self.entries.contains_key(&id)
    }

    pub fn get(&self, id: AudioAssetId) -> Option<&Arc<AudioData>> {
        match self.entries.get(&id) {
            Some(AudioAssetEntry::Ready(data)) => Some(data),
            _ => None,
        }
    }

    pub fn is_loading(&self, id: AudioAssetId) -> bool {
        matches!(self.entries.get(&id), Some(AudioAssetEntry::Loading))
    }

    /// Transition an in-flight `Loading` entry to `Ready(data)`.
    /// Returns `false` if `id` was already pruned or hydrated.
    pub fn hydrate(&mut self, id: AudioAssetId, data: Arc<AudioData>) -> bool {
        if !matches!(self.entries.get(&id), Some(AudioAssetEntry::Loading)) {
            return false;
        }
        self.entries.insert(id, AudioAssetEntry::Ready(data));
        true
    }

    pub fn remove(&mut self, id: AudioAssetId) -> bool {
        self.entries.remove(&id).is_some()
    }

    /// Drop any assets not satisfying `keep` (e.g. unreferenced by both live project and undo history).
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

    /// Convert an OKLCH color (`l` in 0..=1, `c` >= 0, `h_deg` in degrees) to clamped 8-bit sRGB.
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

    /// Uniform-lightness track hue from the 12-step OKLCH palette (L = 0.75, C = 0.13).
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

#[derive(Clone, Debug)]
pub struct Track {
    pub id: TrackId,
    pub name: String,
    pub color: ColorRgb,
    pub gain: f32,
    pub pan: f32,
    pub muted: bool,
    pub soloed: bool,
}

impl Track {
    #[inline]
    pub fn is_audible(&self, any_solo: bool) -> bool {
        if any_solo {
            self.soloed
        } else {
            !self.muted
        }
    }
}

#[derive(Clone, Debug)]
pub struct AudioClip {
    pub id: ClipId,
    pub track_id: TrackId,
    pub asset_id: Option<AudioAssetId>,
    pub name: String,
    pub start: Tick,
    pub length: Tick,
    pub source_offset_samples: u64,
    pub gain: f32,
}

impl AudioClip {
    pub fn end(&self) -> Tick {
        self.start + self.length
    }
}

#[derive(Clone, Debug)]
pub struct LoopRegion {
    pub start: Tick,
    pub end: Tick,
    pub enabled: bool,
}

#[derive(Clone, Debug)]
pub struct Project {
    pub tempo: TempoMap,
    pub loop_region: LoopRegion,
    pub tracks: Vec<Track>,
    pub clips: Vec<AudioClip>,
    next_id: u64,
}

impl Project {
    pub fn empty(bpm: f64) -> Self {
        Self {
            tempo: TempoMap::constant(bpm),
            loop_region: LoopRegion {
                start: Tick::ZERO,
                end: Tick::from_beats(16.0),
                enabled: false,
            },
            tracks: Vec::new(),
            clips: Vec::new(),
            next_id: 1,
        }
    }

    pub fn demo() -> (Self, AssetStore) {
        let mut p = Self::empty(120.0);
        let mut assets = AssetStore::new();

        let track_defs = [
            ("Kick",       ColorRgb::track_hue(25.0),  false, 0.78),
            ("Snare",      ColorRgb::track_hue(55.0),  false, 0.70),
            ("Hi-Hats",    ColorRgb::track_hue(85.0),  false, 0.56),
            ("808 Bass",   ColorRgb::track_hue(305.0), false, 0.84),
            ("Rhodes",     ColorRgb::track_hue(245.0), false, 0.64),
            ("Lead",       ColorRgb::track_hue(155.0), false, 0.62),
            ("Vocal Chop", ColorRgb::track_hue(335.0), false, 0.58),
            ("Texture",    ColorRgb::track_hue(185.0), true,  0.45),
            ("Pad",        ColorRgb::track_hue(275.0), false, 0.60),
            ("Perc",       ColorRgb::track_hue(120.0), false, 0.66),
        ];

        let mut track_ids = Vec::with_capacity(track_defs.len());
        for (name, color, muted, gain) in track_defs {
            let id = p.add_track(name, color, gain, muted);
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
            ("kick_a.wav",      0, 0.0,  8.0),
            ("kick_b.wav",      0, 8.0,  8.0),
            ("kick_drop.wav",   0, 16.0, 8.0),
            ("snare_loop.wav",  1, 0.0,  16.0),
            ("snare_fill.wav",  1, 16.0, 8.0),
            ("hat_16th.wav",    2, 4.0,  12.0),
            ("hat_open.wav",    2, 18.0, 6.0),
            ("808.wav",         3, 0.0,  4.0),
            ("808.wav",         3, 4.0,  4.0),
            ("808_slide.wav",   3, 8.0,  8.0),
            ("808_drop.wav",    3, 16.0, 8.0),
            ("rhodes_A.wav",    4, 0.0,  16.0),
            ("rhodes_B.wav",    4, 16.0, 16.0),
            ("lead_hook.wav",   5, 8.0,  8.0),
            ("lead_var.wav",    5, 20.0, 8.0),
            ("vox_01.wav",      6, 6.0,  2.0),
            ("vox_02.wav",      6, 14.0, 2.0),
            ("vox_tail.wav",    6, 22.0, 4.0),
            ("vinyl_noise.wav", 7, 0.0,  24.0),
            ("pad_swell.wav",   8, 16.0, 16.0),
            ("shaker.wav",      9, 4.0,  8.0),
            ("rim_loop.wav",    9, 16.0, 12.0),
        ];

        for (name, track_idx, start_beats, len_beats) in clip_defs {
            if name == "808.wav" {
                if let Some((asset_id, dur_ticks)) = asset_808 {
                    let len = dur_ticks.min(Tick::from_beats(len_beats)).max(MIN_CLIP_LENGTH);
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

    /// Adjust placeholder clips referencing `id` to the decoded asset's remaining length from each
    /// clip's `source_offset_samples`, clamped to available free space before the next clip on the
    /// same track (never overlaps or punches out neighbors).
    pub fn expand_clips_to_free_space(
        &mut self,
        id: AudioAssetId,
        total_frames: u64,
        sample_rate: u32,
    ) -> bool {
        let clip_spans: Vec<(ClipId, TrackId, Tick)> = self
            .clips
            .iter()
            .map(|c| (c.id, c.track_id, c.start))
            .collect();
        let mut changed = false;
        for clip in &mut self.clips {
            if clip.asset_id != Some(id) {
                continue;
            }
            let remaining_frames = total_frames.saturating_sub(clip.source_offset_samples);
            let full_len = self
                .tempo
                .samples_to_tick(remaining_frames, sample_rate)
                .max(MIN_CLIP_LENGTH);
            let next_start = clip_spans
                .iter()
                .filter(|&&(cid, tid, start)| {
                    cid != clip.id && tid == clip.track_id && start >= clip.end()
                })
                .map(|&(_, _, start)| start)
                .min();
            let max_free_len = next_start
                .map(|ns| (ns - clip.start).max(clip.length))
                .unwrap_or(Tick(i64::MAX));
            let next_len = full_len.min(max_free_len).max(MIN_CLIP_LENGTH);
            if next_len != clip.length {
                clip.length = next_len;
                changed = true;
            }
        }
        changed
    }

    /// Remove any clips referencing `id` (used when a background decode fails after header probe).
    pub fn remove_clips_for_asset(&mut self, id: AudioAssetId) -> bool {
        let before = self.clips.len();
        self.clips.retain(|c| c.asset_id != Some(id));
        self.clips.len() != before
    }

    pub fn add_track(&mut self, name: impl Into<String>, color: ColorRgb, gain: f32, muted: bool) -> TrackId {
        let id = TrackId(self.alloc_id());
        let gain = if gain.is_finite() {
            gain.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.tracks.push(Track {
            id,
            name: name.into(),
            color,
            gain,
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
    ) -> ClipId {
        let id = ClipId(self.alloc_id());
        self.clips.push(AudioClip {
            id,
            track_id,
            asset_id,
            name: name.into(),
            start: start.max(Tick::ZERO),
            length: length.max(MIN_CLIP_LENGTH),
            source_offset_samples: 0,
            gain: 1.0,
        });
        id
    }

    pub fn add_clip(
        &mut self,
        track_id: TrackId,
        name: impl Into<String>,
        start: Tick,
        length: Tick,
    ) -> ClipId {
        self.insert_clip(track_id, name, None, start, length)
    }

    pub fn add_audio_clip(
        &mut self,
        track_id: TrackId,
        name: impl Into<String>,
        asset_id: AudioAssetId,
        start: Tick,
        length: Tick,
    ) -> ClipId {
        self.insert_clip(track_id, name, Some(asset_id), start, length)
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
    use crate::model::command::{Command, CommandOutcome};

    fn dummy_audio(frames: usize, sample_rate: u32) -> Arc<AudioData> {
        Arc::new(AudioData {
            sample_rate,
            channels: vec![vec![0.0; frames]; 2],
            mono_mix: vec![0.0; frames],
        })
    }

    #[test]
    fn asset_store_hydrates_and_project_expands_only_into_free_space() {
        let mut p = Project::empty(120.0);
        let mut assets = AssetStore::new();
        let t0 = p.add_track("Audio", ColorRgb::new(100, 180, 240), 0.8, false);
        let neighbor = p.add_clip(t0, "neighbor", Tick::from_beats(6.0), Tick::from_beats(2.0));

        let asset_id = assets.register_loading();
        let CommandOutcome::CreatedClip(clip_id) = p.apply(
            Command::AddAudioClip {
                track_id: t0,
                name: "vbr.mp3".to_string(),
                asset_id,
                start: Tick::ZERO,
                length: Tick::from_beats(4.0),
            },
            &assets,
        ) else {
            panic!("expected CreatedClip");
        };
        assert!(assets.is_loading(asset_id));
        assert!(assets.get(asset_id).is_none());

        let audio = dummy_audio(48_000 * 5, 48_000); // 5s = 10 beats at 120 BPM
        let total_frames = audio.frame_count() as u64;
        let sample_rate = audio.sample_rate;
        assert!(assets.hydrate(asset_id, audio));
        assert!(!assets.is_loading(asset_id));
        assert!(assets.get(asset_id).is_some());

        // Expands from 4 beats to 6 beats, stopping cleanly at `neighbor`.
        assert!(p.expand_clips_to_free_space(asset_id, total_frames, sample_rate));
        assert_eq!(p.clip(clip_id).unwrap().length, Tick::from_beats(6.0));
        assert_eq!(p.clip(neighbor).unwrap().start, Tick::from_beats(6.0));
        assert_eq!(p.clip(neighbor).unwrap().length, Tick::from_beats(2.0));

        // A clip whose `source_offset_samples` is 4 beats in (2s) only expands to the remaining 6 beats.
        let offset_track = p.add_track("Offset", ColorRgb::new(0, 255, 0), 1.0, false);
        let offset_clip = p.add_audio_clip(
            offset_track,
            "trimmed.ogg",
            asset_id,
            Tick::ZERO,
            Tick::from_beats(2.0),
        );
        p.clip_mut(offset_clip).unwrap().source_offset_samples = 48_000 * 2; // 4 beats
        assert!(p.expand_clips_to_free_space(asset_id, total_frames, sample_rate));
        assert_eq!(p.clip(offset_clip).unwrap().length, Tick::from_beats(6.0));
    }

    #[test]
    fn asset_store_ids_are_monotonic_and_retain_prunes_unreferenced() {
        let mut assets = AssetStore::new();
        let a1 = assets.register_loading();
        let a2 = assets.register(dummy_audio(4800, 48_000));
        assert_ne!(a1, a2);
        assert!(assets.remove(a1));
        assert!(!assets.hydrate(a1, dummy_audio(4800, 48_000)));
        assets.retain(|id| id == a2);
        assert!(!assets.contains(a1));
        assert!(assets.contains(a2));
    }
}

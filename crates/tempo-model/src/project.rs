use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use crate::audio::AudioData;
use crate::time::{TempoMap, Tick};

/// Minimum allowed clip length (1/32nd note).
pub const MIN_CLIP_LENGTH: Tick = Tick(crate::time::PPQN / 8);

/// Nominal sample rate used when converting left-edge trims into `source_offset_samples`.
pub const DEFAULT_SAMPLE_RATE: u32 = 48_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TrackId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ClipId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AudioAssetId(pub u64);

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
    pub playhead: Tick,
    pub insert_marker: Tick,
    pub loop_region: LoopRegion,
    pub tracks: Vec<Track>,
    pub clips: Vec<AudioClip>,
    pub assets: HashMap<AudioAssetId, Arc<AudioData>>,
    next_id: u64,
}

impl Project {
    pub fn empty(bpm: f64) -> Self {
        Self {
            tempo: TempoMap::constant(bpm),
            playhead: Tick::ZERO,
            insert_marker: Tick::ZERO,
            loop_region: LoopRegion {
                start: Tick::ZERO,
                end: Tick::from_beats(16.0),
                enabled: false,
            },
            tracks: Vec::new(),
            clips: Vec::new(),
            assets: HashMap::new(),
            next_id: 1,
        }
    }

    pub fn demo() -> Self {
        let mut p = Self::empty(120.0);

        let track_defs = [
            ("Kick",       ColorRgb::new(235, 97, 82),  false, 0.78),
            ("Snare",      ColorRgb::new(242, 158, 68), false, 0.70),
            ("Hi-Hats",    ColorRgb::new(236, 204, 78), false, 0.56),
            ("808 Bass",   ColorRgb::new(198, 92, 232), false, 0.84),
            ("Rhodes",     ColorRgb::new(74, 178, 238), false, 0.64),
            ("Lead",       ColorRgb::new(76, 206, 152), false, 0.62),
            ("Vocal Chop", ColorRgb::new(232, 114, 168), false, 0.58),
            ("Texture",    ColorRgb::new(138, 152, 174), true,  0.45),
            ("Pad",        ColorRgb::new(108, 140, 235), false, 0.60),
            ("Perc",       ColorRgb::new(164, 204, 88),  false, 0.66),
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
                let id = p.register_asset(Arc::new(data));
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

        p
    }

    pub(crate) fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn register_asset(&mut self, data: Arc<AudioData>) -> AudioAssetId {
        let id = AudioAssetId(self.alloc_id());
        self.assets.insert(id, data);
        id
    }

    pub fn asset(&self, id: AudioAssetId) -> Option<&Arc<AudioData>> {
        self.assets.get(&id)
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

    pub fn is_track_audible(&self, id: TrackId) -> bool {
        let any_solo = self.any_solo();
        self.track(id).is_some_and(|t| t.is_audible(any_solo))
    }
}

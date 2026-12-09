//! Pure-Rust musical data model, decoded PCM storage, and typed document mutations.
//!
//! # Responsibilities & Boundaries
//! Owns [`Project`], [`AssetStore`], [`AudioData`], musical time ([`Tick`], [`Sample`],
//! [`AssetSample`], [`TempoMap`]), and [`Command`] execution. Completely decoupled from UI, GPU,
//! and live audio hardware.
//!
//! # Thread Contract
//! - **Control / Main thread:** [`Project`], [`AssetStore`], [`Project::apply`].
//! - **Background worker threads:** [`AudioData::decode_file_cancellable`] produces immutable
//!   `Arc<AudioData>` shared zero-copy with playback and waveform rendering.

pub mod audio;
pub mod command;
pub mod project;
pub mod time;

pub use audio::{AudioData, DecodeError, INTERNAL_SAMPLE_CEILING, sanitize_internal_sample};
pub use command::{Command, CommandOutcome, TrimAnchor};
pub use project::{
    AssetStore, AudioAssetId, AudioClip, ClipId, ColorRgb, DEFAULT_SAMPLE_RATE, LoopRegion,
    MAX_START_TICK, MIN_CLIP_LENGTH, Project, Track, TrackId,
};
pub use time::{AssetSample, MAX_BPM, MIN_BPM, PPQN, Sample, TempoMap, Tick};

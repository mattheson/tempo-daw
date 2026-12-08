//! Pure musical document model, timeline timebase, decoded PCM assets, and command mutations.
//!
//! This subsystem enforces `#[forbid(unsafe_code)]` and intentionally knows nothing about audio
//! hardware, realtime buffers, UI state, undo history, or GPU waveform caches.
//!
//! # Thread / RT Contract
//!
//! - **Main thread**: owns [`Project`], executes [`Command`] edits via [`Project::apply`], and
//!   manages [`AssetStore`].
//! - **Worker threads**: decode media into immutable [`AudioData`] via
//!   [`AudioData::decode_file_cancellable`].
//! - **CoreAudio RT thread**: reads `Arc<`[`AudioData`]`>` slices lock-free; dropping of retired
//!   assets is deferred back to the control thread by [`crate::engine`].
//!
//! # Entrypoints
//!
//! - [`time`]: [`Tick`] (`960_000` [`PPQN`]), [`TempoMap`]
//! - [`project`]: [`Project`], [`Track`], [`AudioClip`], [`LoopRegion`], [`AssetStore`], [`ColorRgb`]
//! - [`command`]: [`Command`], [`CommandOutcome`], [`TrimAnchor`], [`Project::apply`]
//! - [`audio`]: [`AudioData`]

pub mod audio;
pub mod command;
pub mod project;
pub mod time;

pub use audio::AudioData;
pub use command::{Command, CommandOutcome, TrimAnchor};
pub use project::{
    AssetStore, AudioAssetId, AudioClip, ClipId, ColorRgb, DEFAULT_SAMPLE_RATE, LoopRegion,
    MIN_CLIP_LENGTH, Project, Track, TrackId,
};
pub use time::{PPQN, TempoMap, Tick};

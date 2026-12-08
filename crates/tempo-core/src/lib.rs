//! Headless DAW core for Tempo.
//!
//! `tempo-core` owns the musical document model, realtime-safe DSP primitives, and audio
//! playback / offline WAV bounce engine. It intentionally has zero macOS, AppKit, or GPU
//! dependencies, and both [`model`] and [`dsp`] enforce `#[forbid(unsafe_code)]`.
//!
//! # Data Flow
//!
//! ```text
//! Project + AssetStore ──(Command)──► ArrangementSnapshot ──(triple buffer)──► AudioHost (RT)
//!                                              │
//!                                              └────(offline worker)─────────► bounce_snapshot_to_wav
//! ```
//!
//! # Thread Tiers
//!
//! - **Main / UI thread**: owns [`Project`], applies [`Command`] edits, manages [`AssetStore`],
//!   compiles [`ArrangementSnapshot`]s, and polls [`Telemetry`] through [`AudioHost`].
//! - **CoreAudio RT thread** *(zero alloc / lock / drop)*: drives the internal `AudioEngine` and
//!   `AudioRenderer` over fixed [`MAX_BLOCK_SIZE`] sub-blocks using [`dsp`] primitives.
//! - **Worker threads**: decodes media via [`AudioData::decode_file_cancellable`] and runs offline
//!   renders via [`bounce_snapshot_to_wav`].
//!
//! # Entrypoints
//!
//! - [`model`]: [`Project`], [`Command`], [`AssetStore`], [`AudioData`], [`Tick`], [`TempoMap`]
//! - [`dsp`]: [`dsp::StereoBuffer`], [`dsp::Smoother`], [`db_to_linear`], [`linear_to_db`],
//!   [`linear_to_meter_norm`], [`dsp::sanitize_slice`]
//! - [`engine`]: [`AudioHost`], [`ArrangementSnapshot`], [`Telemetry`], [`bounce_snapshot_to_wav`],
//!   [`default_bounce_range`]

#![warn(rustdoc::broken_intra_doc_links)]

#[forbid(unsafe_code)]
pub mod dsp;
pub mod engine;
#[forbid(unsafe_code)]
pub mod model;

pub use dsp::{MAX_BLOCK_SIZE, db_to_linear, linear_to_db, linear_to_meter_norm};
pub use engine::{
    ArrangementSnapshot, AudioHost, BounceReport, MeterReading, Telemetry, bounce_snapshot_to_wav,
    default_bounce_range,
};
pub use model::{
    AssetStore, AudioAssetId, AudioClip, AudioData, ClipId, ColorRgb, Command, CommandOutcome,
    DEFAULT_SAMPLE_RATE, LoopRegion, MIN_CLIP_LENGTH, PPQN, Project, TempoMap, Tick, Track,
    TrackId, TrimAnchor,
};

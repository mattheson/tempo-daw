//! Lock-free realtime audio engine, host stream management, playhead estimation, and offline bounce.
//!
//! # Responsibility & Boundaries
//! This subsystem compiles immutable [`ArrangementSnapshot`]s from [`crate::model::Project`] and
//! [`crate::model::AssetStore`], mixes stereo audio in the internal `AudioRenderer`, drives live
//! device output via [`AudioHost`] (CoreAudio/CPAL), reports lock-free meters and DAC-timed
//! playhead state through [`Telemetry`] and the internal `PlayheadEstimator`, and reuses the same
//! renderer for offline 24-bit WAV export ([`bounce_snapshot_to_wav`]).
//!
//! It is strictly headless and has zero AppKit, Metal, GPU, or UI dependencies.
//!
//! # Thread & Realtime Contracts
//! - **Main / control thread**: [`AudioHost`], [`ArrangementSnapshot::from_project`],
//!   `TripleBufferTx`, `PlayheadEstimator`, and [`Telemetry`] `drain_*` / `take_*` methods.
//!   Compiles snapshots, publishes `TransportCommand`s, and reclaims retired snapshots via
//!   [`AudioHost::reclaim_retired`] so heap frees never happen on the audio thread.
//! - **CoreAudio RT thread (zero alloc / lock / drop)**: `AudioEngine`, `AudioRenderer`,
//!   `TripleBufferRx`, and [`Telemetry`] `push_*` / `record_*` methods. Strictly wait-free; any
//!   panic is caught and latched as a permanent silent fault ([`Telemetry::faulted`]).
//! - **Background bounce worker thread**: [`bounce_snapshot_to_wav`] renders an
//!   [`ArrangementSnapshot`] offline on a dedicated `AudioRenderer` with cooperative cancellation.
//!
//! # Dataflow
//! ```text
//! Control / Main Thread                       CoreAudio RT Thread (wait-free)
//! ─────────────────────                       ───────────────────────────────
//! Project + AssetStore
//!   │  ArrangementSnapshot::from_project
//!   ▼
//! TripleBufferTx ──(ArrangementSnapshot)────▶ TripleBufferRx
//! TripleBufferTx ──(TransportCommand)───────▶ TripleBufferRx
//!                                                   │
//!                                                   ▼
//!                                            AudioEngine::process_timed
//!                                              └─ AudioRenderer::render_block
//!                                                   │
//!                                      ┌────────────┴────────────┐
//!                                      ▼                         ▼
//!                                Audio output              Telemetry (meters +
//!                                (cpal::Stream)            AudibleSliceRing) +
//!                                                          TransportTelemetry
//!                                                                │
//! PlayheadEstimator + UI meters ◀────────────────────────────────┘
//!
//! Offline Worker Thread:
//! ArrangementSnapshot ──▶ AudioRenderer::render_block ──▶ bounce_snapshot_to_wav (.wav)
//! ```
//!
//! # Entrypoints
//! - Live host & control: [`AudioHost`] (backed internally by `AudioEngine` and `TransportCommand`)
//! - Snapshots: [`ArrangementSnapshot`], [`SnapshotTrack`], [`SnapshotClip`] (rendered by internal
//!   `AudioRenderer`)
//! - Lock-free telemetry: [`Telemetry`], [`MeterReading`], [`telemetry::AudibleSlice`],
//!   [`telemetry::TransportTelemetry`], [`telemetry::AudibleSliceRing`], [`telemetry::AtomicMeter`]
//!   (coupled with internal `TripleBufferTx`/`TripleBufferRx` and `PlayheadEstimator`)
//! - Offline export: [`bounce_snapshot_to_wav`], [`default_bounce_range`], [`BounceReport`]

pub mod bounce;
pub(crate) mod engine;
pub mod host;
pub(crate) mod playhead;
pub(crate) mod renderer;
pub mod snapshot;
pub mod telemetry;
pub(crate) mod triple_buffer;

pub use bounce::{BounceReport, bounce_snapshot_to_wav, default_bounce_range};
pub use host::AudioHost;
pub use snapshot::{ArrangementSnapshot, SnapshotClip, SnapshotTrack};
pub use telemetry::{MeterReading, Telemetry};

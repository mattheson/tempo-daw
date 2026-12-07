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
    AssetStore, AudioAssetEntry, AudioAssetId, AudioClip, AudioData, ClipId, ColorRgb, Command,
    CommandOutcome, DEFAULT_SAMPLE_RATE, LoopRegion, MIN_CLIP_LENGTH, PPQN, Project, TempoMap,
    Tick, Track, TrackId, TrimAnchor,
};

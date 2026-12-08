//! Allocation-free DSP primitives shared by realtime playback and offline WAV bounce.
//!
//! This subsystem enforces `#[forbid(unsafe_code)]` and intentionally knows nothing about
//! [`crate::model`] or audio hardware.
//!
//! # Thread / RT Contract
//!
//! Every type and function in `dsp` is **CoreAudio RT thread safe** — zero heap allocations,
//! zero locks, zero drops, and bounded execution over fixed [`MAX_BLOCK_SIZE`] sub-blocks.
//!
//! # Entrypoints
//!
//! - [`buffer`]: [`StereoBuffer`], [`MAX_BLOCK_SIZE`]
//! - [`db`]: [`SILENCE_FLOOR_LINEAR`], [`linear_to_db`], [`db_to_linear`], [`linear_to_meter_norm`]
//! - [`sanitizer`]: [`INTERNAL_SAMPLE_CEILING`], [`sanitize_internal_sample`],
//!   [`sanitize_track_slice`], [`sanitize_slice`]
//! - [`smoother`]: [`Smoother`], [`clip_edge_fade`]

pub mod buffer;
pub mod db;
pub mod sanitizer;
pub mod smoother;

pub use buffer::{MAX_BLOCK_SIZE, StereoBuffer};
pub use db::{SILENCE_FLOOR_LINEAR, db_to_linear, linear_to_db, linear_to_meter_norm};
pub use sanitizer::{
    INTERNAL_SAMPLE_CEILING, sanitize_internal_sample, sanitize_slice, sanitize_track_slice,
};
pub use smoother::{Smoother, clip_edge_fade};

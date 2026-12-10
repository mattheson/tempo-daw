//! Allocation-free DSP primitives shared by realtime playback, audio decoding, and offline bounce.
//!
//! # Responsibilities & Boundaries
//! Owns stateless sample hygiene ([`sanitizer`]), fixed-capacity planar stereo scratch buffers
//! ([`buffer`]), and parameter/boundary smoothing ([`smoother`]).
//!
//! Enforces `#![forbid(unsafe_code)]` and knows nothing about [`crate::model`] or audio hardware.
//!
//! # Thread / RT Contract
//! Every type and function in `dsp` is **CoreAudio RT thread safe** — zero heap allocations,
//! zero locks, zero drops, and no panics:
//! - [`StereoBuffer`] channel operations are bounded to `frames.min(MAX_BLOCK_SIZE)`.
//! - Slice sanitizers ([`sanitize_track_slice`], [`sanitize_slice`]) run in `O(samples.len())`.
//! - Interleaved writers ([`StereoBuffer::write_interleaved`],
//!   [`StereoBuffer::write_interleaved_i16`]) run in `O(written_frames * out_channels)`.
//!   The device callback boundary enforces hardware channel and frame limits.
//!
//! # Entrypoints
//! - [`buffer`]: [`StereoBuffer`], [`MAX_BLOCK_SIZE`]
//! - [`sanitizer`]: [`INTERNAL_SAMPLE_CEILING`], [`sanitize_internal_sample`],
//!   [`sanitize_track_slice`], [`sanitize_slice`]
//! - [`smoother`]: [`Smoother`], [`MIN_SMOOTHING_TIME_MS`], [`MAX_SMOOTHING_TIME_MS`],
//!   [`clip_edge_fade`]

#![forbid(unsafe_code)]

pub mod buffer;
pub mod sanitizer;
pub mod smoother;

pub use buffer::{MAX_BLOCK_SIZE, StereoBuffer};
pub use sanitizer::{
    INTERNAL_SAMPLE_CEILING, sanitize_internal_sample, sanitize_slice, sanitize_track_slice,
};
pub use smoother::{MAX_SMOOTHING_TIME_MS, MIN_SMOOTHING_TIME_MS, Smoother, clip_edge_fade};

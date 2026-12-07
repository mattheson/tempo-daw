#![forbid(unsafe_code)]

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

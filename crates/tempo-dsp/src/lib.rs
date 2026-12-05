#![forbid(unsafe_code)]

pub mod buffer;
pub mod db;
pub mod sanitizer;
pub mod smoother;

pub use buffer::{AudioBuffer, MAX_BLOCK_SIZE};
pub use db::{SILENCE_FLOOR_LINEAR, db_to_linear, linear_to_db, linear_to_meter_norm};
pub use sanitizer::{Sanitizer, SanitizerReport};
pub use smoother::{Smoother, clip_edge_fade};

//! Lock-free realtime audio engine core.
//!
//! # Responsibilities & Boundaries
//! Strictly headless audio-engine primitives with zero AppKit, Metal, GPU, or UI dependencies.
//!
//! # Thread & Realtime Contracts
//! All atomic handoff operations are lock-free (single-instruction wait-free on Apple Silicon
//! ARMv8.1 LSE), with zero allocations, locks, or drops on reader/RT paths.

#[allow(dead_code)] // Consumed by AudioEngine and AudioHost in Step 7c-2.
pub(crate) mod triple_buffer;

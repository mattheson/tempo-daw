//! Tempo headless DAW core — musical data model, audio decoding, DSP, and RT engine.
//!
//! # Responsibilities & Boundaries
//! Owns all UI- and GPU-independent domain logic:
//! - [`gain`]: typed linear [`Gain`] and decibel [`Db`] amplitude units
//! - [`model`]: musical time ([`model::Tick`], [`model::Sample`], [`model::AssetSample`],
//!   [`model::TempoMap`]), decoded PCM ([`model::AudioData`]), document state ([`model::Project`],
//!   [`model::AssetStore`]), and typed mutations ([`model::Command`])
//!
//! Intentionally has **zero** UI, AppKit, or `wgpu` dependencies.
//!
//! # Thread & RT Tiers
//! - **Control / Main thread:** [`model::Project`], [`model::AssetStore`], [`model::Command`]
//! - **Background worker threads:** [`model::AudioData::decode_file_cancellable`]

#![warn(rustdoc::broken_intra_doc_links)]

pub mod gain;
pub mod model;

pub use gain::{Db, Gain};

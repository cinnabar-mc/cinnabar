// Code generated from canonical protocol manifest v2. DO NOT EDIT.

// Variant layouts follow the manifest; the emitter boxes by its own size estimate.
#![allow(clippy::large_enum_variant)]

pub const GAME_VERSION: &str = "1.26.70";
pub const PROTOCOL_VERSION: i32 = 2259;
/// Rust codec contract this crate implements; see protocolgen's
/// `docs/rust-codec-contract.md`.
pub const CODEC_CONTRACT: u32 = 2;
/// SHA-256 of the stable serialization of the manifest this crate was generated from.
pub const MANIFEST_SHA256: &str =
    "723e3305f5809e9f209323f5576101ec116d544dad466a59cafe4a9c0e9567ec";

pub mod enums;
pub mod fields;
pub mod packets;
pub mod types;
pub mod wire;

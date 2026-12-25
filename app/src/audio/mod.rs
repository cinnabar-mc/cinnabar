//! Composition adapters for the presentation audio plugin.
#[cfg(not(target_arch = "wasm32"))]
mod filter;
mod predicted;
mod synchronized;
mod systems;
mod weather;

pub(crate) use systems::configure;

#[cfg(test)]
mod local_bank_tests;

#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) use {
    predicted::{drive_attack_cues, drive_block_cues},
    synchronized::drain_actor_audio,
    systems::ingest_audio_events,
};

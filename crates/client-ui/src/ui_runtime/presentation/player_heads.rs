//! Publishes every finished roster head as a `client-raster:player-heads/` texture, so mods
//! can draw any listed player's head — including senders who are not spawned actors.

use std::collections::BTreeMap;

use crate::ui_runtime::player_roster::{PLAYER_HEADS_NAMESPACE, PlayerRoster};

use super::UiPresentationRuntime;

/// Installs the roster's finished heads before anything paints. A cheap signature skips the
/// rebuild and atlas write while the roster's heads are unchanged; the atlas deduplicates
/// unchanged content, and an emptied roster clears the namespace on the next call.
pub(super) fn observe(runtime: &mut UiPresentationRuntime, roster: &PlayerRoster) {
    let Some(engine) = runtime.engine.as_deref() else {
        return;
    };
    let signature = roster.head_signature();
    if runtime.player_heads_signature.as_deref() == Some(signature.as_slice()) {
        return;
    }
    let images: BTreeMap<_, _> = roster.head_pages().into_iter().collect();
    engine
        .textures
        .lock()
        .set_client_rasters(PLAYER_HEADS_NAMESPACE, &images);
    runtime.player_heads_signature = Some(signature);
}

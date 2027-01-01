//! Publishes every finished roster head as a `client-raster:player-heads/` texture, so mods
//! can draw any listed player's head — including senders who are not spawned actors.

use std::collections::BTreeMap;

use crate::ui_runtime::player_roster::{PLAYER_HEADS_NAMESPACE, PlayerRoster};

use super::UiPresentationRuntime;

/// Installs the roster's finished heads before anything paints. An allocation-free signature
/// check skips the rebuild while the roster's heads are unchanged; the recorded signature is
/// only kept when the atlas admits the rasters, and an emptied roster clears the namespace on
/// the next admitted call.
pub(super) fn observe(runtime: &mut UiPresentationRuntime, roster: &PlayerRoster) {
    let Some(engine) = runtime.engine.as_deref() else {
        return;
    };
    if runtime
        .player_heads_signature
        .as_deref()
        .is_some_and(|signature| roster.head_signature_is(signature))
    {
        return;
    }
    let images: BTreeMap<_, _> = roster.head_pages().into_iter().collect();
    if engine
        .textures
        .lock()
        .set_client_rasters(PLAYER_HEADS_NAMESPACE, &images)
    {
        runtime.player_heads_signature = Some(roster.head_signature());
    }
}

/// Whether the published heads no longer match the roster, so frame reuse must build again
/// for `observe` to run — including heads that finish while the tab list stays closed.
pub(super) fn stale(runtime: &UiPresentationRuntime, roster: &PlayerRoster) -> bool {
    match &runtime.player_heads_signature {
        Some(signature) => !roster.head_signature_is(signature),
        None => roster.has_finished_heads(),
    }
}

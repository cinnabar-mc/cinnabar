//! Publishes every finished roster head as a `client-raster:player-heads/` texture, so mods
//! can draw any listed player's head — including senders who are not spawned actors.

use std::collections::BTreeMap;

use crate::ui_runtime::player_roster::{PLAYER_HEADS_NAMESPACE, PlayerRoster};

use super::UiPresentationRuntime;

/// Installs the roster's finished heads before anything paints. An allocation-free signature
/// check skips the rebuild while the last attempt matches the roster; a batch the atlas's
/// shared budget rejected is recorded all the same and retried only when the roster or the
/// admitted rasters change, so a full atlas never forces a rebuild every frame.
pub(super) fn observe(runtime: &mut UiPresentationRuntime, roster: &PlayerRoster) {
    let Some(engine) = runtime.engine.as_deref() else {
        return;
    };
    let mut textures = engine.textures.lock();
    let revision = textures.client_rasters_revision();
    let attempted = runtime
        .player_heads_signature
        .as_deref()
        .is_some_and(|signature| roster.head_signature_is(signature));
    if attempted
        && (runtime.player_heads_admitted || revision == runtime.player_heads_rasters_revision)
    {
        return;
    }
    let images: BTreeMap<_, _> = roster.head_pages().into_iter().collect();
    let admitted = textures.set_client_rasters(PLAYER_HEADS_NAMESPACE, &images);
    let revision = textures.client_rasters_revision();
    drop(textures);
    runtime.player_heads_signature = Some(roster.head_signature());
    runtime.player_heads_admitted = admitted;
    runtime.player_heads_rasters_revision = revision;
}

/// Whether the published heads no longer match the roster, so frame reuse must build again
/// for `observe` to run — including heads that finish while the tab list stays closed, and a
/// rejected batch whose shared budget may have room again.
pub(super) fn stale(runtime: &UiPresentationRuntime, roster: &PlayerRoster) -> bool {
    match &runtime.player_heads_signature {
        Some(signature) if roster.head_signature_is(signature) => {
            !runtime.player_heads_admitted
                && runtime.engine.as_deref().is_some_and(|engine| {
                    engine.textures.lock().client_rasters_revision()
                        != runtime.player_heads_rasters_revision
                })
        }
        Some(_) => true,
        None => roster.has_finished_heads(),
    }
}

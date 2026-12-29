//! Undoing an import: restoring the backup, and withdrawing consent to share Minecraft's client ID, which
//! must still work when the backup, the pack library or its worker does not.

use super::{UserState, storage};
use anyhow::{Context, Result};
use launcher::minecraft_import::{Action, Phase, Snapshot};
use resource_pack::{GlobalPackLibrary, ValidatedPackStack};
use std::{path::Path, sync::Arc};

/// The step and text a revert opens with. Without a usable backup it offers only to stop sharing the ID.
pub(super) fn prompt(root: &Path) -> Result<(Phase, &'static str)> {
    let shares = storage::shares_client_id(root);
    match storage::restore(root) {
        Ok(_) if shares => Ok((
            Phase::Revert,
            "Restore the settings, server list and active pack order saved before the last import, and stop sending Minecraft's client ID? This also replaces changes you made since that import. Copied packs stay installed.",
        )),
        Ok(_) => Ok((
            Phase::Revert,
            "Restore the settings, server list and active pack order saved before the last import? This also replaces changes you made since that import. Copied packs stay installed.",
        )),
        Err(_) if shares => Ok((
            Phase::StopSharing,
            "The backup from before the last import cannot be read, so your previous preferences cannot be restored. You can still stop sending Minecraft's client ID.",
        )),
        Err(error) => Err(error),
    }
}

/// Ends client ID sharing and changes nothing else.
pub(super) fn stop_sharing(root: &Path) -> Result<(Phase, &'static str)> {
    storage::share_client_id(root, false)?;
    Ok((
        Phase::Result,
        "Minecraft's client ID is no longer sent. Your settings, servers and packs did not change.",
    ))
}

/// Ends client ID sharing, then restores the backup. In this order no failed restore can keep it on.
pub(super) fn restore(
    root: &Path,
    library: &mut GlobalPackLibrary,
) -> Result<(UserState, Arc<ValidatedPackStack>)> {
    let shared = storage::shares_client_id(root);
    storage::share_client_id(root, false)?;
    let restored = storage::restore(root).and_then(|mut state| {
        let stack = library.stage_selection(&state.active)?;
        state.active = library.active().to_vec();
        Ok((state, stack))
    });
    if shared {
        return restored.context(
            "Minecraft's client ID is no longer sent, but your previous preferences could not be restored",
        );
    }
    restored
}

/// Answers `action` once the pack worker has stopped, if client ID sharing is all it still can change.
/// A revert then offers only to stop the sharing.
pub fn without_worker(config_root: &Path, action: Action) -> Option<Snapshot> {
    let (phase, body) = match action {
        Action::Revert | Action::ConfirmRevert if storage::shares_client_id(config_root) => (
            Phase::StopSharing,
            "Resource packs are unavailable, so your previous preferences cannot be restored now. You can still stop sending Minecraft's client ID.".to_owned(),
        ),
        Action::StopSharing => match stop_sharing(config_root) {
            Ok((phase, body)) => (phase, body.to_owned()),
            Err(error) => (Phase::Result, format!("Import could not finish: {error:#}.")),
        },
        _ => return None,
    };
    Some(Snapshot {
        phase,
        body,
        can_revert: storage::can_revert(config_root),
        shares_client_id: storage::shares_client_id(config_root),
        ..Default::default()
    })
}

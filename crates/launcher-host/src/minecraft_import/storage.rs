//! Durable consent and restore snapshots belong exclusively to Cinnabar's user configuration.

use super::UserState;
use anyhow::{Context, Result};
use launcher::minecraft_import::Phase;
use std::{fs, io::Write, path::Path};

const ANSWER_FILE: &str = "minecraft-import-answer.json";
const BACKUP_FILE: &str = "minecraft-import-backup.json";
const SHARED_CLIENT_ID_FILE: &str = "minecraft-client-id-shared.json";

/// An answer marker survives either choice, preview cancellation and process restart.
pub(super) fn answered(root: &Path) -> bool {
    root.join(ANSWER_FILE).exists()
}

/// Whether the player confirmed an import, whose text names Minecraft's client ID, and has not reverted it.
/// The answer marker is no such consent: opening a preview already writes it.
pub(super) fn shares_client_id(root: &Path) -> bool {
    root.join(SHARED_CLIENT_ID_FILE).is_file()
}

/// Records or withdraws the player's consent to claim Minecraft's client ID.
pub(super) fn share_client_id(root: &Path, share: bool) -> Result<()> {
    if share {
        return write(root, SHARED_CLIENT_ID_FILE, b"true");
    }
    match fs::remove_file(root.join(SHARED_CLIENT_ID_FILE)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(error).context("Stop sharing Minecraft's client ID")
        }
        _ => Ok(()),
    }
}

/// Persists consent or refusal before the host is allowed to read Minecraft contents.
pub(super) fn answer(root: &Path, import: bool) -> Result<()> {
    write(root, ANSWER_FILE, &serde_json::to_vec(&import)?)
}

/// Reports restore availability without decoding a backup on the frame.
pub(super) fn has_backup(root: &Path) -> bool {
    root.join(BACKUP_FILE).is_file()
}

/// A revert restores the backup and ends client ID sharing, so either one offers it.
pub(super) fn can_revert(root: &Path) -> bool {
    has_backup(root) || shares_client_id(root)
}

/// Saves all replaced authorities before any import mutation can begin.
pub(super) fn backup(root: &Path, state: &UserState) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(state)?;
    write(root, BACKUP_FILE, &bytes)
}

/// Reads a backup and validates its settings before presenting a revert.
pub(super) fn restore(root: &Path) -> Result<UserState> {
    let bytes = fs::read(root.join(BACKUP_FILE))?;
    let mut state: UserState = serde_json::from_slice(&bytes)?;
    anyhow::ensure!(
        state.settings.stored_bindings_valid() && state.active.len() <= resource_pack::MAX_PACKS,
        "Import backup is invalid"
    );
    crate::servers::validate(&state.servers)?;
    state.settings = launcher::menu::settings_options::SettingsOptions::decode(
        &serde_json::to_vec(&state.settings)?,
    )
    .context("Import backup settings are invalid")?;
    Ok(state)
}

/// The step and text a revert opens with. Without a usable backup it offers only to stop sharing the
/// client ID, so withdrawing consent never needs one.
pub(super) fn revert_prompt(root: &Path) -> Result<(Phase, &'static str)> {
    let shares = shares_client_id(root);
    match restore(root) {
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

/// Ends client ID sharing before reading the backup, so a backup that broke since the prompt cannot keep it on.
pub(super) fn stop_sharing_and_restore(root: &Path) -> Result<UserState> {
    let shared = shares_client_id(root);
    share_client_id(root, false)?;
    let restored = restore(root);
    if shared {
        return restored.context(
            "Minecraft's client ID is no longer sent, but the backup could not be restored",
        );
    }
    restored
}

/// Atomically publishes a private, flushed document without touching a Minecraft path.
fn write(root: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    fs::create_dir_all(root)?;
    let mut temporary = tempfile::NamedTempFile::new_in(root)?;
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    temporary
        .persist(root.join(name))
        .map_err(|error| error.error)
        .context("Save Minecraft import state")?;
    Ok(())
}

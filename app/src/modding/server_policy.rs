//! Applies the connected server's mod policy before a mod's next callback.

use super::{ModRuntime, interaction::ModInteraction};

/// Publishes the snapshot to personal mods and stops or restarts them by ID. Queued block breaks
/// have no owner, so a stop discards them for every mod.
pub(crate) fn apply(
    extension: Option<&mut ModRuntime>,
    interaction: Option<&mut ModInteraction>,
    policy: &protocol::ServerPolicy,
) {
    if !extension.is_some_and(|extension| extension.hosts.apply_server_policy(policy)) {
        return;
    }
    if let Some(interaction) = interaction {
        interaction.block_breaks.clear();
        interaction.block_break_scope = None;
    }
}

#[cfg(test)]
mod tests;

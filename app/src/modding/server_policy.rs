//! Applies the connected server's mod policy before a mod's next callback.

use super::{ModRuntime, interaction::ModInteraction};
use client_interaction::movement::LocalPhysicsController;

/// Stops or restarts personal mods by ID. Block breaks and a jump already queued for the game
/// have no owner, so a stop discards them for every mod.
pub(crate) fn apply(
    extension: Option<&mut ModRuntime>,
    interaction: Option<&mut ModInteraction>,
    physics: Option<&mut LocalPhysicsController>,
    policy: &protocol::ServerPolicy,
) {
    if !extension.is_some_and(|extension| extension.hosts.apply_server_policy(policy)) {
        return;
    }
    if let Some(interaction) = interaction {
        interaction.block_breaks.clear();
        interaction.block_break_scope = None;
    }
    if let Some(physics) = physics {
        physics.set_jump_pulse_scope(None);
    }
}

#[cfg(test)]
mod tests;

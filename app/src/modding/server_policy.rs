//! Applies the connected server's mod policy before a frame's first callback.

use super::{ModRuntime, gameplay::GameplayContext, interaction::ModInteraction, packets};

/// Stops or restarts personal mods by ID and ends the live session of a disabled packet mod.
/// Without a connection nothing is disabled.
pub(super) fn apply(
    extension: Option<&mut ModRuntime>,
    packets: Option<&mut packets::PacketMods>,
    interaction: Option<&mut ModInteraction>,
    gameplay: &GameplayContext<'_>,
) {
    let authority = gameplay
        .world
        .as_ref()
        .and_then(|world| world.stream.as_ref())
        .map(|stream| stream.authority());
    let disconnected = protocol::ServerPolicy::default();
    let policy = authority.map_or(&disconnected, |authority| authority.server_policy());
    if let Some(extension) = extension
        && extension.hosts.apply_server_policy(policy)
        && let Some(interaction) = interaction
    {
        interaction.block_breaks.clear();
        interaction.block_break_scope = None;
    }
    if let (Some(packets), Some(authority)) = (packets, authority) {
        packets.apply_server_policy(authority.actor_session_id(), policy);
    }
}

#[cfg(test)]
mod tests;

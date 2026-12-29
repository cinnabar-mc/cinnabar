//! Ordered selection is local until a tick or a same-frame hand action announces it.

use super::*;
use bevy::prelude::In;

/// Selects locally; the tick path or a later hand edge in this frame announces it.
pub(crate) fn select(
    In(action): In<semantic_input::Action>,
    mut player: ResMut<client_state::PlayerRuntime>,
    mut item_use: ResMut<client_interaction::item_use::ItemUseRuntime>,
) {
    let current = player.selected_hotbar_slot().unwrap_or(0);
    let Some(target) = client_interaction::hotbar::slot_for_action(action, current) else {
        return;
    };
    select_slot(&mut player, &mut item_use, target);
}

/// Predicts a slot change and stops use of the prior hand before any later hand action.
pub(crate) fn select_slot(
    player: &mut player_state::PlayerState,
    item_use: &mut client_interaction::item_use::ItemUseRuntime,
    target: u8,
) {
    // An explicit reselection supersedes a deferred choice without interrupting use.
    let changed = player.selected_hotbar_slot().unwrap_or(0) != target;
    let game_mode = player.facts.player_game_mode();
    player
        .inventory
        .queue_local_hotbar_selection(target, game_mode);
    if changed {
        item_use.retire_reselected_use(target);
    }
}

/// Finishes a pre-existing selection before an ordered press attempts to capture its item.
pub(crate) fn flush_existing(
    mut player: ResMut<client_state::PlayerRuntime>,
    network: Res<NetworkHandle<PackApplication>>,
    mut fatal: ResMut<FatalError>,
) -> bool {
    // A held action asks every frame; borrowing the player mutably with nothing to announce
    // would mark it changed for the UI frame.
    if player.inventory.pending_hotbar_selection().is_none() {
        return !network.closed_command_has_pending_control();
    }
    flush_existing_with(
        &mut player,
        &mut fatal.0,
        |packet| network.send_hotbar_packet(packet),
        || network.closed_command_has_pending_control(),
    )
}

/// Flushes the earlier selection while allowing terminal controls to classify a closure.
pub(super) fn flush_existing_with(
    player: &mut client_state::PlayerRuntime,
    fatal: &mut Option<String>,
    mut send: impl FnMut(Packet) -> Result<(), PacketSendError>,
    mut pending_control: impl FnMut() -> bool,
) -> bool {
    if pending_control() {
        return false;
    }
    flush_pending_hotbar_selection(player, fatal, |packet| match send(packet) {
        Err(PacketSendError::Closed(packet)) if pending_control() => {
            Err(PacketSendError::Full(packet))
        }
        result => result,
    });
    player.inventory.pending_hotbar_selection().is_none()
}

//! Replies to the inventory transactions a server sends for the client to run.

use crate::{item_use::ItemUseRuntime, mining::FrozenMiningSelection};
use inventory::PlayerInventorySlot;
use protocol::{
    ActorUseRequest, HeldItemRequest, ItemUseHand, NetworkItemStack, Packet,
    TransactionRequestEvent, VerifiedNetworkItemStack,
};

/// Answers `request` from the player's own inventory and `position`, as the native client does
/// whether or not the action has an effect. `None` when it owes no reply.
pub fn transaction_reply(
    player: &player_state::PlayerState,
    item_use: Option<&mut ItemUseRuntime>,
    request: TransactionRequestEvent,
    position: [f32; 3],
) -> Option<Packet> {
    let held = |slot| {
        let FrozenMiningSelection { slot, item } = held_selection(player, slot)?;
        Some(HeldItemRequest {
            hand: ItemUseHand::Mainhand,
            selected_slot: slot,
            selected_item: item,
            player_position: position,
        })
    };
    match request {
        TransactionRequestEvent::Actor {
            actor_runtime_id,
            action,
            hit_position,
        } => {
            let held = held(None)?;
            protocol::use_actor_packet(ActorUseRequest {
                actor_runtime_id,
                action,
                selected_slot: held.selected_slot,
                selected_item: held.selected_item,
                player_position: position,
                hit_position,
            })
            .ok()
        }
        TransactionRequestEvent::UseItem { slot } => {
            protocol::click_air_packet(held(Some(slot))?, None).ok()
        }
        TransactionRequestEvent::UseItemAsAttack { slot, direction } => {
            protocol::use_item_as_attack_packet(held(Some(slot))?, direction, false).ok()
        }
        TransactionRequestEvent::ReleaseItem => {
            let selection = held_selection(player, None)?;
            item_use?
                .release_for_server(&selection)
                .then(|| protocol::release_item_packet(held(None)?).ok())?
        }
    }
}

/// The stack in `slot`, or in the selected slot. An unknown stack counts as an empty hand.
fn held_selection(
    player: &player_state::PlayerState,
    slot: Option<u8>,
) -> Option<FrozenMiningSelection> {
    let selected = crate::mining::verified_selection(player)
        .filter(|selection| slot.is_none_or(|slot| slot == selection.slot));
    if selected.is_some() {
        return selected;
    }
    let slot = slot
        .or_else(|| {
            player
                .inventory
                .selected_hotbar_slot(player.facts.player_game_mode())
        })
        .unwrap_or(0);
    let stack = match player.inventory.ledger().backing_slot_state(slot) {
        Some(PlayerInventorySlot::Present(stack)) => stack.clone(),
        _ => NetworkItemStack::empty(),
    };
    let digest = stack.nbt_digest;
    let item = VerifiedNetworkItemStack::try_new(stack, digest).ok()?;
    Some(FrozenMiningSelection { slot, item })
}

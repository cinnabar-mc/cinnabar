//! Replies to the inventory transactions a server sends for the client to run.

use crate::{
    item_use::ItemUseRuntime, melee::MeleeRuntime, mining::FrozenMiningSelection,
    movement::LocalPhysicsController,
};
use client_world::{CommittedControlEvent, WorldAuthority};
use inventory::PlayerInventorySlot;
use protocol::{
    ActorUseRequest, HeldItemRequest, ItemUseHand, NetworkItemStack, Packet,
    TransactionRequestEvent, VerifiedNetworkItemStack,
};
use std::collections::BTreeMap;

/// The item each unanswered request names, by the request's sequence. It is captured on arrival,
/// so inventory events that overtake a waiting reply cannot change it.
#[derive(Debug, Default)]
pub struct RequestedItems(BTreeMap<u64, (TransactionRequestEvent, RequestedItem)>);

/// The stacks a request found in each hand. Only a release can name the off hand.
#[derive(Debug, Clone, PartialEq)]
pub struct RequestedItem {
    pub main: FrozenMiningSelection,
    pub offhand: Option<FrozenMiningSelection>,
}

impl RequestedItem {
    pub fn in_hand(&self, hand: ItemUseHand) -> Option<&FrozenMiningSelection> {
        match hand {
            ItemUseHand::Mainhand => Some(&self.main),
            ItemUseHand::Offhand => self.offhand.as_ref(),
        }
    }
}

impl From<FrozenMiningSelection> for RequestedItem {
    fn from(main: FrozenMiningSelection) -> Self {
        Self {
            main,
            offhand: None,
        }
    }
}

impl RequestedItems {
    /// Captures the item `request` names from a `player` with every earlier inventory event applied.
    pub fn capture(
        &mut self,
        sequence: u64,
        request: TransactionRequestEvent,
        player: &player_state::PlayerState,
    ) {
        let slot = match request {
            TransactionRequestEvent::UseItem { slot }
            | TransactionRequestEvent::UseItemAsAttack { slot, .. } => Some(slot),
            TransactionRequestEvent::Actor { .. } | TransactionRequestEvent::ReleaseItem => None,
        };
        if let Some(main) = held_selection(player, slot) {
            let offhand = (request == TransactionRequestEvent::ReleaseItem)
                .then(|| crate::item_use::selection::verified_offhand(player, main.slot))
                .flatten()
                .map(|(offhand, _)| offhand);
            self.0
                .insert(sequence, (request, RequestedItem { main, offhand }));
        }
    }

    /// Takes the item captured for the request at `sequence`.
    pub fn take(&mut self, sequence: u64) -> Option<RequestedItem> {
        self.0.remove(&sequence).map(|(_, item)| item)
    }

    /// The releases still waiting for their turn, with the item each one names.
    pub fn releases(&self) -> impl Iterator<Item = (u64, &RequestedItem)> {
        self.0
            .iter()
            .filter(|(_, (request, _))| *request == TransactionRequestEvent::ReleaseItem)
            .map(|(sequence, (_, item))| (*sequence, item))
    }

    /// The first item attack still waiting, whose reply reads the cooldowns before it.
    pub fn next_item_attack(&self) -> Option<u64> {
        self.0
            .iter()
            .find(|(_, (request, _))| {
                matches!(request, TransactionRequestEvent::UseItemAsAttack { .. })
            })
            .map(|(sequence, _)| *sequence)
    }

    /// Forgets requests committed through `committed` that `controls` no longer holds, such as one
    /// dropped for a missing actor.
    pub fn retire(&mut self, committed: u64, controls: &[CommittedControlEvent]) {
        self.0.retain(|requested, _| {
            *requested > committed
                || controls.iter().any(|control| {
                    matches!(control, CommittedControlEvent::TransactionRequest { sequence, .. }
                        if sequence == requested)
                })
        });
    }
}

/// Local state a reply reads, and the use and cooldown its action changes.
pub struct ReplyContext<'a> {
    pub sequence: u64,
    pub held: RequestedItem,
    /// `None` while movement has no position to report.
    pub player_position: Option<[f32; 3]>,
    /// The last completed tick, which item cooldowns run on.
    pub tick: u64,
    pub world: &'a WorldAuthority,
    pub physics: &'a mut LocalPhysicsController,
    pub item_use: Option<&'a mut ItemUseRuntime>,
    pub melee: Option<&'a mut MeleeRuntime>,
}

/// Answers `request` as the native client does, whether or not the action has an effect. `None`
/// when it owes no reply or has no position to give.
pub fn transaction_reply(
    request: TransactionRequestEvent,
    context: ReplyContext<'_>,
) -> Option<Packet> {
    let ReplyContext {
        sequence,
        held: requested,
        player_position,
        tick,
        world,
        physics,
        mut item_use,
        melee,
    } = context;
    let hand = if request == TransactionRequestEvent::ReleaseItem {
        item_use
            .as_deref_mut()?
            .settle_server_release(sequence, physics)?
    } else {
        ItemUseHand::Mainhand
    };
    let selection = requested.in_hand(hand)?;
    let player_position = player_position?;
    let held = HeldItemRequest {
        hand,
        selected_slot: selection.slot,
        selected_item: selection.item.clone(),
        player_position,
    };
    match request {
        TransactionRequestEvent::Actor {
            actor_runtime_id,
            action,
            hit_position,
        } => protocol::use_actor_packet(ActorUseRequest {
            actor_runtime_id,
            action,
            selected_slot: held.selected_slot,
            selected_item: held.selected_item,
            player_position,
            hit_position,
        })
        .ok(),
        TransactionRequestEvent::UseItem { .. } => protocol::click_air_packet(held, None).ok(),
        TransactionRequestEvent::UseItemAsAttack { direction, .. } => {
            let network_id = held.selected_item.network_id();
            let timing = world
                .item_identifier(network_id)
                .and_then(|identifier| world.item_attack_timing(&identifier));
            let attack = melee.zip(timing.and_then(|timing| timing.attack_cooldown.as_ref()));
            let used = item_use.zip(world.item_use_profile(network_id).cooldown);
            // One category gates both uses and attacks.
            let on_cooldown = attack
                .as_ref()
                .is_some_and(|(melee, cooldown)| melee.cooldown_progress(cooldown, tick) > 0.0)
                || used.is_some_and(|(item_use, cooldown)| {
                    item_use.cooldown_progress(cooldown, tick) > 0.0
                });
            let packet = protocol::use_item_as_attack_packet(held, direction, on_cooldown).ok()?;
            // Only an attack that runs restarts the timer.
            if !on_cooldown
                && timing.is_some_and(|timing| timing.piercing_weapon)
                && let Some((melee, cooldown)) = attack
            {
                melee.start_cooldown(cooldown, tick);
            }
            Some(packet)
        }
        TransactionRequestEvent::ReleaseItem => protocol::release_item_packet(held).ok(),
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

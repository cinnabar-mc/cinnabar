//! Held-placement inventory prediction and ordered outbound packets.
use crate::{interaction_authority::FrozenBlockObservation, mining::FrozenMiningSelection};
use protocol::PredictedSlotChange;

/// Keep the ordinary observation until the main hand has actually declined it.
/// Both hits carry the main-hand selection they were observed with.
pub struct UseTargets {
    /// Empty when only the off-hand's liquid pick hit, which the main hand cannot click.
    pub primary: Option<FrozenBlockObservation>,
    pub offhand: Option<FrozenBlockObservation>,
}

impl UseTargets {
    /// The off-hand's own hit, or the ordinary one it shares with the main hand.
    pub fn for_offhand(&self) -> Option<&FrozenBlockObservation> {
        self.offhand.as_ref().or(self.primary.as_ref())
    }
}

/// The main hand's declined click, which the server still sees before the off-hand use.
#[derive(Debug, Clone)]
pub enum MainMiss {
    Block(Box<FrozenBlockObservation>, u32),
    /// The main hand reached no block, so it clicked the air.
    Air(FrozenMiningSelection),
}

/// Keeps local count changes until the server restates the selected slot.
#[derive(Debug, Default)]
pub struct HeldPlacementInventory {
    slots: [Option<PlacementStack>; protocol::HOTBAR_SLOT_COUNT as usize],
    offhand: Option<PlacementStack>,
}

#[derive(Debug)]
struct PlacementStack {
    server: FrozenMiningSelection,
    revision: u64,
    item: protocol::VerifiedNetworkItemStack,
}

impl HeldPlacementInventory {
    /// Reuses a prediction only while the authoritative slot and its write revision match.
    pub fn selection(
        &mut self,
        server: &FrozenMiningSelection,
        revision: u64,
    ) -> FrozenMiningSelection {
        if let Some(selection) = self.predicted_selection(server, revision) {
            return selection;
        }
        if let Some(slot) = self.slots.get_mut(usize::from(server.slot)) {
            *slot = None;
        }
        server.clone()
    }

    /// Borrows the admitted count prediction for another use on the same authoritative slot.
    pub fn predicted_selection(
        &self,
        server: &FrozenMiningSelection,
        revision: u64,
    ) -> Option<FrozenMiningSelection> {
        let predicted = self.slots.get(usize::from(server.slot))?.as_ref()?;
        (predicted.server == *server && predicted.revision == revision).then(|| {
            FrozenMiningSelection {
                slot: server.slot,
                item: predicted.item.clone(),
            }
        })
    }

    /// Only a main-hand surface item can redirect the primary click onto water.
    /// A secondary bucket gets its own observation, used only if the primary plan fails.
    pub fn use_targets(
        &self,
        player: &player_state::PlayerState,
        (world, collisions): (
            &client_world::WorldAuthority,
            &crate::movement::PhysicsCollisionRegistries,
        ),
        main: &FrozenMiningSelection,
        ordinary: Option<FrozenBlockObservation>,
        liquid: impl FnOnce() -> Option<FrozenBlockObservation>,
        takes_use: impl FnOnce(u32) -> bool,
    ) -> Option<UseTargets> {
        let picks = |selection: &FrozenMiningSelection| {
            let item = &selection.item;
            let id = world.item_identifier(item.network_id());
            super::uses_liquid_pick(item, id.as_deref())
                && super::seed_for_stack(super::item_seed(player, item), item, world, collisions)
                    .is_none()
        };
        if picks(main) {
            let primary = ordinary
                .filter(|hit| takes_use(hit.target.runtime_id))
                .or_else(liquid)?;
            return Some(UseTargets {
                primary: Some(primary),
                offhand: None,
            });
        }
        let offhand = crate::item_use::selection::fallback_selection(player, world, main)
            .filter(|(server, revision)| picks(&self.offhand_selection(server, *revision)))
            .and_then(|_| liquid());
        (ordinary.is_some() || offhand.is_some()).then_some(UseTargets {
            primary: ordinary,
            offhand,
        })
    }

    /// A bucket can change item before the server restates the off-hand slot. Hotbar
    /// scrolling changes the selection index but never the identity of this prediction.
    pub fn offhand_selection(
        &self,
        server: &FrozenMiningSelection,
        revision: u64,
    ) -> FrozenMiningSelection {
        let item = self
            .offhand
            .as_ref()
            .filter(|prediction| {
                prediction.server.item == server.item && prediction.revision == revision
            })
            .map_or(&server.item, |prediction| &prediction.item);
        FrozenMiningSelection {
            slot: server.slot,
            item: item.clone(),
        }
    }

    /// The stack an air use from `hand` sends. A bucket the off hand emptied or filled is not
    /// used again as it was; `selection` already carries a main-hand prediction.
    pub fn air_use_selection(
        &self,
        hand: protocol::ItemUseHand,
        selection: Option<FrozenMiningSelection>,
        revision: Option<u64>,
    ) -> Option<FrozenMiningSelection> {
        match hand {
            protocol::ItemUseHand::Mainhand => selection,
            protocol::ItemUseHand::Offhand => {
                selection.map(|server| self.offhand_selection(&server, revision.unwrap_or(0)))
            }
        }
    }

    /// Builds a placement delta without committing it before transport accepts the transaction.
    pub fn prepare_change(
        &self,
        selected: &FrozenMiningSelection,
        legacy_request_id: i32,
    ) -> PredictedSlotChange {
        PredictedSlotChange {
            legacy_request_id,
            from: selected.item.clone(),
            to: selected.item.less_one(legacy_request_id),
        }
    }

    /// Builds the change of a bucket use, which swaps a single bucket for `result` and takes one
    /// from a larger stack.
    pub fn prepare_swap(
        &self,
        selected: &FrozenMiningSelection,
        result: i32,
        legacy_request_id: i32,
    ) -> PredictedSlotChange {
        let mut change = self.prepare_change(selected, legacy_request_id);
        if change.to.is_empty() {
            change.to = protocol::VerifiedNetworkItemStack::single(result, legacy_request_id);
        }
        change
    }

    /// Publishes an admitted count change against the slot observation that produced it.
    pub fn commit(
        &mut self,
        server: FrozenMiningSelection,
        revision: u64,
        change: PredictedSlotChange,
    ) {
        self.commit_hand(protocol::ItemUseHand::Mainhand, server, revision, change);
    }

    /// The off-hand slot has its own write revision, independent of hotbar slot zero.
    pub fn commit_hand(
        &mut self,
        hand: protocol::ItemUseHand,
        server: FrozenMiningSelection,
        revision: u64,
        change: PredictedSlotChange,
    ) {
        let slot = match hand {
            protocol::ItemUseHand::Mainhand => self.slots.get_mut(usize::from(server.slot)),
            protocol::ItemUseHand::Offhand => Some(&mut self.offhand),
        };
        if let Some(slot) = slot {
            *slot = Some(PlacementStack {
                server,
                revision,
                item: change.to,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::{NetworkItemStack, VerifiedNetworkItemStack};

    /// A verified block stack in the selected hotbar slot.
    fn selected(count: u16) -> FrozenMiningSelection {
        let mut stack = NetworkItemStack::empty();
        stack.network_id = 1;
        stack.stack_network_id = 41;
        stack.count = count;
        stack.block_runtime_id = 77;
        let digest = stack.nbt_digest;
        FrozenMiningSelection {
            slot: 2,
            item: VerifiedNetworkItemStack::try_new(stack, digest).unwrap(),
        }
    }

    #[test]
    fn offhand_vessel_prediction_follows_the_hand_until_a_server_write() {
        let mut inventory = HeldPlacementInventory::default();
        let mut server = selected(1);
        let change =
            inventory.prepare_swap(&server, 32, protocol::next_legacy_request_id().unwrap());
        inventory.commit_hand(
            protocol::ItemUseHand::Offhand,
            server.clone(),
            1,
            change.clone(),
        );
        assert_eq!(inventory.selection(&server, 1), server);
        server.slot = 0;
        assert_eq!(inventory.offhand_selection(&server, 1).item, change.to);
        assert_eq!(inventory.offhand_selection(&server, 2), server);
    }

    #[test]
    fn held_placement_counts_each_admitted_repeat_and_rebases_on_server_write() {
        let server = selected(3);
        let mut inventory = HeldPlacementInventory::default();
        let first = inventory.selection(&server, 1);
        let refused = inventory.prepare_change(&first, -4);
        assert_eq!(inventory.selection(&server, 1).item.count(), 3);
        inventory.commit(server.clone(), 1, refused);
        let second = inventory.selection(&server, 1);
        assert_eq!(second.item.count(), 2);
        let change = inventory.prepare_change(&second, -6);
        assert_eq!(change.from.count(), 2);
        assert_eq!(change.to.count(), 1);
        inventory.commit(server.clone(), 1, change);
        assert_eq!(inventory.selection(&server, 1).item.count(), 1);
        assert_eq!(inventory.selection(&server, 2).item.count(), 3);
    }

    #[test]
    fn reselecting_slots_preserves_each_admitted_prediction_until_its_server_write() {
        let first = selected(3);
        let mut second = selected(5);
        second.slot = first.slot + 1;
        let mut inventory = HeldPlacementInventory::default();
        let change = inventory.prepare_change(&first, -4);
        let expected_first = change.to.clone();
        inventory.commit(first.clone(), 1, change);
        let selected_second = inventory.selection(&second, 1);
        let change = inventory.prepare_change(&selected_second, -6);
        let expected_second = change.to.clone();
        inventory.commit(second.clone(), 1, change);
        assert_eq!(inventory.selection(&first, 1).item, expected_first);
        assert_eq!(inventory.selection(&second, 1).item, expected_second);
        assert_eq!(inventory.selection(&first, 2).item, first.item);
        assert_eq!(inventory.selection(&second, 1).item, expected_second);
        let mut invalid = first.clone();
        invalid.slot = protocol::HOTBAR_SLOT_COUNT;
        assert_eq!(inventory.selection(&invalid, 1), invalid);
        let ignored = inventory.prepare_change(&invalid, -8);
        inventory.commit(invalid, 1, ignored);
        assert_eq!(inventory.selection(&second, 1).item, expected_second);
    }

    #[test]
    fn position_correction_preserves_admitted_inventory_until_slot_write_or_new_session() {
        let server = selected(3);
        let mut runtime = crate::block_use::BlockUseRuntime::default();
        runtime.synchronize((
            simulation_clock::identity::SessionGeneration::new(7),
            simulation_clock::identity::PositionAuthorityGeneration::new(0),
        ));
        let change = runtime.inventory.prepare_change(&server, -4);
        let expected = change.to.clone();
        runtime.inventory.commit(server.clone(), 1, change);
        runtime.synchronize((
            simulation_clock::identity::SessionGeneration::new(7),
            simulation_clock::identity::PositionAuthorityGeneration::new(1),
        ));
        let corrected = runtime.inventory.selection(&server, 1);
        let next = runtime.inventory.prepare_change(&corrected, -6);
        assert_eq!(next.from, expected);
        assert_eq!(next.to.count(), 1);
        assert_eq!(runtime.inventory.selection(&server, 2).item, server.item);
        runtime.inventory.commit(server.clone(), 2, next);
        runtime.synchronize((
            simulation_clock::identity::SessionGeneration::new(8),
            simulation_clock::identity::PositionAuthorityGeneration::new(0),
        ));
        assert_eq!(runtime.inventory.selection(&server, 2).item, server.item);
    }

    #[test]
    fn last_placement_empties_the_selected_stack_until_correction() {
        let server = selected(1);
        let mut inventory = HeldPlacementInventory::default();
        let change = inventory.prepare_change(&server, -4);
        assert!(change.to.is_empty());
        inventory.commit(server.clone(), 1, change);
        assert!(inventory.selection(&server, 1).item.is_empty());
        assert!(!inventory.selection(&server, 2).item.is_empty());
    }
    #[test]
    fn placement_press_uses_remaining_stack_for_one_air_fallback() {
        let server = selected(3);
        let mut inventory = HeldPlacementInventory::default();
        let mut air = crate::item_use::ItemUseRuntime::default();
        let id = protocol::next_legacy_request_id().unwrap();
        let change = inventory.prepare_change(&server, id);
        inventory.commit(server.clone(), 1, change);
        let selection = inventory.predicted_selection(&server, 1).unwrap();
        assert_eq!(selection.item.count(), 2);
        assert!(inventory.predicted_selection(&server, 2).is_none());
        let mut frame = crate::item_use::UseFrame {
            main_miss: None,
            hand: protocol::ItemUseHand::Mainhand,
            riptide_facing: Default::default(),
            riptide: None,
            tick: 1,
            now_millis: 1_000,
            position: [0.5, 65.62, 0.5],
            held: true,
            selection: Some(selection),
            air_use: None,
            ready: false,
            creative: false,
            inventory_revision: Some(1),
            charge_projectile: None,
            press_consumed: false,
            target_takes_use: false,
        };
        air.observe_press(true);
        let outcome = air.step(&frame);
        assert_eq!(outcome.packets.len(), 1);
        let packet = protocol::test_support::transactions::observe_transaction(&outcome.packets[0])
            .expect("air fallback");
        assert_eq!(packet.legacy_request_id, 0);
        let transaction = packet.item_use().expect("item use");
        assert_eq!(transaction.item.count, 2);
        assert!(packet.actions.is_empty());
        for tick in 2..=20 {
            frame.tick = tick;
            frame.now_millis += 50;
            assert!(air.step(&frame).packets.is_empty());
        }
        let repeated = inventory.predicted_selection(&server, 1).unwrap();
        let change =
            inventory.prepare_change(&repeated, protocol::next_legacy_request_id().unwrap());
        assert!(
            change.legacy_request_id < id
                && protocol::is_legacy_request_id(change.legacy_request_id)
        );
        assert_eq!(change.from.count(), 2);
        assert_eq!(change.to.count(), 1);
    }

    #[test]
    fn placing_the_last_block_has_no_air_fallback() {
        let server = selected(1);
        let mut inventory = HeldPlacementInventory::default();
        let mut air = crate::item_use::ItemUseRuntime::default();
        let id = protocol::next_legacy_request_id().unwrap();
        let change = inventory.prepare_change(&server, id);
        inventory.commit(server.clone(), 1, change);
        air.observe_press(true);
        let outcome = air.step(&crate::item_use::UseFrame {
            main_miss: None,
            hand: protocol::ItemUseHand::Mainhand,
            riptide_facing: Default::default(),
            riptide: None,
            tick: 1,
            now_millis: 1_000,
            position: [0.5, 65.62, 0.5],
            held: true,
            selection: inventory.predicted_selection(&server, 1),
            air_use: None,
            ready: false,
            creative: false,
            inventory_revision: Some(1),
            charge_projectile: None,
            press_consumed: false,
            target_takes_use: false,
        });
        assert!(outcome.packets.is_empty());
        assert!(protocol::next_legacy_request_id().unwrap() < id);
    }
}

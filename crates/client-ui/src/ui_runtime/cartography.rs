//! The open cartography table's map-name text box: prefills the map's custom
//! name when a different map is placed or the inputs select another operation,
//! and keeps edits until then.

use std::sync::Arc;

use inventory::{CartographyMode, inventory_ledger::InventoryTarget};
use protocol::{NetworkItemStack, WindowKind};

use super::UiRuntime;

/// The map and resolved name last used to prefill the editable field.
#[derive(Clone, Debug)]
pub struct CartographyNameState {
    target: CartographyTargetIdentity,
    /// Invalidates name resolution when the response source changes, without changing identity.
    stated_name: Option<Arc<str>>,
    prefilled: String,
}

/// Cheap target facts that change when a different map is placed.
#[derive(Clone, Debug, PartialEq, Eq)]
struct CartographyTargetIdentity {
    slot: u8,
    network_id: i32,
    stack_network_id: i32,
    metadata: u32,
    nbt_digest: [u8; 32],
}

impl UiRuntime {
    /// The result the table shows and a take moves, under the name in the box.
    pub(super) fn cartography_output(
        &self,
        player_runtime: &player_state::PlayerState,
    ) -> Option<NetworkItemStack> {
        player_runtime
            .inventory
            .predicted_cartography_output(&self.screen_state().cartography_name)
    }

    /// The map the name box starts from and its custom name: the first input map with one,
    /// else the first map. A retained server correction replaces the name in the item data.
    fn cartography_named_map<'a>(
        &self,
        player_runtime: &'a player_state::PlayerState,
    ) -> Option<(u8, &'a NetworkItemStack, Arc<str>)> {
        let ledger = self.inventory_ledger(player_runtime);
        let mut first = None;
        for slot in player_runtime.inventory.cartography_map_slots() {
            let target = InventoryTarget::Craft(slot);
            let Some(stack) = ledger.target_stack(target).filter(|stack| stack.count > 0) else {
                continue;
            };
            let name = ledger
                .presented_target_overlay(target)
                .and_then(|overlay| overlay.custom_name.clone())
                .or_else(|| protocol::item_custom_name(&stack.extra_data))
                .unwrap_or_default();
            if !name.is_empty() {
                return Some((slot, stack, name));
            }
            first = first.or(Some((slot, stack, name)));
        }
        first
    }

    /// Prefills the name box with the map's custom name whenever a different map is placed or
    /// the operation changes, as the native cartography table does, and clears it when the
    /// inputs name no map. Whether anything changed.
    pub fn sync_cartography_name(&mut self, player_runtime: &player_state::PlayerState) -> bool {
        let ledger = self.inventory_ledger(player_runtime);
        if ledger.window_kind() != Some(WindowKind::Cartography) {
            return false;
        }
        let plan = player_runtime.inventory.cartography_plan();
        let mode = plan
            .as_ref()
            .map_or(CartographyMode::None, |plan| plan.mode);
        let mode_changed = self.screen_state().cartography_mode != mode;
        // Inputs without a result have nothing to name.
        let map = plan.and_then(|_| self.cartography_named_map(player_runtime));
        let Some((slot, stack, name)) = map else {
            if !mode_changed && self.screen_state().cartography_target.is_none() {
                return false;
            }
            let state = self.screen_state_mut();
            state.cartography_mode = mode;
            state.cartography_target = None;
            state.cartography_name.clear();
            return true;
        };
        let target = InventoryTarget::Craft(slot);
        let identity = CartographyTargetIdentity {
            slot,
            network_id: stack.network_id,
            stack_network_id: stack.stack_network_id,
            metadata: stack.metadata,
            nbt_digest: stack.nbt_digest,
        };
        let stated_name = ledger
            .presented_target_overlay(target)
            .and_then(|overlay| overlay.custom_name.clone());
        let state = self.screen_state();
        let previous = state.cartography_target.as_ref();
        let same_source = previous.is_some_and(|previous| previous.stated_name == stated_name);
        let same_facts =
            same_source && previous.is_some_and(|previous| previous.target == identity);
        if same_facts && !mode_changed {
            return false;
        }
        let untouched =
            previous.is_some_and(|previous| state.cartography_name == previous.prefilled);
        let changed_target_name =
            !same_facts && previous.is_some_and(|previous| previous.prefilled != *name);
        let same_target = previous.is_some_and(|previous| {
            previous.target.slot == identity.slot
                && previous.target.network_id == identity.network_id
                && previous.target.metadata == identity.metadata
                && (previous.target.stack_network_id == identity.stack_network_id
                    || ledger.target_retains_stack_id(target, previous.target.stack_network_id))
        });
        let state = self.screen_state_mut();
        state.cartography_mode = mode;
        state.cartography_target = Some(CartographyNameState {
            target: identity,
            stated_name,
            prefilled: name.to_string(),
        });
        if mode_changed || !same_target || untouched || changed_target_name {
            state.cartography_name = name.to_string();
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use protocol::{
        ContainerIdentity, ContainerOpenEvent, InventoryAuthority, InventoryEvent,
        InventorySlotEvent, ItemRegistryEntry, ItemRegistryEvent, ItemRegistryVersion,
        NetworkItemStack, SlotIdentity, WINDOW_TYPE_CARTOGRAPHY,
    };
    use sha2::{Digest, Sha256};

    use super::*;

    fn entry(identifier: &str, network_id: i32) -> ItemRegistryEntry {
        ItemRegistryEntry {
            identifier: Arc::from(identifier),
            network_id,
            component_based: false,
            version: ItemRegistryVersion::None,
            components: None,
            component_digest: [0; 32],
            negotiated_max_stack_size: None,
            canonical_empty_component_data: true,
            item_tags: Arc::from([]),
        }
    }

    fn place(
        runtime: &mut UiRuntime,
        player: &mut player_state::PlayerState,
        slot: u8,
        stack: NetworkItemStack,
    ) {
        runtime
            .inventory_ledger_mut(player)
            .apply(&InventoryEvent::Slot(InventorySlotEvent {
                identity: SlotIdentity {
                    container: ContainerIdentity {
                        window_id: Some(protocol::UI_INVENTORY_WINDOW_ID),
                        slot_type: protocol::ui_slot_container_name(slot),
                        dynamic_id: None,
                    },
                    slot: u16::from(slot),
                },
                stack,
                storage_item: None,
            }));
    }

    fn named_map(stack_id: i32, name: &str) -> NetworkItemStack {
        let extra = protocol::edit_item_extra(
            &[],
            &protocol::ItemNbtEdit {
                custom_name: Some(Some(name.to_owned())),
                ..Default::default()
            },
        )
        .unwrap();
        NetworkItemStack {
            network_id: 10,
            stack_network_id: stack_id,
            count: 1,
            nbt_digest: Sha256::digest(&extra).into(),
            extra_data: extra,
            ..NetworkItemStack::empty()
        }
    }

    fn registry() -> ItemRegistryEvent {
        ItemRegistryEvent {
            entries: Arc::from([
                entry("minecraft:filled_map", 10),
                entry("minecraft:paper", 11),
                entry("minecraft:empty_map", 12),
            ]),
        }
    }

    fn cartography_runtime() -> (UiRuntime, player_state::PlayerState) {
        let mut player = player_state::PlayerState::new(1);
        let mut runtime = UiRuntime::new(1);
        let ledger = runtime.inventory_ledger_mut(&mut player);
        ledger.apply(&InventoryEvent::Authority(InventoryAuthority::Server));
        ledger.apply_registry(&registry());
        ledger.apply(&InventoryEvent::Open(ContainerOpenEvent {
            container: ContainerIdentity::window(5),
            window_type: WINDOW_TYPE_CARTOGRAPHY,
            position: [0, 64, 0],
            runtime_entity_id: -1,
        }));
        (runtime, player)
    }

    /// Commits a catalog holding only `recipe`.
    fn advertise(
        runtime: &mut UiRuntime,
        player: &mut player_state::PlayerState,
        recipe: protocol::CartographyMultiRecipe,
    ) {
        let update =
            protocol::test_support::recipes::multi_recipe_update(recipe.uuid().as_u128(), 2866);
        runtime
            .enqueue_inventory_event(player, 1, 1, InventoryEvent::Recipes(update))
            .unwrap();
        runtime.synchronize_crafting_frontier(player, 1, Some((1, 0, Some(1))));
        runtime.drain_pending_inventory(player);
    }

    #[test]
    fn map_name_prefills_and_keeps_typed_text_until_the_map_changes() {
        let (mut runtime, mut player) = cartography_runtime();
        place(&mut runtime, &mut player, 12, named_map(30, "Old"));
        assert!(runtime.sync_cartography_name(&player));
        assert_eq!(runtime.screen_state().cartography_name, "Old");

        runtime.screen_state_mut().cartography_focused = true;
        runtime.screen_state_mut().type_text(" New");
        assert_eq!(runtime.screen_state().cartography_name, "Old New");
        assert!(!runtime.sync_cartography_name(&player));
        assert_eq!(runtime.screen_state().cartography_name, "Old New");

        place(&mut runtime, &mut player, 12, named_map(31, "Other"));
        assert!(runtime.sync_cartography_name(&player));
        assert_eq!(runtime.screen_state().cartography_name, "Other");

        place(&mut runtime, &mut player, 12, NetworkItemStack::empty());
        assert!(runtime.sync_cartography_name(&player));
        assert!(runtime.screen_state().cartography_name.is_empty());
        assert!(runtime.screen_state().cartography_target.is_none());
    }

    /// The native table starts the name over whenever its inputs select another operation.
    #[test]
    fn another_operation_drops_typed_text_and_restores_the_map_name() {
        let (mut runtime, mut player) = cartography_runtime();
        advertise(
            &mut runtime,
            &mut player,
            protocol::CartographyMultiRecipe::Extend,
        );
        place(&mut runtime, &mut player, 12, named_map(30, "Old"));
        assert!(runtime.sync_cartography_name(&player));

        let paper = NetworkItemStack {
            network_id: 11,
            stack_network_id: 40,
            count: 1,
            ..NetworkItemStack::empty()
        };
        for (additional, mode, name) in [
            (paper, CartographyMode::Extend, "Old"),
            (NetworkItemStack::empty(), CartographyMode::Rename, "Old"),
            (named_map(41, "Second"), CartographyMode::None, ""),
            (NetworkItemStack::empty(), CartographyMode::Rename, "Old"),
        ] {
            runtime.screen_state_mut().cartography_focused = true;
            runtime.screen_state_mut().type_text(" New");
            assert!(!runtime.sync_cartography_name(&player), "{mode:?}");
            assert!(runtime.screen_state().cartography_name.ends_with(" New"));

            place(&mut runtime, &mut player, 13, additional);
            assert_eq!(player.inventory.cartography_mode(), mode);
            assert!(runtime.sync_cartography_name(&player), "{mode:?}");
            assert_eq!(runtime.screen_state().cartography_name, name, "{mode:?}");
        }
    }

    /// A copy starts from the first input map with a custom name, filled or empty.
    #[test]
    fn copying_prefills_from_the_first_named_map() {
        let empty_map = |stack_id, name| NetworkItemStack {
            network_id: 12,
            ..named_map(stack_id, name)
        };
        for (first, second, name) in [
            (named_map(30, ""), empty_map(31, "Blank"), "Blank"),
            (empty_map(30, "Blank"), named_map(31, "Old"), "Blank"),
            (empty_map(30, ""), named_map(31, "Old"), "Old"),
            (named_map(30, "Old"), empty_map(31, "Blank"), "Old"),
        ] {
            let (mut runtime, mut player) = cartography_runtime();
            advertise(
                &mut runtime,
                &mut player,
                protocol::CartographyMultiRecipe::Clone,
            );
            place(&mut runtime, &mut player, 12, first);
            place(&mut runtime, &mut player, 13, second);
            assert_eq!(player.inventory.cartography_mode(), CartographyMode::Clone);
            assert!(runtime.sync_cartography_name(&player));
            assert_eq!(runtime.screen_state().cartography_name, name);
        }
    }

    /// The hovered cell and the take agree on one stack. A take that leaves the same operation
    /// keeps the typed name for the next one, as the native table does.
    #[test]
    fn hover_and_take_share_the_result_and_a_remaining_stack_keeps_the_name() {
        let (mut runtime, mut player) = cartography_runtime();
        let maps = NetworkItemStack {
            count: 2,
            ..named_map(30, "Old")
        };
        place(&mut runtime, &mut player, 12, maps);
        assert!(runtime.sync_cartography_name(&player));
        runtime.screen_state_mut().cartography_focused = true;
        runtime.screen_state_mut().type_text(" New");
        let hovered = take_hovered_output(&mut runtime, &mut player);
        assert_eq!(
            protocol::item_custom_name(&hovered.extra_data).as_deref(),
            Some("Old New")
        );
        let ledger = runtime.inventory_ledger(&player);
        let left = ledger.target_stack(InventoryTarget::Craft(12)).unwrap();
        assert_eq!(left.count, 1);
        runtime.sync_cartography_name(&player);
        assert_eq!(runtime.screen_state().cartography_name, "Old New");
    }

    /// A stated result takes the box's name, so a cleared name stays cleared when the server
    /// accepts the take without resending the item.
    #[test]
    fn clearing_a_server_stated_name_survives_the_accept() {
        use protocol::{
            ItemStackResponseEvent, StackResponse, StackResponseContainer, StackResponseSlot,
            StackResponseStatus,
        };

        let (mut runtime, mut player) = cartography_runtime();
        place(&mut runtime, &mut player, 12, named_map(30, "Old"));
        assert!(runtime.sync_cartography_name(&player));
        let stated = NetworkItemStack {
            metadata: 1,
            ..named_map(70, "Old")
        };
        place(
            &mut runtime,
            &mut player,
            protocol::CREATED_OUTPUT_SLOT,
            stated,
        );
        runtime.screen_state_mut().cartography_name.clear();
        let taken = take_hovered_output(&mut runtime, &mut player);
        assert_eq!(taken.metadata, 1, "the server's stack, not the prediction");

        let ledger = runtime.inventory_ledger_mut(&mut player);
        let request_id = ledger.pending_request_id().unwrap();
        let input = protocol::ui_slot_container_name(12).unwrap();
        let containers = [
            (input, 12, 0, 0),
            (protocol::CONTAINER_NAME_CURSOR, 0, 1, 90),
        ]
        .map(
            |(slot_type, slot, count, item_stack_id)| StackResponseContainer {
                container: ContainerIdentity {
                    window_id: None,
                    slot_type: Some(slot_type),
                    dynamic_id: None,
                },
                slots: Arc::from([StackResponseSlot {
                    slot,
                    hotbar_slot: slot,
                    count,
                    item_stack_id,
                    custom_name: Arc::from(""),
                    filtered_custom_name: Arc::from(""),
                    durability_correction: 0,
                }]),
            },
        );
        ledger.apply(&InventoryEvent::Response(ItemStackResponseEvent {
            responses: Arc::from([StackResponse {
                status: StackResponseStatus::Accepted,
                request_id,
                containers: Arc::from(containers),
            }]),
        }));
        let cursor = ledger.cursor_stack().unwrap();
        assert_eq!(cursor.stack_network_id, 90);
        assert_eq!(protocol::item_custom_name(&cursor.extra_data), None);
    }

    /// A stated result needs no local operation, and the empty box keeps its name.
    #[test]
    fn a_server_stated_result_is_takeable_without_a_local_operation() {
        let (mut runtime, mut player) = cartography_runtime();
        place(&mut runtime, &mut player, 12, named_map(30, "Old"));
        place(&mut runtime, &mut player, 13, named_map(31, "Second"));
        runtime.sync_cartography_name(&player);
        assert!(player.inventory.cartography_plan().is_none());
        let stated = named_map(70, "Stated");
        place(
            &mut runtime,
            &mut player,
            protocol::CREATED_OUTPUT_SLOT,
            stated.clone(),
        );
        assert_eq!(take_hovered_output(&mut runtime, &mut player), stated);
    }

    /// Hovers the output cell, clicks it and checks the cursor received the hovered stack.
    fn take_hovered_output(
        runtime: &mut UiRuntime,
        player: &mut player_state::PlayerState,
    ) -> NetworkItemStack {
        use crate::ui_runtime::{
            inventory_drag::PointerAction, presentation::publish::hovered_stack,
        };
        use ui_screens::container_actions::InventoryCellHit;

        runtime.screen_state_mut().hover = Some(InventoryCellHit::CraftOutput);
        let (hovered, name) = hovered_stack(player, runtime).unwrap();
        assert_eq!(name, None);
        runtime
            .try_pointer_action(player, PointerAction::Click(InventoryCellHit::CraftOutput))
            .unwrap();
        let taken = runtime.inventory_ledger(player).cursor_stack().unwrap();
        assert_eq!(
            (taken.network_id, taken.count, &taken.extra_data),
            (hovered.network_id, hovered.count, &hovered.extra_data)
        );
        hovered
    }

    #[test]
    fn closing_the_inventory_reports_the_released_name_box() {
        let player = player_state::PlayerState::new(1);
        let mut runtime = UiRuntime::new(1);
        runtime.observe_inventory_window(&player);
        assert!(!runtime.observe_inventory_window(&player));
        runtime.screen_state_mut().cartography_focused = true;
        assert!(runtime.observe_inventory_window(&player));
        assert!(!runtime.screen_state().cartography_focused);
    }

    #[test]
    fn presentation_capture_syncs_the_cartography_name() {
        use crate::ui_runtime::presentation::{
            UiPresentationRuntime,
            publish::{capture_hud_frame, item_icons::ItemIconFrames},
        };

        let (mut runtime, mut player) = cartography_runtime();
        place(&mut runtime, &mut player, 12, named_map(30, "Old"));
        let mut presentation =
            UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap();
        let capture = capture_hud_frame(
            &player,
            &mut runtime,
            &mut presentation,
            None,
            true,
            0,
            ItemIconFrames::default(),
        );
        assert!(capture.runtime_changed);
        assert_eq!(runtime.screen_state().cartography_name, "Old");
    }

    /// An unnamed result labels the empty name box with its own item name.
    #[test]
    fn capture_resolves_the_results_item_name() {
        use crate::ui_runtime::presentation::{
            UiPresentationRuntime,
            publish::{capture_hud_frame, item_icons::ItemIconFrames},
        };

        let (mut runtime, mut player) = cartography_runtime();
        let map = NetworkItemStack {
            network_id: 10,
            stack_network_id: 30,
            count: 1,
            ..NetworkItemStack::empty()
        };
        runtime.session.inventory_open = true;
        place(&mut runtime, &mut player, 12, map);
        let mut stream = chunk_pipeline::WorldStream::new(protocol::WorldBootstrap {
            local_player_unique_id: 1,
            local_player_runtime_id: 1,
            dimension: 0,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: 0,
            block_network_ids_are_hashes: false,
        });
        assert!(stream.seed_item_registry(registry()));
        let mut presentation =
            UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap();
        capture_hud_frame(
            &player,
            &mut runtime,
            &mut presentation,
            Some(stream.authority().inventory_ui()),
            true,
            0,
            ItemIconFrames::default(),
        );
        let output = presentation.hud_frame().window_icons.recipe_output.as_ref();
        assert_eq!(output.unwrap().default_name.as_deref(), Some("Filled Map"));
        assert!(runtime.screen_state().cartography_name.is_empty());
    }
}

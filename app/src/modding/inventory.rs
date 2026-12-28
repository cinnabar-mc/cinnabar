//! Committed inventory requests use the player's hotbar and screen input paths.

use bevy::prelude::*;
use client_interaction::item_use::ItemUseRuntime;
use client_shell::ui_resources::UiRuntimeResource;
use inventory::inventory_ledger::InventoryGestureError;
use mod_host::InventoryRequest;

use super::ModRuntime;
use session_world::ClientWorld;

const _: () = assert!(mod_api::HOTBAR_SLOT_COUNT == protocol::HOTBAR_SLOT_COUNT);

pub(super) fn apply_inventory_requests(
    extension: Option<ResMut<ModRuntime>>,
    mut player_runtime: ResMut<client_state::PlayerRuntime>,
    mut item_use: ResMut<ItemUseRuntime>,
    mut ui: ResMut<UiRuntimeResource>,
    world: Option<Res<ClientWorld>>,
) {
    let Some(mut extension) = extension else {
        return;
    };
    let scope = world
        .as_ref()
        .and_then(|world| world.stream())
        .map(|stream| {
            (
                stream.authority().actor_session_id(),
                stream.current_dimension(),
            )
        });
    for index in 0..extension.hosts.host_count() {
        for request in extension.hosts.host_mut(index).take_inventory_requests() {
            let result =
                apply_request(&request, scope, &mut player_runtime, &mut ui, &mut item_use);
            if let Err(error) = result {
                debug!(?request, ?error, "mod inventory request refused");
            }
        }
    }
}

/// Resolves a committed request against the same actor-session namespace the guest observed.
fn apply_request(
    request: &InventoryRequest,
    scope: Option<(u64, i32)>,
    player: &mut player_state::PlayerState,
    ui: &mut client_ui::ui_runtime::UiRuntime,
    item_use: &mut ItemUseRuntime,
) -> Result<(), InventoryGestureError> {
    match request {
        InventoryRequest::SelectHotbar {
            session,
            dimension,
            slot,
        } => {
            if scope != Some((*session, *dimension)) {
                return Err(InventoryGestureError::AuthorityUnavailable);
            }
            crate::hotbar::ordered::select_slot(player, item_use, *slot);
            return Ok(());
        }
        InventoryRequest::SwapOffhand { session, slot } => {
            if Some(*session) != scope.map(|(session, _)| session) {
                return Err(InventoryGestureError::AuthorityUnavailable);
            }
            ui.mod_swap_offhand(player, *slot)
        }
        InventoryRequest::CreativeTake {
            identifier,
            aux,
            count,
        } => ui.mod_creative_take(player, identifier, *aux, *count),
        InventoryRequest::FillRecipe { network_id } => ui.mod_fill_recipe(player, *network_id),
    }
    .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::{ContainerIdentity, InventoryContentEvent, InventoryEvent, NetworkItemStack};
    use std::sync::Arc;

    /// Player inventory generation deliberately differs from the actor-session identity.
    fn player() -> player_state::PlayerState {
        let mut player = player_state::PlayerState::new(91);
        let ledger = player.inventory.ledger_mut();
        ledger.apply(&InventoryEvent::Authority(
            protocol::InventoryAuthority::Server,
        ));
        ledger.apply_registry(&protocol::ItemRegistryEvent {
            entries: Arc::from([protocol::ItemRegistryEntry {
                identifier: Arc::from(assets::facts::TOTEM_IDENTIFIER),
                network_id: 6,
                component_based: false,
                version: protocol::ItemRegistryVersion::None,
                components: None,
                component_digest: [0; 32],
                negotiated_max_stack_size: None,
                canonical_empty_component_data: true,
                item_tags: Arc::from([]),
            }]),
        });
        let mut slots =
            vec![NetworkItemStack::default(); usize::from(protocol::PLAYER_INVENTORY_SLOTS)];
        slots[20] = NetworkItemStack {
            network_id: 6,
            count: 1,
            stack_network_id: 100,
            ..Default::default()
        };
        ledger.apply(&InventoryEvent::Content(InventoryContentEvent {
            container: ContainerIdentity::window(0),
            slots: Arc::from(slots),
            storage_item: NetworkItemStack::default(),
        }));
        ledger.apply(&InventoryEvent::Content(InventoryContentEvent {
            container: ContainerIdentity::window(protocol::OFFHAND_WINDOW_ID),
            slots: Arc::from([NetworkItemStack::default()]),
            storage_item: NetworkItemStack::default(),
        }));
        player
    }

    #[test]
    fn offhand_requests_use_actor_sessions_and_refuse_stale_or_disconnected_requests() {
        use inventory::inventory_ledger::InventoryTarget;
        let request = InventoryRequest::SwapOffhand {
            session: 7,
            slot: 20,
        };
        let mut player = player();
        let mut ui = client_ui::ui_runtime::UiRuntime::new(1);
        let mut item_use = ItemUseRuntime::default();
        for actor_session in [None, Some(8), Some(player.facts.session_id())] {
            assert_eq!(
                apply_request(
                    &request,
                    actor_session.map(|id| (id, 0)),
                    &mut player,
                    &mut ui,
                    &mut item_use
                ),
                Err(InventoryGestureError::AuthorityUnavailable)
            );
            assert_eq!(player.inventory.ledger().pending_request_count(), 0);
        }
        apply_request(&request, Some((7, 0)), &mut player, &mut ui, &mut item_use).unwrap();
        let ledger = player.inventory.ledger();
        assert!(ledger.displayed_stack(20).is_none());
        assert_eq!(
            ledger
                .target_stack(InventoryTarget::Offhand)
                .unwrap()
                .network_id,
            6
        );
        assert_eq!(ledger.pending_request_count(), 1);
    }

    #[test]
    fn hotbar_selection_requires_the_observed_world_and_only_queues_changes() {
        let mut player = player();
        player.inventory.set_local_selected_slot(2);
        let mut ui = client_ui::ui_runtime::UiRuntime::new(1);
        let mut item_use = ItemUseRuntime::default();
        let request = |slot| InventoryRequest::SelectHotbar {
            session: 7,
            dimension: 1,
            slot,
        };
        for scope in [None, Some((8, 1)), Some((7, 0))] {
            assert_eq!(
                apply_request(&request(8), scope, &mut player, &mut ui, &mut item_use),
                Err(InventoryGestureError::AuthorityUnavailable)
            );
        }
        let scope = Some((7, 1));
        apply_request(&request(2), scope, &mut player, &mut ui, &mut item_use).unwrap();
        assert_eq!(player.inventory.pending_hotbar_selection(), None);
        apply_request(&request(8), scope, &mut player, &mut ui, &mut item_use).unwrap();
        assert_eq!(player.selected_hotbar_slot(), Some(8));
        assert_eq!(player.inventory.pending_hotbar_selection(), Some(8));
    }
}

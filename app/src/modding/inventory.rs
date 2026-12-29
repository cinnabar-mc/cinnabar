//! Committed inventory requests use the player's hotbar and screen input paths.

use bevy::prelude::*;
use client_interaction::{item_use::ItemUseRuntime, movement::MovementTicker};
use client_shell::ui_resources::UiRuntimeResource;
use inventory::inventory_ledger::InventoryGestureError;
use mod_host::InventoryRequest;

use super::ModRuntime;
use session_world::ClientWorld;

const _: () = assert!(mod_api::HOTBAR_SLOT_COUNT == protocol::HOTBAR_SLOT_COUNT);

/// The latest selection waiting for older movement or an item release to enter the outbound queue.
#[derive(Resource, Default)]
pub(crate) struct DeferredSelection(Option<Selection>);

impl session_scope::SessionScoped for DeferredSelection {
    fn next_session(&mut self) -> Self {
        Self::default()
    }
}

/// A physical slot chosen in one observed world.
struct Selection {
    /// The guest that asked. Losing it or its grant discards the selection.
    owner: u64,
    scope: (u64, i32),
    slot: u8,
    /// The slot it was chosen over. A newer choice by the player or server wins.
    replaces: Option<u8>,
    choice_revision: u64,
}

impl DeferredSelection {
    /// New hand actions must not capture the old slot while a choice is waiting.
    pub(crate) fn pending(&self) -> bool {
        self.0.is_some()
    }

    /// Discards a selection whose guest was unloaded, stopped, restarted or lost its grant.
    fn retain_owner(&mut self, mut owners: impl Iterator<Item = u64>) {
        if let Some(selection) = &self.0
            && !owners.any(|owner| owner == selection.owner)
        {
            self.0 = None;
        }
    }

    /// Observe a choice without marking the player, item use or UI as changed.
    fn stage(
        &mut self,
        owner: u64,
        observed: (u64, i32),
        slot: u8,
        scope: Option<(u64, i32)>,
        player: &player_state::PlayerState,
    ) -> Result<(), InventoryGestureError> {
        if scope != Some(observed) {
            return Err(InventoryGestureError::AuthorityUnavailable);
        }
        self.0 = Some(Selection {
            owner,
            scope: observed,
            slot,
            replaces: player.selected_hotbar_slot(),
            choice_revision: player.inventory.hotbar_choice_revision(),
        });
        Ok(())
    }

    /// Discard superseded choices before deciding whether later hand actions must wait.
    fn take_ready(
        &mut self,
        scope: Option<(u64, i32)>,
        player: &player_state::PlayerState,
        item_use: &ItemUseRuntime,
        movement: &MovementTicker,
    ) -> Option<u8> {
        let selection = self.0.as_ref()?;
        if scope != Some(selection.scope)
            || player.selected_hotbar_slot() != selection.replaces
            || player.inventory.hotbar_choice_revision() != selection.choice_revision
            || selection.replaces.unwrap_or(0) == selection.slot
        {
            self.0 = None;
            return None;
        }
        // A hand edge can flush the equipment packet immediately. Keep it behind every
        // older tick, including one that could not enter the outbound queue last frame.
        if movement.newest_unsent_sample().is_some()
            || crate::ordered_interactions::release_pending(item_use, movement)
        {
            return None;
        }
        self.0.take().map(|selection| selection.slot)
    }

    /// Keep Bevy's player change tick intact until an actual slot change is ready.
    fn settle_tracked(
        &mut self,
        scope: Option<(u64, i32)>,
        player: &mut ResMut<client_state::PlayerRuntime>,
        item_use: &mut ResMut<ItemUseRuntime>,
        movement: &MovementTicker,
    ) {
        if let Some(slot) = self.take_ready(scope, player, item_use, movement) {
            crate::hotbar::ordered::select_slot(player, item_use, slot);
        }
    }

    #[cfg(test)]
    fn settle(
        &mut self,
        scope: Option<(u64, i32)>,
        player: &mut player_state::PlayerState,
        item_use: &mut ItemUseRuntime,
        movement: &MovementTicker,
    ) {
        if let Some(slot) = self.take_ready(scope, player, item_use, movement) {
            crate::hotbar::ordered::select_slot(player, item_use, slot);
        }
    }
}

/// The actor session and dimension mod observations name.
fn observed_scope(world: Option<&ClientWorld>) -> Option<(u64, i32)> {
    let stream = world?.stream()?;
    Some((
        stream.authority().actor_session_id(),
        stream.current_dimension(),
    ))
}

/// Applies a waiting selection before later edges. Returns whether they still have to wait.
pub(crate) fn drain_deferred_selection(world: &mut World, still_current: bool) -> bool {
    let Some(mut deferred) = world.get_resource_mut::<DeferredSelection>() else {
        return false;
    };
    if deferred.0.is_none() {
        return false;
    }
    if !still_current {
        deferred.0 = None;
        return false;
    }
    crate::ordered_interactions::run_cached(world, settle_deferred_selection, ())
        .expect("deferred selection resources")
}

fn settle_deferred_selection(
    mut deferred: ResMut<DeferredSelection>,
    mut player: ResMut<client_state::PlayerRuntime>,
    mut item_use: ResMut<ItemUseRuntime>,
    movement: Res<MovementTicker>,
    world: Option<Res<ClientWorld>>,
) -> bool {
    let scope = observed_scope(world.as_deref());
    deferred.settle_tracked(scope, &mut player, &mut item_use, &movement);
    deferred.0.is_some()
}

pub(crate) fn apply_inventory_requests(
    extension: Option<ResMut<ModRuntime>>,
    mut player_runtime: ResMut<client_state::PlayerRuntime>,
    mut item_use: ResMut<ItemUseRuntime>,
    movement: Res<MovementTicker>,
    mut deferred: ResMut<DeferredSelection>,
    mut ui: ResMut<UiRuntimeResource>,
    world: Option<Res<ClientWorld>>,
    focus: Res<client_state::ScreenFocus>,
    windows: Query<&Window, With<bevy::window::PrimaryWindow>>,
) {
    let scope = observed_scope(world.as_deref());
    let active = crate::ordered_interactions::gameplay_owns_input(
        windows.single().is_ok_and(|window| window.focused),
        &focus,
        &player_runtime,
        world.as_deref(),
    );
    if !active {
        deferred.0 = None;
    } else if deferred.0.is_some() {
        // Keep the carried choice staged even if its release cleared at the end of
        // the last frame. A new request below can replace it, and the interaction
        // drain checks newer player choices before applying what remains.
        let running = extension.as_deref().filter(|runtime| !runtime.suspended);
        deferred.retain_owner(running.into_iter().flat_map(|runtime| {
            (0..runtime.hosts.host_count())
                .filter_map(|index| runtime.hosts.host(index).inventory_owner())
        }));
    }
    let Some(mut extension) = extension else {
        return;
    };
    for index in 0..extension.hosts.host_count() {
        let host = extension.hosts.host_mut(index);
        let requests = host.take_inventory_requests();
        let Some(owner) = host.inventory_owner() else {
            continue;
        };
        for request in requests {
            if !active && matches!(request, InventoryRequest::SelectHotbar { .. }) {
                continue;
            }
            let result = apply_request(
                (owner, &request),
                scope,
                &mut player_runtime,
                &mut ui,
                &mut item_use,
                &movement,
                &mut deferred,
            );
            if let Err(error) = result {
                debug!(?request, ?error, "mod inventory request refused");
            }
        }
    }
}

/// Resolves a committed request against the same actor-session namespace the guest observed.
fn apply_request(
    (owner, request): (u64, &InventoryRequest),
    scope: Option<(u64, i32)>,
    player: &mut ResMut<client_state::PlayerRuntime>,
    ui: &mut ResMut<UiRuntimeResource>,
    item_use: &mut ResMut<ItemUseRuntime>,
    movement: &MovementTicker,
    deferred: &mut DeferredSelection,
) -> Result<(), InventoryGestureError> {
    match request {
        InventoryRequest::SelectHotbar {
            session,
            dimension,
            slot,
        } => {
            deferred.stage(owner, (*session, *dimension), *slot, scope, player)?;
            deferred.settle_tracked(scope, player, item_use, movement);
            return Ok(());
        }
        InventoryRequest::SwapOffhand { session, slot } => {
            swap_offhand(*session, *slot, scope, player, ui)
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

fn swap_offhand(
    session: u64,
    slot: u8,
    scope: Option<(u64, i32)>,
    player: &mut player_state::PlayerState,
    ui: &mut client_ui::ui_runtime::UiRuntime,
) -> Result<i32, InventoryGestureError> {
    if Some(session) != scope.map(|(session, _)| session) {
        return Err(InventoryGestureError::AuthorityUnavailable);
    }
    ui.mod_swap_offhand(player, slot)
}

/// Keeps a selection's owner live across the scheduled inventory pass.
#[cfg(test)]
pub(crate) fn inventory_guest() -> ModRuntime {
    let guest = br#"(component
        (core module $m (func (export "init")) (func (export "frame")))
        (core instance $i (instantiate $m))
        (func (export "init") (canon lift (core func $i "init")))
        (func (export "frame") (canon lift (core func $i "frame"))))"#;
    let dir = tempfile::tempdir().unwrap();
    let host = mod_host::ModHost::load_snapshot_with_grants(
        &dir.path().join("selection.wat"),
        guest,
        mod_host::ModGrants {
            inventory: true,
            ..Default::default()
        },
    )
    .unwrap();
    ModRuntime::new(host, super::registration::HostMetadata::environment(0))
}

/// Applies one committed selection for the current world through the production request path.
#[cfg(test)]
pub(crate) fn apply_selection(
    In(slot): In<u8>,
    runtime: Option<Res<ModRuntime>>,
    mut player: ResMut<client_state::PlayerRuntime>,
    mut item_use: ResMut<ItemUseRuntime>,
    movement: Res<MovementTicker>,
    mut deferred: ResMut<DeferredSelection>,
    mut ui: ResMut<UiRuntimeResource>,
    world: Res<ClientWorld>,
) {
    let scope = observed_scope(Some(&world));
    let (session, dimension) = scope.expect("published world");
    let request = InventoryRequest::SelectHotbar {
        session,
        dimension,
        slot,
    };
    let owner = runtime.map_or(1, |runtime| {
        runtime.hosts.host(0).inventory_owner().unwrap()
    });
    apply_request(
        (owner, &request),
        scope,
        &mut player,
        &mut ui,
        &mut item_use,
        &movement,
        &mut deferred,
    )
    .unwrap();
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
        let mut player = player();
        let mut ui = client_ui::ui_runtime::UiRuntime::new(1);
        for actor_session in [None, Some(8), Some(player.facts.session_id())] {
            assert_eq!(
                swap_offhand(7, 20, actor_session.map(|id| (id, 0)), &mut player, &mut ui),
                Err(InventoryGestureError::AuthorityUnavailable)
            );
            assert_eq!(player.inventory.ledger().pending_request_count(), 0);
        }
        swap_offhand(7, 20, Some((7, 0)), &mut player, &mut ui).unwrap();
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

    /// Commits one selection observed in session 7, dimension 1.
    fn select(
        slot: u8,
        scope: Option<(u64, i32)>,
        player: &mut player_state::PlayerState,
        movement: &MovementTicker,
        deferred: &mut DeferredSelection,
    ) -> Result<(), InventoryGestureError> {
        deferred.stage(1, (7, 1), slot, scope, player)?;
        deferred.settle(scope, player, &mut ItemUseRuntime::default(), movement);
        Ok(())
    }

    #[test]
    fn hotbar_selection_requires_the_observed_world_and_only_queues_changes() {
        let mut player = player();
        player.inventory.set_local_selected_slot(2);
        let movement = MovementTicker::default();
        let mut deferred = DeferredSelection::default();
        for scope in [None, Some((8, 1)), Some((7, 0))] {
            assert_eq!(
                select(8, scope, &mut player, &movement, &mut deferred),
                Err(InventoryGestureError::AuthorityUnavailable)
            );
        }
        let scope = Some((7, 1));
        select(2, scope, &mut player, &movement, &mut deferred).unwrap();
        assert_eq!(player.inventory.pending_hotbar_selection(), None);
        select(8, scope, &mut player, &movement, &mut deferred).unwrap();
        assert_eq!(player.selected_hotbar_slot(), Some(8));
        assert_eq!(player.inventory.pending_hotbar_selection(), Some(8));
    }

    /// The newest waiting selection applies after the release, and only in its own world.
    #[test]
    fn a_selection_behind_a_release_keeps_the_newest_slot_of_its_world() {
        let scope = Some((7, 1));
        for (settled_scope, expected) in [(scope, 8), (Some((7, 0)), 2)] {
            let mut player = player();
            player.inventory.set_local_selected_slot(2);
            let mut releasing = MovementTicker::default();
            releasing.hold_release_after_tick(
                0,
                vec![protocol::swing_arm_packet(1, protocol::SwingSource::Build)],
            );
            let mut deferred = DeferredSelection::default();
            for slot in [4, 8] {
                select(slot, scope, &mut player, &releasing, &mut deferred).unwrap();
                assert_eq!(player.selected_hotbar_slot(), Some(2));
            }
            deferred.settle(
                settled_scope,
                &mut player,
                &mut ItemUseRuntime::default(),
                &MovementTicker::default(),
            );
            assert_eq!(player.selected_hotbar_slot(), Some(expected));
            assert!(deferred.0.is_none());
        }
    }

    #[test]
    fn a_waiting_selection_survives_only_confirmations_of_the_startup_slot() {
        let scope = Some((7, 1));
        let mut releasing = MovementTicker::default();
        releasing.hold_release_after_tick(
            0,
            vec![protocol::swing_arm_packet(1, protocol::SwingSource::Build)],
        );
        for (announcements, expected) in [(&[0][..], 8), (&[0, 0], 0), (&[5], 5), (&[5, 0], 0)] {
            let mut player = player();
            player
                .facts
                .publish_player_game_mode(protocol::PlayerGameMode::Survival);
            assert_eq!(player.selected_hotbar_slot(), Some(0));
            assert_eq!(player.inventory.selected_hotbar_slot(None), None);
            let mut deferred = DeferredSelection::default();
            select(8, scope, &mut player, &releasing, &mut deferred).unwrap();
            assert!(deferred.pending());
            for (sequence, &slot) in announcements.iter().enumerate() {
                let event = InventoryEvent::SelectedSlot(protocol::SelectedSlotEvent {
                    container: ContainerIdentity::window(0),
                    slot,
                    select_slot: true,
                });
                player
                    .inventory
                    .enqueue_inventory_event(player.facts.session_id(), sequence as u64 + 1, event)
                    .unwrap();
                player.inventory.apply_next().unwrap();
            }
            deferred.settle(
                scope,
                &mut player,
                &mut ItemUseRuntime::default(),
                &MovementTicker::default(),
            );
            assert_eq!(
                player.selected_hotbar_slot(),
                Some(expected),
                "{announcements:?}"
            );
            assert!(!deferred.pending());
        }
    }

    #[test]
    fn a_repeated_server_choice_overrides_a_waiting_selection() {
        let mut player = player();
        let scope = Some((7, 1));
        let mut releasing = MovementTicker::default();
        releasing.hold_release_after_tick(
            0,
            vec![protocol::swing_arm_packet(1, protocol::SwingSource::Build)],
        );
        let mut deferred = DeferredSelection::default();
        for sequence in 1..=2 {
            let event = InventoryEvent::SelectedSlot(protocol::SelectedSlotEvent {
                container: ContainerIdentity::window(0),
                slot: 2,
                select_slot: true,
            });
            player
                .inventory
                .enqueue_inventory_event(player.facts.session_id(), sequence, event)
                .unwrap();
            player.inventory.apply_next().unwrap();
            if sequence == 1 {
                select(8, scope, &mut player, &releasing, &mut deferred).unwrap();
                assert!(deferred.pending());
            }
        }
        deferred.settle(
            scope,
            &mut player,
            &mut ItemUseRuntime::default(),
            &MovementTicker::default(),
        );
        assert_eq!(player.selected_hotbar_slot(), Some(2));
        assert!(!deferred.pending());
    }

    /// Neither a slot chosen in the meantime nor the end of its guest lets an older request apply.
    #[test]
    fn a_waiting_selection_yields_to_newer_choices_and_ends_with_its_guest() {
        let scope = Some((7, 1));
        for (newer, owners, expected) in [
            (&[][..], vec![3, 1], 8),
            (&[5], vec![1], 5),
            (&[5, 2], vec![1], 2),
            (&[], vec![3], 2),
            (&[], vec![], 2),
        ] {
            let mut player = player();
            player.inventory.set_local_selected_slot(2);
            let mut releasing = MovementTicker::default();
            releasing.hold_release_after_tick(
                0,
                vec![protocol::swing_arm_packet(1, protocol::SwingSource::Build)],
            );
            let mut deferred = DeferredSelection::default();
            select(8, scope, &mut player, &releasing, &mut deferred).unwrap();
            for &slot in newer {
                let mode = player.facts.player_game_mode();
                player.inventory.queue_local_hotbar_selection(slot, mode);
            }
            deferred.retain_owner(owners.into_iter());
            deferred.settle(
                scope,
                &mut player,
                &mut ItemUseRuntime::default(),
                &MovementTicker::default(),
            );
            assert_eq!(player.selected_hotbar_slot(), Some(expected));
            assert!(deferred.0.is_none());
        }
    }
}

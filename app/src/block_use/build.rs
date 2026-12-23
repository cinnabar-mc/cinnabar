//! Immediate build preparation shared by ordered presses and held placement.

use super::*;
use client_world::game_mode_capabilities::EditMarkers;
use gameplay::{
    mining::FrozenMiningSelection,
    movement::{MiningEffects, UnsentSampleView},
};

/// Current target and movement facts for one immediate build call.
pub(crate) struct BuildInput {
    observed: FrozenBlockObservation,
    pub state: UnsentSampleView,
    pub trigger: ItemUseTrigger,
    pub due: std::time::Duration,
    pub clock: RepeatClock,
    view: LocalViewPose,
}

/// A proposal freezes selection, placement and inventory effects before its first send.
struct BuildPlan {
    server_selection: FrozenMiningSelection,
    inventory_revision: u64,
    local_use: LocalUse,
    /// The clicked block's own use owns the press, so the held item's use skips it.
    takes_press: bool,
    destination: [i32; 3],
    predicted: Option<Vec<([i32; 3], u32, u32)>>,
    local_runtime_id: u64,
    swing_effects: MiningEffects,
    block_network_id: u32,
    change: Option<protocol::PredictedSlotChange>,
    cooldown: Option<client_world::ResolvedUseCooldown>,
    repeats_while_held: bool,
    /// The door or bed a non-block item places, when it is not a block item.
    paired: Option<u32>,
}

impl BuildInput {
    /// Groups the current press facts for shared prediction and transport admission.
    pub(super) fn new(
        observed: FrozenBlockObservation,
        state: UnsentSampleView,
        trigger: ItemUseTrigger,
        due: std::time::Duration,
        clock: RepeatClock,
        view: LocalViewPose,
    ) -> Self {
        Self {
            observed,
            state,
            trigger,
            due,
            clock,
            view,
        }
    }
}

/// Computes a proposal without sending packets, committing inventory or changing the world.
fn prepare(
    player_runtime: &client_state::PlayerRuntime,
    context: &BlockUseContext,
    runtime: &mut BlockUseRuntime,
    item_use: &mut client_interaction::item_use::ItemUseRuntime,
    movement: &MovementTicker,
    attempt: &mut BuildInput,
) -> Option<sim::CollisionQuery<BuildPlan>> {
    let mut observed = attempt.observed.clone();
    let state = &attempt.state;
    let tick = state.tick.saturating_add(1);
    let game_mode = player_runtime.facts.player_game_mode();
    let caps = player_runtime.facts.game_mode_capabilities()?;
    let can_eat = game_mode == Some(PlayerGameMode::Creative)
        || player_runtime
            .facts
            .hunger()
            .is_some_and(|hunger| hunger.current() < hunger.maximum());
    let stream = context.client_world.stream.as_ref()?;
    let server_selection = observed.selection.clone();
    let inventory_revision = context
        .ui
        .inventory_ledger(player_runtime)
        .authoritative_slot_revision(server_selection.slot)
        .unwrap_or(0);
    observed.selection = runtime
        .inventory
        .selection(&server_selection, inventory_revision);
    let held = stream.authority().held_edit_item(
        &observed.selection.item,
        protocol::ItemBlockList::CanPlaceOn,
        observed.target.runtime_id,
    );
    let mode = stream.network_id_mode();
    let minimum_y = stream
        .dimension_range(stream.current_dimension())
        .map_or(i32::MIN, |range| range.base_sub_chunk_y.saturating_mul(16));
    // Marker scans must not add unloaded cells to the placement observation.
    let scan_world = PaletteWorld::new(
        stream.collision_store(),
        context.collisions.registry(mode),
        stream.current_dimension(),
        Default::default(),
    );
    item_use.synchronize(context.ui.session_id());
    let cooldown = stream
        .authority()
        .item_use_profile(observed.selection.item.network_id())
        .cooldown;
    let ready = cooldown.is_none_or(|cooldown| item_use.cooldown_ready(cooldown, tick));
    let identifier = stream
        .authority()
        .item_identifier(observed.selection.item.network_id());
    let bucket = identifier
        .as_deref()
        .is_some_and(assets::facts::has_bucket_name);
    let brush = identifier.as_deref() == Some(assets::facts::BRUSH_IDENTIFIER);
    let traits = context
        .ui
        .inventory_ledger(player_runtime)
        .item_facts()
        .get(observed.selection.item.network_id())
        .traits;
    let prepared = PaletteWorld::new(
        stream.collision_store(),
        context.collisions.registry(stream.network_id_mode()),
        stream.current_dimension(),
        Default::default(),
    )
    .observe(|world| {
        let surroundings = UseSurroundings::observe(
            stream.authority(),
            &context.collisions,
            world,
            &observed,
            UsePose {
                position: state.position,
                sneaking: state.sneaking,
                sneak_profile: context
                    .physics
                    .as_deref()
                    .map_or(sim::SneakProfile::Current, |physics| {
                        physics.sneak_profile()
                    }),
            },
        );
        let markers_at = |cell| {
            gameplay::edit_markers::resolve(&context.collisions, mode, &scan_world, cell, minimum_y)
        };
        // Marker authority follows the cell an edit fills, not the clicked block.
        let edit_cell = surroundings
            .destination(observed.target.position, observed.target.face)
            .0;
        let ability_caps = caps;
        let caps = ability_caps.for_edit(held, markers_at(edit_cell));
        // Brushing is item use rather than a block edit, so markers do not gate it.
        let item_caps = ability_caps.for_edit(held, EditMarkers::default());
        let mut local_use = LocalUse::resolve(
            &observed.selection.item,
            observed.target.position,
            observed.target.face,
            &surroundings,
            &caps,
        )
        .or_cake(&surroundings, observed.selection.item.count() > 0);
        if !ready && local_use != LocalUse::Interact {
            local_use = LocalUse::Nothing;
        }
        // Door and bed items are not block items; native `DoorItem` and `BedItem` place through
        // the item's own use and report the same success, which starts the repeat delay.
        let paired = paired_item_block(&context.collisions, stream, &observed.selection.item);
        let placed_block = paired
            .or_else(|| held_block_store_id(stream, observed.selection.item.block_runtime_id()));
        // Stacking placements fill the clicked cell rather than `edit_cell`, so admission is
        // read again at the placement's own cell.
        let candidate = (ready && ability_caps.can_build && local_use != LocalUse::Interact)
            .then_some(placed_block)
            .flatten()
            .and_then(|block| {
                predicted_placement(
                    &context.collisions,
                    stream,
                    world,
                    block,
                    &observed,
                    &surroundings,
                    attempt.view,
                )
            });
        let refused = candidate.as_ref().is_some_and(|placement| {
            let cell_caps = if placement.position == edit_cell {
                caps
            } else {
                ability_caps.for_edit(held, markers_at(placement.position))
            };
            !cell_caps.can_build
        });
        let placement = candidate.filter(|_| !refused);
        if refused && local_use == LocalUse::Place {
            local_use = LocalUse::Nothing;
        }
        if placement.is_some() && observed.selection.item.count() > 0 {
            local_use = LocalUse::Place;
        }
        // Without a verified state, such as any bed, the server's block update draws the cells.
        if let Some(block) = paired
            && ready
            && caps.can_build
            && local_use == LocalUse::Nothing
            && observed.selection.item.count() > 0
            && paired_item_fits(
                &context.collisions,
                stream,
                world,
                block,
                &observed,
                &surroundings,
                attempt.view,
            )
        {
            local_use = LocalUse::Place;
        }
        // A predicted placement can become the next ray hit before the release edge reaches
        // this thread. Do not turn that same press into a container interaction with the block
        // we just placed; adjacent held placements remain eligible for bridging.
        if attempt.trigger == ItemUseTrigger::SimulationTick
            && local_use == LocalUse::Interact
            && runtime
                .intention
                .suppress_post_place_interaction(observed.target.position)
        {
            local_use = LocalUse::Nothing;
        }
        // Seed items plant through their own use rather than as block items.
        let planted = (ready
            && caps.can_build
            && local_use == LocalUse::Nothing
            && placement.is_none()
            && observed.selection.item.block_runtime_id() == 0
            && observed.selection.item.count() > 0)
            .then(|| {
                predicted_seed_planting(&context.collisions, stream, world, &context.ui, &observed)
            })
            .flatten();
        if planted.is_some() {
            local_use = LocalUse::Place;
        }
        // A block that takes the press, such as a cauldron, decides what the vessel does.
        let takes_press =
            gameplay::block_use::block_takes_use_press(surroundings.clicked, state.sneaking);
        let poured = (ready && caps.can_build && local_use == LocalUse::Nothing && !takes_press)
            .then(|| predicted_vessel(&context.collisions, stream, world, &observed))
            .flatten();
        if poured.is_some() {
            local_use = LocalUse::Place;
        }
        if ready {
            // An unreadable cell counts as air, so the brush predicts nothing there.
            let clicked_air = world.is_air(observed.target.position).unwrap_or(true);
            local_use =
                local_use.or_brush(brush, clicked_air, &observed.selection.item, &item_caps);
        }
        let own_cell = planted
            .map(|(cell, _)| cell)
            .or_else(|| poured.as_ref().map(|poured| poured.cell));
        let destination = own_cell.unwrap_or_else(|| {
            placement.as_ref().map_or_else(
                || {
                    surroundings
                        .destination(observed.target.position, observed.target.face)
                        .0
                },
                |placement| placement.position,
            )
        });
        let predicted = placement
            .filter(|_| local_use == LocalUse::Place)
            .map(|placement| {
                std::iter::once((placement.position, 0, placement.block))
                    .chain(
                        placement
                            .additional
                            .into_iter()
                            .map(|(position, block)| (position, 0, block)),
                    )
                    .collect::<Vec<_>>()
            })
            .or_else(|| planted.map(|(cell, crop)| vec![(cell, 0, crop)]))
            .or_else(|| poured.as_ref().map(|poured| poured.cells.clone()));
        let predicted = predicted.or_else(|| {
            (local_use == LocalUse::Interact)
                .then(|| {
                    predicted_toggle(
                        &context.collisions,
                        stream,
                        world,
                        observed.target.position,
                        observed.target.runtime_id,
                        attempt.view,
                    )
                    .or_else(|| {
                        predicted_cake(
                            &context.collisions,
                            stream,
                            observed.target.runtime_id,
                            placed_block,
                            can_eat,
                        )
                        .map(|cake| (observed.target.position, cake))
                    })
                })
                .flatten()
                .map(|(position, block)| vec![(position, 0, block)])
        });
        for (position, _, _) in predicted.iter().flatten() {
            world.primary_runtime_id(*position).ok()?;
        }
        let repeats_while_held = gameplay::block_use::repeats_while_held(
            &observed.selection.item,
            bucket,
            local_use,
            surroundings.clicked,
            traits,
        );
        Some((
            local_use,
            takes_press,
            destination,
            predicted,
            repeats_while_held,
            paired,
            poured.map(|poured| poured.result),
        ))
    })
    .ok()?;
    let (local_use, takes_press, destination, predicted, repeats_while_held, paired, left_over) =
        prepared.value?;
    let identity = observed.ray.world_identity.merge(&prepared.identity).ok()?;
    let local_runtime_id = stream.local_player_runtime_id();
    // The tick has not simulated yet, so its swing reads the effects in force before it.
    let swing_effects = context
        .effects
        .mining_tick(tick, movement.completed_tick())
        .0;
    let block_network_id = stream.block_network_id(observed.target.runtime_id)?;
    let legacy_request_id = protocol::next_legacy_request_id()?;
    let change = (local_use == LocalUse::Place && game_mode != Some(PlayerGameMode::Creative))
        .then(|| match left_over {
            None => Some(
                runtime
                    .inventory
                    .prepare_change(&observed.selection, legacy_request_id),
            ),
            Some(vessel) => {
                let result = stream.authority().item_network_id(vessel.identifier()?)?;
                Some(
                    runtime
                        .inventory
                        .prepare_swap(&observed.selection, result, legacy_request_id),
                )
            }
        })
        .flatten();
    attempt.observed = observed;
    Some(sim::CollisionQuery {
        identity,
        value: BuildPlan {
            server_selection,
            inventory_revision,
            local_use,
            takes_press,
            destination,
            predicted,
            local_runtime_id,
            swing_effects,
            block_network_id,
            change,
            cooldown,
            repeats_while_held,
            paired,
        },
    })
}

/// Prepares one build and commits its effects only after successful transport admission.
pub(crate) fn advance(
    player_runtime: &mut client_state::PlayerRuntime,
    context: &mut BlockUseContext,
    runtime: &mut BlockUseRuntime,
    item_use: &mut client_interaction::item_use::ItemUseRuntime,
    swings: &mut SwingTracker,
    movement: &mut MovementTicker,
    attempt: &mut BuildInput,
) -> bool {
    let Some(plan) = prepare(
        player_runtime,
        context,
        runtime,
        item_use,
        movement,
        attempt,
    ) else {
        return false;
    };
    if !crate::interaction_authority::world_identity_current(
        &context.client_world,
        &context.collisions,
        &plan.identity,
    ) {
        return false;
    }
    let plan = &plan.value;
    let observed = &attempt.observed;
    let state = &attempt.state;
    let trigger = attempt.trigger;
    let due = attempt.due;
    let clock = attempt.clock;
    let tick = state.tick.saturating_add(1);
    let Some(stream) = context.client_world.stream.as_ref() else {
        return false;
    };
    if trigger == ItemUseTrigger::SimulationTick && !plan.repeats_while_held {
        runtime.record(trigger, due, tick, LocalUse::Nothing, false, clock);
        return false;
    }
    // Ordered presses can precede block maintenance. Refresh the authority and selected-item
    // history before admission so stale publication cannot reject the new placement.
    swings.sync_ticks_for_item(
        movement.interaction_authority_identity(),
        movement.completed_tick(),
        &context.effects,
        crate::melee::selected_attack_timing(player_runtime, &context.client_world)
            .and_then(|timing| timing.swing_duration_ticks),
    );
    let target = gameplay::block_use::PlacementTarget {
        position: observed.target.position,
        face: observed.target.face,
    };
    if !runtime.may_attempt(tick, plan.local_use, target, swings) {
        return false;
    }
    let start_destination = runtime
        .last_success_destination()
        .is_none()
        .then_some(plan.destination);
    let mut before_swing = swings.clone();
    let packets = use_packets(
        (observed, plan.block_network_id),
        state.position,
        trigger,
        plan.local_use,
        start_destination,
        plan.change.clone(),
        plan.local_runtime_id,
        |tick| swings.try_swing_before_tick(tick, plan.swing_effects),
        tick,
    );
    let result = (!packets.is_empty()).then(|| context.network.send_inventory_packets(packets));
    let sent = matches!(result, Some(Ok(())));
    if sent {
        runtime.intention.record(
            trigger == ItemUseTrigger::SimulationTick,
            plan.destination,
            plan.local_use,
            plan.local_use != LocalUse::Interact
                && plan
                    .paired
                    .or_else(|| {
                        held_block_store_id(stream, observed.selection.item.block_runtime_id())
                    })
                    .is_some_and(|block| {
                        context
                            .collisions
                            .block_has_build_intention(stream.network_id_mode(), block)
                    }),
            state.sneaking,
            observed.target.hit_world,
        );
    }
    if !runtime.admit(
        trigger,
        due,
        tick,
        plan.local_use,
        plan.takes_press,
        clock,
        sent,
    ) {
        runtime.refuse_transport(
            tick,
            plan.local_use,
            matches!(result, Some(Err(client_session::BatchSendError::Full))),
        );
        before_swing.defer_unadmitted_attempt(swings);
        *swings = before_swing;
        return false;
    }
    if trigger == ItemUseTrigger::SimulationTick && plan.local_use == LocalUse::Nothing {
        runtime.record_failed_repeat(tick, target);
    }
    // The use starts on its build tick, before physics simulates it, so that tick moves
    // at the use's speed and its input carries the start.
    if plan.local_use == LocalUse::UseItem {
        let profile = stream
            .authority()
            .item_use_profile(observed.selection.item.network_id());
        if item_use.start_use_on(
            observed.selection.clone(),
            profile.ticks.unwrap_or_default(),
            profile.movement,
            tick,
        ) {
            movement.mark_started_using_item(tick);
        }
        // Vanilla's client sweeps dust off the brushed block from its use on the block,
        // at most once per effects cooldown.
        if item_use.brush_effects_due(tick) {
            context.brush_dust.write(crate::particles::LocalBrushDust {
                block: observed.target.position,
                face: observed.target.face,
                relative_hit: observed.target.relative_hit,
                runtime_id: observed.target.runtime_id,
            });
        }
    }
    // Vanilla's `GameMode::useItemOn` starts the item's cooldown after any successful use on.
    if (plan.local_use == LocalUse::UseItem
        || plan.local_use == LocalUse::Place
            && plan
                .change
                .as_ref()
                .is_none_or(|change| !change.to.is_empty()))
        && let Some(cooldown) = plan.cooldown
    {
        item_use.start_cooldown(cooldown, tick);
    }
    if let Some(change) = &plan.change {
        player_runtime
            .inventory
            .ledger_mut()
            .settle_use_slot_change(plan.server_selection.slot, plan.inventory_revision, change);
        runtime.inventory.commit(
            plan.server_selection.clone(),
            plan.inventory_revision,
            change.clone(),
        );
    }
    // Vanilla voices placement only from the server's level sound event, never locally.
    // Java re-equips the held item after each placement.
    if plan.local_use == LocalUse::Place
        && let Some(stream) = context.client_world.stream.as_mut()
    {
        stream.reset_local_java_equip();
    }
    // Vanilla places locally as it sends; a correction replaces the prediction.
    if let (true, Some(cells), Some(stream)) = (
        sent,
        plan.predicted.as_ref(),
        context.client_world.stream.as_mut(),
    ) {
        let applied = stream.predict_blocks(cells);
        if applied {
            runtime.prediction_frames.committed(
                context.frame.0,
                cells
                    .iter()
                    .filter_map(|cell| stream.prediction_generation(cell.0)),
            );
        }
        bevy::log::debug!(?cells, applied, "local block prediction committed");
    }
    true
}

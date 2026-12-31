//! Immediate build preparation shared by ordered presses and held placement.

use super::*;
use gameplay::{
    block_use::MainMiss,
    mining::FrozenMiningSelection,
    movement::{MiningEffects, UnsentSampleView},
};

/// Current target and movement facts for one immediate build call.
pub(crate) struct BuildInput {
    targets: gameplay::block_use::UseTargets,
    pub state: UnsentSampleView,
    pub trigger: ItemUseTrigger,
    pub due: std::time::Duration,
    pub clock: RepeatClock,
    view: LocalViewPose,
}

/// A proposal freezes selection, placement and inventory effects before its first send.
struct BuildPlan {
    observed: FrozenBlockObservation,
    hand: protocol::ItemUseHand,
    main_miss: Option<gameplay::block_use::MainMiss>,
    server_selection: FrozenMiningSelection,
    inventory_revision: u64,
    resolved: UsePlan,
    local_runtime_id: u64,
    swing_effects: MiningEffects,
    block_network_id: u32,
    change: Option<protocol::PredictedSlotChange>,
    cooldown: Option<client_world::ResolvedUseCooldown>,
}

impl BuildInput {
    /// Groups the current press facts for shared prediction and transport admission.
    pub(super) fn new(
        targets: gameplay::block_use::UseTargets,
        state: UnsentSampleView,
        trigger: ItemUseTrigger,
        due: std::time::Duration,
        clock: RepeatClock,
        view: LocalViewPose,
    ) -> Self {
        Self {
            targets,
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
    attempt: &BuildInput,
) -> Option<sim::CollisionQuery<BuildPlan>> {
    let offhand_waits = runtime.server_decides_press();
    if attempt.targets.primary.is_none() {
        if offhand_waits {
            return None;
        }
        let server = &attempt.targets.for_offhand()?.selection;
        let secondary = gameplay::item_use::selection::fallback_selection(
            player_runtime,
            context.client_world.stream()?.authority(),
            server,
        )?;
        let revision = context
            .ui
            .inventory_ledger(player_runtime)
            .authoritative_slot_revision(server.slot)
            .unwrap_or(0);
        let main = runtime.inventory.selection(server, revision);
        let mut only = prepare_hand(
            player_runtime,
            context,
            runtime,
            item_use,
            movement,
            attempt,
            Some(secondary),
        )?;
        only.value.main_miss = Some(MainMiss::Air(main));
        return Some(only);
    }
    let main = prepare_hand(
        player_runtime,
        context,
        runtime,
        item_use,
        movement,
        attempt,
        None,
    )?;
    if offhand_waits {
        return Some(main);
    }
    let Some(secondary) = main.value.resolved.fallback_hand(
        player_runtime,
        context.client_world.stream()?.authority(),
        &attempt.targets.primary.as_ref()?.selection,
    ) else {
        return Some(main);
    };
    if let Some(mut fallback) = prepare_hand(
        player_runtime,
        context,
        runtime,
        item_use,
        movement,
        attempt,
        Some(secondary),
    ) && fallback.value.resolved.handles_press()
        && let Ok(identity) = main.identity.merge(&fallback.identity)
    {
        fallback.identity = identity;
        fallback.value.main_miss = Some(MainMiss::Block(
            Box::new(main.value.observed),
            main.value.block_network_id,
        ));
        return Some(fallback);
    }
    Some(main)
}

/// Re-evaluates item-specific placement, cooldown and world evidence for the chosen hand.
fn prepare_hand(
    player_runtime: &client_state::PlayerRuntime,
    context: &BlockUseContext,
    runtime: &mut BlockUseRuntime,
    item_use: &mut client_interaction::item_use::ItemUseRuntime,
    movement: &MovementTicker,
    attempt: &BuildInput,
    secondary: Option<(FrozenMiningSelection, u64)>,
) -> Option<sim::CollisionQuery<BuildPlan>> {
    let mut observed = match &secondary {
        Some(_) => attempt.targets.for_offhand(),
        None => attempt.targets.primary.as_ref(),
    }?
    .clone();
    let state = &attempt.state;
    let tick = state.tick.saturating_add(1);
    let stream = context.client_world.stream()?;
    let (hand, server_selection, inventory_revision) =
        if let Some((selection, revision)) = secondary {
            observed.selection = runtime.inventory.offhand_selection(&selection, revision);
            (protocol::ItemUseHand::Offhand, selection, revision)
        } else {
            let selection = observed.selection.clone();
            let revision = context
                .ui
                .inventory_ledger(player_runtime)
                .authoritative_slot_revision(selection.slot)
                .unwrap_or(0);
            observed.selection = runtime.inventory.selection(&selection, revision);
            (protocol::ItemUseHand::Mainhand, selection, revision)
        };
    item_use.synchronize(context.ui.session_id());
    let cooldown = stream
        .authority()
        .item_use_profile(observed.selection.item.network_id())
        .cooldown;
    let ready = cooldown.is_none_or(|cooldown| item_use.cooldown_ready(cooldown, tick));
    let identifier = stream
        .authority()
        .item_identifier(observed.selection.item.network_id());
    let seed = identifier
        .as_deref()
        .and_then(|identifier| context.ui.item_components(identifier))
        .and_then(|components| components.seed.as_deref());
    let mut facts = UseFacts::for_press(
        player_runtime,
        &observed.selection.item,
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
        player_rotation(attempt.view),
        ready,
        seed,
    )?;
    facts.skip_interaction = attempt.trigger == ItemUseTrigger::SimulationTick
        && runtime
            .intention
            .suppress_post_place_interaction(observed.target.position);
    let prepared = PaletteWorld::new(
        stream.collision_store(),
        context.collisions.registry(stream.network_id_mode()),
        stream.current_dimension(),
        Default::default(),
    )
    .observe(|palette| {
        UseScene {
            world: stream.authority(),
            collisions: &context.collisions,
            palette,
        }
        .plan(&observed, &facts)
    })
    .ok()?;
    let resolved = prepared.value?;
    let identity = observed.ray.world_identity.merge(&prepared.identity).ok()?;
    let local_runtime_id = stream.local_player_runtime_id();
    // The tick has not simulated yet, so its swing reads the effects in force before it.
    let swing_effects = context
        .effects
        .mining_tick(tick, movement.completed_tick())
        .0;
    let block_network_id = stream.block_network_id(observed.target.runtime_id)?;
    let legacy_request_id = protocol::next_legacy_request_id()?;
    let creative = player_runtime.facts.player_game_mode() == Some(PlayerGameMode::Creative);
    let change = (!creative)
        .then(|| {
            resolved.slot_change(
                &runtime.inventory,
                stream.authority(),
                &observed.selection,
                legacy_request_id,
            )
        })
        .flatten();
    Some(sim::CollisionQuery {
        identity,
        value: BuildPlan {
            observed,
            hand,
            main_miss: None,
            server_selection,
            inventory_revision,
            resolved,
            local_runtime_id,
            swing_effects,
            block_network_id,
            change,
            cooldown,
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
        return context.suppress_after_attack(runtime, false);
    };
    if !session_world::interaction_authority::world_identity_current(
        &context.client_world,
        &context.collisions,
        &plan.identity,
    ) {
        return context.suppress_after_attack(runtime, false);
    }
    let plan = &plan.value;
    let resolved = &plan.resolved;
    if context.suppress_after_attack(runtime, resolved.places_block()) {
        return true;
    }
    let observed = &plan.observed;
    let state = &attempt.state;
    let trigger = attempt.trigger;
    let due = attempt.due;
    let clock = attempt.clock;
    let tick = state.tick.saturating_add(1);
    let Some(stream) = context.client_world.stream() else {
        return false;
    };
    // A press that waited for a server release may only start the use it was made for, on the
    // block it was made on.
    let clicked = (observed.target.position, observed.target.runtime_id);
    if runtime
        .deferred_target()
        .is_some_and(|made_on| made_on != clicked || resolved.outcome != LocalUse::UseItem)
    {
        runtime.clear_press();
        return false;
    }
    // Neither hand can use what was hit, so the press stays an ordinary miss.
    if matches!(plan.main_miss, Some(MainMiss::Air(_))) && !resolved.handles_press() {
        runtime.record(trigger, due, tick, LocalUse::Nothing, false, clock);
        return true;
    }
    if trigger == ItemUseTrigger::SimulationTick && !resolved.repeats_while_held {
        runtime.record(trigger, due, tick, LocalUse::Nothing, false, clock);
        return false;
    }
    if trigger == ItemUseTrigger::PlayerInput
        && (resolved.takes_press || resolved.outcome == LocalUse::Interact)
    {
        runtime.suppress_held_pose_for_interaction();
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
    if !runtime.may_attempt(tick, resolved.outcome, target, swings) {
        return false;
    }
    // Sent now, the use it starts would reach the server ahead of that release and be ended by it.
    if resolved.outcome == LocalUse::UseItem && item_use.owes_server_release() {
        runtime.defer_press(clicked);
        return false;
    }
    let start_destination = runtime
        .last_success_destination()
        .is_none()
        .then_some(resolved.destination);
    let mut before_swing = swings.clone();
    let packets = use_packets(
        (observed, plan.block_network_id),
        plan.main_miss.as_ref(),
        state.position,
        trigger,
        resolved.outcome,
        start_destination,
        plan.change.clone(),
        plan.local_runtime_id,
        |tick| swings.try_swing_before_tick(tick, plan.swing_effects),
        tick,
    );
    let result = (!packets.is_empty()).then(|| context.network.send_inventory_packets(packets));
    let sent = matches!(result, Some(Ok(())));
    if sent {
        movement.report_click_aim(tick, observed.ray.direction);
        runtime.intention.record(
            trigger == ItemUseTrigger::SimulationTick,
            resolved.destination,
            resolved.outcome,
            resolved.has_build_intention(&context.collisions, stream.network_id_mode()),
            state.sneaking,
            observed.target.hit_world,
        );
    }
    if !runtime.admit(
        trigger,
        due,
        tick,
        resolved.outcome,
        resolved.takes_press,
        clock,
        sent,
    ) {
        runtime.refuse_transport(
            tick,
            resolved.outcome,
            matches!(result, Some(Err(protocol::BatchSendError::Full))),
        );
        before_swing.defer_unadmitted_attempt(swings);
        *swings = before_swing;
        return false;
    }
    if trigger == ItemUseTrigger::PlayerInput && resolved.server_decides {
        runtime.leave_press_to_server();
    }
    if trigger == ItemUseTrigger::SimulationTick && resolved.outcome == LocalUse::Nothing {
        runtime.record_failed_repeat(tick, target);
    }
    // The use starts on its build tick, before physics simulates it, so that tick moves
    // at the use's speed and its input carries the start.
    if resolved.outcome == LocalUse::UseItem {
        let profile = stream
            .authority()
            .item_use_profile(observed.selection.item.network_id());
        if item_use.start_use_on(
            plan.hand,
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
    if resolved.starts_cooldown(plan.change.as_ref())
        && let Some(cooldown) = plan.cooldown
    {
        item_use.start_cooldown(cooldown, tick);
    }
    if let Some(change) = &plan.change {
        player_runtime.inventory.ledger_mut().settle_hand_change(
            plan.hand,
            plan.server_selection.slot,
            plan.inventory_revision,
            change,
        );
        runtime.inventory.commit_hand(
            plan.hand,
            plan.server_selection.clone(),
            plan.inventory_revision,
            change.clone(),
        );
    }
    // Vanilla voices placement only from the server's level sound event, never locally.
    // Java re-equips the held item after each placement.
    if resolved.outcome == LocalUse::Place
        && let Some(stream) = context.client_world.stream_mut()
    {
        stream.reset_local_java_equip();
    }
    // Vanilla places locally as it sends; a correction replaces the prediction.
    if let (true, Some(cells), Some(stream)) = (
        sent,
        resolved.cells.as_ref(),
        context.client_world.stream_mut(),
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

//! Actor use shares the pre-physics pick and press admission with block use.
use gameplay::block_use::PickResult;
use simulation_clock::identity::SessionGeneration;
use {
    super::*,
    gameplay::block_use::{LocalUse, RepeatClock},
    gameplay::mining::{FrozenMiningSelection, creative_reach, survival_reach},
};

/// Current actor-use packet and the local effects committed on successful admission.
pub(crate) struct ActorUse {
    packet: protocol::Packet,
    actor_runtime_id: u64,
    decision: client_world::ActorUseDecision,
    direction: [f32; 3],
    tick: u64,
    due: std::time::Duration,
    clock: RepeatClock,
}

/// Resolves the actor/block competition with the same eligibility as ordinary block use.
#[allow(clippy::too_many_arguments)]
pub(super) fn prepare(
    context: &BlockUseContext,
    origin: &InteractionOriginSnapshot,
    player: &client_state::PlayerRuntime,
    selection: &FrozenMiningSelection,
    pick: &FramePick,
    state: &gameplay::movement::UnsentSampleView,
    input_mode: PlayerInputMode,
    due: std::time::Duration,
    clock: RepeatClock,
) -> Option<ActorUse> {
    let stream = context.client_world.stream()?;
    let ray = origin.outbound_ray()?;
    if !session_world::interaction_authority::ray_is_current(
        ray,
        SessionGeneration::new(context.ui.session_id()),
        stream,
    ) || pick.session_generation != ray.session_generation()
        || pick.actor_session_id != ray.actor_session_id()
    {
        return None;
    }
    let reach = if clock.survival {
        survival_reach(input_mode)
    } else {
        creative_reach(input_mode)
    };
    let refreshed = pick.hits.ordinary?;
    let PickResult::Actor { identity, point } = refreshed else {
        return None;
    };
    let actor = super::pick::live_actor(stream.authority(), identity)?;
    let runtime_id = identity.runtime_id;
    if matches!(refreshed.trimmed(state.position, reach), PickResult::Miss) {
        return None;
    }
    let (hand, selected_item, decision) = gameplay::item_use::selection::actor_selection(
        player,
        stream.authority(),
        actor,
        selection,
    );
    let packet = protocol::use_actor_packet_in_hand(
        protocol::ActorUseRequest {
            actor_runtime_id: runtime_id,
            action: protocol::ActorUseAction::Interact,
            selected_slot: selection.slot,
            selected_item,
            player_position: state.position,
            hit_position: point,
        },
        hand,
    )
    .ok()?;
    Some(ActorUse {
        packet,
        actor_runtime_id: runtime_id,
        decision,
        direction: pick.direction.to_array(),
        tick: state.tick.saturating_add(1),
        due,
        clock,
    })
}

/// Commits the current actor use only after its packet enters the session FIFO.
pub(crate) fn advance(
    context: &mut BlockUseContext,
    runtime: &mut BlockUseRuntime,
    movement: &mut MovementTicker,
    attempt: &ActorUse,
) -> bool {
    let outcome = attempt.decision.outcome;
    let local_use = LocalUse::for_actor(outcome);
    if context.suppress_after_attack(runtime, local_use) {
        return true;
    }
    if outcome.takes_press() {
        runtime.suppress_held_pose_for_interaction();
    }
    match context
        .network
        .send_inventory_packets(vec![attempt.packet.clone()])
    {
        Ok(()) => {
            movement.report_click_aim(attempt.tick, attempt.direction);
            if let Some(stream) = context.client_world.stream_mut() {
                stream.commit_actor_use(attempt.decision);
            }
            runtime.record_actor_use(
                context.ui.session_id(),
                attempt.actor_runtime_id,
                context.time.elapsed(),
            );
            runtime.admit(
                ItemUseTrigger::PlayerInput,
                attempt.due,
                attempt.tick,
                local_use,
                outcome.takes_press(),
                attempt.clock,
                true,
            );
            true
        }
        Err(protocol::BatchSendError::Full) => false,
        Err(protocol::BatchSendError::Closed) => {
            runtime.clear_press();
            true
        }
    }
}

/// Handles an actor press through the shared immediate admission boundary.
#[allow(clippy::too_many_arguments)]
pub(super) fn produce(
    context: &mut BlockUseContext,
    runtime: &mut BlockUseRuntime,
    movement: &mut MovementTicker,
    player: &client_state::PlayerRuntime,
    selection: &FrozenMiningSelection,
    pick: &FramePick,
    state: &gameplay::movement::UnsentSampleView,
    input_mode: PlayerInputMode,
    trigger: ItemUseTrigger,
    due: std::time::Duration,
    clock: RepeatClock,
) -> bool {
    if trigger == ItemUseTrigger::SimulationTick {
        return false;
    }
    let Some(attempt) = prepare(
        context,
        &context.origin,
        player,
        selection,
        pick,
        state,
        input_mode,
        due,
        clock,
    ) else {
        return false;
    };
    advance(context, runtime, movement, &attempt);
    true
}

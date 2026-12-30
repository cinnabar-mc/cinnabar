//! Per-edge build admission; held repeats remain in the frame maintenance system.

use super::*;
use bevy::prelude::In;

/// Attempts this edge once, returning whether item use may resolve its air-use suffix.
pub(crate) fn press(
    In(input): In<crate::ordered_interactions::InteractionInput>,
    mut player: ResMut<client_state::PlayerRuntime>,
    mut context: BlockUseContext,
    mut runtime: ResMut<BlockUseRuntime>,
    mut swings: ResMut<SwingTracker>,
    mut item_use: ResMut<client_interaction::item_use::ItemUseRuntime>,
    mut movement: ResMut<MovementTicker>,
) -> bool {
    let pressed = input.edge.pressed;
    let now = u64::try_from(context.time.elapsed().as_millis()).unwrap_or(u64::MAX);
    runtime.synchronize(movement.interaction_authority_identity());
    if pressed {
        // The newest press replaces one still waiting for a server release.
        runtime.clear_press();
        runtime.forget_press_resolution();
    }
    // Eating or another item use ignores the press for block and actor use, and a held-action
    // stop does not keep it for later. Item use still observes it: that starts nothing while a
    // use is active, but keeps a held Use repeating once the use ends, as vanilla's held build
    // action does.
    let vetoed = pressed
        && item_use.vetoes_build_action(
            &player,
            context
                .client_world
                .stream()
                .map(|stream| stream.authority()),
        );
    let resolved = (|| {
        if (runtime.stopping() || runtime.last_success_destination().is_some())
            && !stop_block_use(&mut runtime, &context, pressed && !vetoed)
        {
            return false;
        }
        if !pressed || context.melee.blocks_use_at(now) {
            return true;
        }
        if !movement.accepts_block_interactions()
            || movement.has_held_release()
            || movement.between_ticks_sample().is_none()
        {
            return false;
        }
        if vetoed {
            return true;
        }
        let Some(selection) = verified_use_selection(&player, &context.ui) else {
            return false;
        };
        runtime.selection_changed(&selection);
        runtime.observe_use(input.edge.buttons.held(Action::Use), true, false, true);
        let (Some(state), Some(pick)) = (movement.build_action_state(), runtime.pick(&movement))
        else {
            return false;
        };
        let game_mode = player.facts.player_game_mode();
        let Some(caps) = player.facts.game_mode_capabilities() else {
            return false;
        };
        if !caps.can_use_blocks() {
            return true;
        }
        let clock = RepeatClock::for_state(context.time.elapsed(), &state, game_mode);
        let mode = protocol_input_mode(input.context.mode);
        if let Some(actor) = actor_use::prepare(
            &context,
            &input.context.origin,
            &player,
            &selection,
            &pick,
            &state,
            mode,
            clock.now,
            clock,
        ) {
            return actor_use::advance(&mut context, &mut runtime, &mut movement, &actor);
        }
        let Some(observed) = observe_use_target(
            &player,
            &context,
            &input.context.origin,
            mode,
            clock.survival,
            input.context.identity,
            movement.position_authority_identity().1,
            &runtime,
            Some(pick),
            ItemUseTrigger::PlayerInput,
            &state,
        ) else {
            runtime.record(
                ItemUseTrigger::PlayerInput,
                clock.now,
                state.tick.saturating_add(1),
                LocalUse::Nothing,
                false,
                clock,
            );
            return true;
        };
        let mut build = build::BuildInput::new(
            observed,
            state,
            ItemUseTrigger::PlayerInput,
            clock.now,
            clock,
            input.context.view,
        );
        build::advance(
            &mut player,
            &mut context,
            &mut runtime,
            &mut item_use,
            &mut swings,
            &mut movement,
            &mut build,
        )
    })();
    // Held maintenance starts a press that waits for a server release, even after button-up.
    if runtime.deferred_target().is_none() {
        runtime.clear_press();
    }
    resolved
}

/// Keeps an accepted block stop before the next action, including an attacking interruption.
pub(crate) fn fence(
    In(attack): In<bool>,
    mut runtime: ResMut<BlockUseRuntime>,
    context: BlockUseContext,
) -> bool {
    if needs_stop(&runtime, attack) {
        stop_block_use(&mut runtime, &context, false)
    } else {
        true
    }
}

/// Whether [`fence`] has a stop to send before an action; `attack` marks an attack press.
fn needs_stop(runtime: &BlockUseRuntime, attack: bool) -> bool {
    runtime.stopping() || (attack && runtime.last_success_destination().is_some())
}

/// Runs [`fence`], admitting at once without fetching its block-use context when no stop
/// is pending. The result and every side effect match running the system.
pub(crate) fn run_fence(world: &mut bevy::prelude::World, attack: bool) -> bool {
    if !needs_stop(world.resource::<BlockUseRuntime>(), attack) {
        return true;
    }
    crate::ordered_interactions::run_cached(world, fence, attack)
        .expect("accepted block stop carrier")
}

//! Immediate ordered attack admission from the current published geometry.

use super::*;
use bevy::prelude::In;
use gameplay::melee::{Crosshair, ItemAttackPress};

/// Captures a batch's actor geometry at its early or post-camera dispatch boundary.
pub(crate) fn capture(
    In(phase): In<crate::ordered_interactions::DispatchPhase>,
    context: MeleeContext,
    mut target: ResMut<MeleeTarget>,
    movement: Res<MovementTicker>,
) -> crosshair::CapturedInputs {
    let position = movement.position_authority_identity().1;
    if phase == crate::ordered_interactions::DispatchPhase::AfterMovement {
        target.frames.capture_current(&context, position)
    } else {
        crosshair::capture_ordered_inputs(
            &target.frames,
            position,
            context.input.snapshot().is_some_and(|input| {
                target.prepared
                    == Some((input.authority_generation, input.frame_sequence, position))
            }),
        )
    }
}

/// Attempts this frame's press once, leaving accepted mining with its gameplay owner.
#[allow(
    clippy::too_many_arguments,
    reason = "Gameplay owners are borrowed separately by ECS."
)]
pub(crate) fn press(
    In(input): In<crate::ordered_interactions::InteractionInput>,
    mut player: ResMut<client_state::PlayerRuntime>,
    mut context: MeleeContext,
    mut runtime: ResMut<MeleeRuntime>,
    mut mining: ResMut<client_interaction::survival_mining::SurvivalMiningRuntime>,
    mut swings: ResMut<SwingTracker>,
    mut movement: ResMut<MovementTicker>,
    mut view: ResMut<client_presentation::local_player::LocalViewPose>,
    item_use: Res<client_interaction::item_use::ItemUseRuntime>,
    mut attack_cues: bevy::prelude::MessageWriter<client_audio::audio::predicted::LocalAttackCue>,
    mut block_use: Option<ResMut<client_interaction::block_use::BlockUseRuntime>>,
) {
    // An earlier use edge in this batch may have started eating or drawing.
    if item_use.vetoes_build_action(
        &player,
        context
            .client_world
            .stream()
            .map(|stream| stream.authority()),
    ) {
        gameplay::movement::note_click_drop("attack", gameplay::melee::USING_ITEM);
        return;
    }
    let Some(selection) = hand_interaction_selection(&player) else {
        return;
    };
    let position = movement.position_authority_identity().1;
    let Some((mut picked, _)) =
        crosshair::resolve_captured(&player, &context, &input.context.attack, &input)
    else {
        return;
    };
    runtime.synchronize(movement.interaction_authority_identity());
    runtime.observe_input(true, false);
    runtime.observe_item_use_delay(item_use.rearm_millis());
    let now = u64::try_from(context.time.elapsed().as_millis()).unwrap_or(u64::MAX);
    let timing = selected_attack_timing(&player, &context.client_world);
    picked.crosshair = runtime.observe_attack_target(
        picked.crosshair,
        timing.is_some_and(|timing| timing.piercing_weapon),
    );
    let sample = runtime.between_ticks_press(&movement).or_else(|| {
        runtime.press_sample(
            picked.crosshair,
            &movement,
            context.effects.recent_tick_count(),
            now,
        )
    });
    let Some((sample, stream)) = sample.zip(context.client_world.stream()) else {
        runtime.cancel_press();
        return;
    };
    let mut press = PressContext {
        refused_destroy: None,
        actor_life: match picked.crosshair {
            Crosshair::Actor(hit) => stream
                .authority()
                .actor(hit.runtime_id)
                .map(|actor| actor.life().life),
            _ => None,
        },
        tick: sample.tick,
        player_position: sample.position,
        input_mode: protocol_input_mode(input.context.mode),
        local_runtime_id: stream.local_player_runtime_id(),
        selection: Some(selection),
        swing_duration: timing
            .and_then(|timing| timing.swing_duration_ticks)
            .map(|ticks| i32::try_from(ticks).unwrap_or(i32::MAX).max(1))
            .unwrap_or_else(|| {
                swing_duration(
                    context
                        .effects
                        .mining_tick(sample.tick, movement.completed_tick())
                        .0,
                )
            }),
        now_millis: now,
        creative: player.facts.player_game_mode() == Some(protocol::PlayerGameMode::Creative),
        item_attack: timing
            .filter(|timing| timing.piercing_weapon)
            .map(|_| ItemAttackPress {
                direction: picked.direction,
            }),
        attack_cooldown: timing.and_then(|timing| timing.attack_cooldown.clone()),
    };
    let caps = player.facts.game_mode_capabilities();
    let focused =
        !context.focus.menu_visible && context.windows.single().is_ok_and(|window| window.focused);
    let mining_active = gameplay::survival_mining::mining_active(caps, focused, true);
    // A block press is refused at its start even where the game mode cannot mine.
    let observation = (picked.crosshair == Crosshair::Block && focused)
        .then(|| {
            crate::survival_mining::observe_destroy_target(
                &player,
                &context,
                {
                    let (origin, ticked) = input.context.attack.block_pick();
                    crate::survival_mining::DestroyPick { origin, ticked }
                },
                caps,
                input.context.mode,
                input.context.identity,
                position,
            )
        })
        .flatten();
    let destroy = match observation {
        Some(gameplay::survival_mining::target::DestroyObservation::Refused(refused)) => {
            press.refused_destroy = Some(refused);
            None
        }
        Some(gameplay::survival_mining::target::DestroyObservation::Target(target))
            if mining_active =>
        {
            Some(target)
        }
        _ => None,
    };
    let authority = player
        .facts
        .server_authoritative_block_breaking()
        .map(gameplay::survival_mining::BlockBreakingAuthority::from_negotiation)
        .unwrap_or(gameplay::survival_mining::BlockBreakingAuthority::Server);
    let completed = movement.completed_tick();
    let effects = &context.effects;
    let network = &context.network;
    let world = &mut context.client_world;
    let admitted = gameplay::melee::admit_attack_press(
        &mut runtime,
        &mut mining,
        &mut swings,
        &mut movement,
        gameplay::melee::AttackFrame {
            attack: Some((picked.crosshair, press.clone())),
            mining_target: destroy.as_ref(),
            allow_mining_start: true,
            attack_held: (input.edge.buttons.held(Action::Attack) && !input.released)
                || context
                    .mod_interaction
                    .as_ref()
                    .is_some_and(|request| request.block_mining),
            authority,
            now_millis: now,
            local_runtime_id: press.local_runtime_id,
        },
        gameplay::melee::AttackEffects {
            send: |packets| {
                network.send_inventory_packets(crosshair::capture_packets(packets, picked.capture))
            },
            swing_duration: |tick| swing_duration(effects.mining_tick(tick, completed).0),
            request_id: |slot, damage| {
                player
                    .inventory
                    .ledger_mut()
                    .begin_mining_request(slot, damage)
            },
            predict_break: |position| {
                if let Some(stream) = world.stream_mut() {
                    stream.predict_block(position, 0, stream.air_block_id());
                }
            },
        },
    );
    if let Some(press_id) = admitted.admitted {
        movement.report_click_aim(press.tick, picked.direction);
        bevy::log::trace!(
            press_id,
            input_sequence = input.context.identity.1.get(),
            tick = press.tick,
            elapsed_millis = now,
            "attack press admitted"
        );
    }
    // An empty settlement leaves the player, and the UI frame reading it, unchanged.
    if !admitted.mining.is_empty() {
        admitted
            .mining
            .settle_inventory(player.inventory.ledger_mut());
    }
    if let Some(hit) = admitted.actor_attack {
        if let Some(block_use) = block_use.as_deref_mut() {
            block_use.record_actor_use(
                context.ui.session_id(),
                hit.runtime_id,
                context.time.elapsed(),
            );
        }
        attack_cues.write(super::attack_cue(&context, hit.runtime_id));
    }
    if let Some(tick) = admitted.rotation_tick
        && let Some(rotation) = picked.action_rotation
    {
        client_interaction::camera::aim_assist::apply_action_rotation(
            rotation,
            &mut view,
            &mut movement,
            tick,
        );
    }
}

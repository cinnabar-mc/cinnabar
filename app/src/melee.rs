//! Attack-press actor picking, melee transactions and local arm swings.
//!
//! One attack per press; a held button never re-attacks. Swings obey the
//! half-swing guard shared with survival mining.

use bevy::{
    ecs::system::SystemParam,
    prelude::{Query, Real, Res, ResMut, Resource, Time, Window, With},
    window::PrimaryWindow,
};
use client_interaction::melee::{MeleeRuntime, SwingTracker};
use client_packs::resource_packs::PackApplication;
use client_runtime::network::NetworkHandle;
use semantic_input::Action;

pub(crate) mod crosshair;
pub(crate) mod held_break;
pub(crate) mod hover;
pub(crate) mod ordered;
mod requested_breaks;
pub(crate) mod server_swings;

use crate::{interaction_override::ModInteraction, ordered_interactions::DispatchPhase};
use client_shell::ui_resources::UiRuntimeResource;
use {
    client_interaction::movement::{
        LocalMovementEffectTimeline, MovementTicker, PhysicsCollisionRegistries,
    },
    client_presentation::local_player::InteractionOriginSnapshot,
    client_state::SemanticInputSnapshot,
    gameplay::mining::{hand_interaction_selection, protocol_input_mode},
    session_world::ClientWorld,
};

use gameplay::melee::{PressContext, press_admission, swing_duration};

/// Retained frame picks shared by immediate attacks and tick-time hover reports.
#[derive(Resource, Default)]
pub(crate) struct MeleeTarget {
    frames: crosshair::FrameInputs,
    /// Input identity of the last successfully resolved frame.
    prepared: Option<(
        semantic_input::identity::InputAuthorityGeneration,
        semantic_input::identity::InputSequence,
        simulation_clock::identity::PositionAuthorityGeneration,
    )>,
    pub(crate) attack: Option<crosshair::ResolvedTarget>,
    /// This pick preceded a pending selection, so it still needs the new hand's rules.
    waiting_for_hand: bool,
    /// What this frame's ray found, whether or not an attack may press on it.
    pub(crate) crosshair: Option<gameplay::melee::Crosshair>,
    hover: Option<hover::HoverReport>,
}

impl session_scope::SessionScoped for MeleeTarget {
    fn next_session(&mut self) -> Self {
        Self::default()
    }
}

impl MeleeTarget {
    /// Hover and the raw crosshair must agree about the hand used to pick.
    fn publish_pick(
        &mut self,
        picked: Option<crosshair::ResolvedTarget>,
        player_runtime: &client_state::PlayerRuntime,
        context: &MeleeContext,
        movement: &MovementTicker,
    ) {
        self.crosshair = picked.map(|picked| picked.crosshair);
        self.hover = picked.map(|picked| {
            // Earlier queued movement must drain before this frame's first local tick.
            let first_tick = movement
                .completed_tick()
                .saturating_sub((context.effects.recent_tick_count() as u64).saturating_sub(1));
            hover::HoverReport {
                first_tick,
                capture: picked.capture,
                snapshot: gameplay::entity_hover::HoverSnapshot {
                    actor: picked.hover,
                    held_item: context.client_world.stream().map_or((0, 0), |stream| {
                        gameplay::entity_hover::held_item_key(
                            player_runtime.selected_stack(),
                            stream.authority(),
                        )
                    }),
                },
            }
        });
    }

    /// Keeps the last published frame on the ray this frame's ticks report.
    pub(crate) fn follow(&mut self, origin: &InteractionOriginSnapshot) {
        self.frames.follow(origin);
    }

    /// Reports whether the current published inputs belong to this movement authority.
    pub(crate) fn has_published_inputs(
        &self,
        position: simulation_clock::identity::PositionAuthorityGeneration,
    ) -> bool {
        self.frames.has_current(position)
    }
}

/// Retains completed actor boxes with this frame's ray for the next frame's interactions.
pub(crate) fn complete_melee_actor_frame(
    world: Res<ClientWorld>,
    movement: Res<MovementTicker>,
    network: Res<NetworkHandle<PackApplication>>,
    mut target: ResMut<MeleeTarget>,
) {
    if target.has_published_inputs(movement.position_authority_identity().1)
        && let Some(stream) = world.stream()
    {
        target
            .frames
            .complete_actor_frame(stream, network.pick_trace().map(AsRef::as_ref));
    }
}

#[derive(SystemParam)]
pub(crate) struct MeleeContext<'w, 's> {
    pub(crate) input: Res<'w, SemanticInputSnapshot>,
    touch: Option<Res<'w, crate::semantic_controls::SemanticTouchTargets>>,
    ordered: Option<Res<'w, crate::ordered_interactions::InteractionRuntime>>,
    #[cfg(not(target_arch = "wasm32"))]
    deferred: Option<Res<'w, crate::modding::inventory::DeferredSelection>>,
    pub(crate) origin: Res<'w, InteractionOriginSnapshot>,
    pub(crate) ui: Res<'w, UiRuntimeResource>,
    pub(crate) focus: Res<'w, client_state::ScreenFocus>,
    pub(crate) windows: Query<'w, 's, &'static Window, With<PrimaryWindow>>,
    pub(crate) client_world: ResMut<'w, ClientWorld>,
    pub(crate) collisions: Res<'w, PhysicsCollisionRegistries>,
    pub(crate) effects: Res<'w, LocalMovementEffectTimeline>,
    pub(crate) network: Res<'w, NetworkHandle<PackApplication>>,
    pub(crate) time: Res<'w, Time<Real>>,
    pub(crate) aim: Res<'w, client_presentation::aim_assist::AimAssistFrame>,
    pub(crate) camera: Res<'w, client_presentation::camera::ServerCameraView>,
    pub(crate) mod_interaction: Option<ResMut<'w, ModInteraction>>,
    pub(crate) physics: Option<Res<'w, client_interaction::movement::LocalPhysicsController>>,
}

impl MeleeContext<'_, '_> {
    /// The current hand may still belong to a previous slot until movement drains.
    fn selection_pending(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.deferred
                .as_deref()
                .is_some_and(crate::modding::inventory::DeferredSelection::pending)
        }
        #[cfg(target_arch = "wasm32")]
        {
            false
        }
    }
}

/// Locally predicted sounds an attack frame voices: mining break cues and actor attacks.
#[derive(SystemParam)]
pub(crate) struct LocalCues<'w> {
    block: bevy::prelude::MessageWriter<'w, client_audio::audio::LocalBlockCue>,
    attack: bevy::prelude::MessageWriter<'w, client_audio::audio::predicted::LocalAttackCue>,
}

/// State shared by attack admission and held mining.
#[derive(SystemParam)]
struct AttackState<'w> {
    target: ResMut<'w, MeleeTarget>,
    runtime: ResMut<'w, MeleeRuntime>,
    mining: ResMut<'w, client_interaction::survival_mining::SurvivalMiningRuntime>,
    swings: ResMut<'w, SwingTracker>,
    item_use: Res<'w, client_interaction::item_use::ItemUseRuntime>,
    block_use: Option<ResMut<'w, client_interaction::block_use::BlockUseRuntime>>,
}

/// Publishes frame inputs and resolves presses through the single published-frame pick.
/// Open screens, spectator mode and an item in use cancel the press.
pub(crate) fn prepare_melee(
    player_runtime: bevy::prelude::Res<client_state::PlayerRuntime>,
    context: MeleeContext,
    mut runtime: ResMut<MeleeRuntime>,
    mut swings: ResMut<SwingTracker>,
    movement: Res<MovementTicker>,
    mut target: ResMut<MeleeTarget>,
    item_use: Res<client_interaction::item_use::ItemUseRuntime>,
) {
    let ordered = context
        .input
        .snapshot()
        .filter(|input| input.ordered.is_some());
    let identity = context.input.snapshot().map(|input| {
        (
            input.authority_generation,
            input.frame_sequence,
            movement.position_authority_identity().1,
        )
    });
    if ordered.is_some() && target.prepared == identity {
        return;
    }
    target.attack = None;
    target.waiting_for_hand = false;
    let picked = target.frames.prepare(
        &player_runtime,
        &context,
        movement.position_authority_identity().1,
    );
    target.prepared = picked.and(identity);
    target.publish_pick(picked, &player_runtime, &context, &movement);
    let item_timing = selected_attack_timing(&player_runtime, &context.client_world);
    swings.sync_ticks_for_item(
        movement.interaction_authority_identity(),
        movement.completed_tick(),
        &context.effects,
        item_timing.and_then(|timing| timing.swing_duration_ticks),
    );

    runtime.synchronize(movement.interaction_authority_identity());
    let attack = context.input.phase(Action::Attack);
    let drop = |reason| {
        if attack.pressed {
            gameplay::movement::note_click_drop("attack", reason);
        }
    };
    if context.input.snapshot().is_none() {
        runtime.cancel();
        return;
    }
    let now_millis = u64::try_from(context.time.elapsed().as_millis()).unwrap_or(u64::MAX);
    let focused =
        !context.focus.menu_visible && context.windows.single().is_ok_and(|window| window.focused);
    // Keep the published pick while a new slot waits. Only the hand that wins
    // the selection can veto the attack or turn a block hit into an item attack.
    let waiting = ordered.is_none() && context.selection_pending();
    if let Err(reason) = press_admission(
        focused && !context.focus.ui_focused,
        player_runtime.facts.player_game_mode(),
        !waiting
            && item_use.vetoes_build_action(
                &player_runtime,
                context
                    .client_world
                    .stream()
                    .map(|stream| stream.authority()),
            ),
    ) {
        drop(reason);
        runtime.cancel();
        return;
    }
    if ordered.is_some() {
        target.attack = picked;
        if !crate::ordered_interactions::is_blocked(context.ordered.as_deref())
            && let Some(picked) = picked
        {
            runtime.observe_attack_target(
                picked.crosshair,
                item_timing.is_some_and(|timing| timing.piercing_weapon),
            );
        }
        return;
    }
    let pending = runtime.observe_input_with_capture(
        attack.pressed,
        attack.held
            || context
                .mod_interaction
                .as_ref()
                .is_some_and(|request| request.block_mining),
        context
            .network
            .pick_trace()
            .map(|_| crosshair::capture_identity(&context)),
    );
    // A position-authority change is resolving; the press waits for it.
    if !movement.accepts_block_interactions() {
        drop("position_authority_pending");
        runtime.defer(now_millis);
        return;
    }
    if !pending {
        runtime.cancel();
        return;
    }
    let Some(mut picked) = picked else {
        drop("no_interaction_ray");
        runtime.defer(now_millis);
        return;
    };
    target.waiting_for_hand = waiting;
    if !waiting {
        picked.crosshair = runtime.observe_attack_target(
            picked.crosshair,
            item_timing.is_some_and(|timing| timing.piercing_weapon),
        );
    }
    target.attack = Some(picked);
}

/// Drains ordered presses before advancing this frame's held mining work once.
pub(crate) fn produce_attacks(
    world: &mut bevy::prelude::World,
    mut windows: bevy::prelude::Local<crate::ordered_interactions::PrimaryWindows>,
) {
    crate::ordered_interactions::drain(world, DispatchPhase::BeforeMovement, &mut windows);
    crate::ordered_interactions::run_cached(world, maintain_attacks, DispatchPhase::BeforeMovement)
        .expect("attack maintenance resources");
}

/// Retry only the press that was waiting for equipment, using this frame's original pick.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn resume_unordered_press(world: &mut bevy::prelude::World) {
    if world
        .get_resource::<MeleeTarget>()
        .is_some_and(|target| target.waiting_for_hand && target.attack.is_some())
        && world
            .get_resource::<MeleeRuntime>()
            .is_some_and(|runtime| runtime.press_pending())
    {
        crate::ordered_interactions::run_cached(
            world,
            maintain_attacks,
            DispatchPhase::AfterMovement,
        )
        .expect("deferred attack resources");
    }
}

/// Admits attack presses and their mining carriers through one ordered queue.
fn maintain_attacks(
    bevy::prelude::In(phase): bevy::prelude::In<DispatchPhase>,
    mut player: ResMut<client_state::PlayerRuntime>,
    mut context: MeleeContext,
    state: AttackState,
    mut movement: ResMut<MovementTicker>,
    mut view: ResMut<client_presentation::local_player::LocalViewPose>,
    mut cues: LocalCues,
) {
    let AttackState {
        mut target,
        mut runtime,
        mut mining,
        mut swings,
        item_use,
        mut block_use,
    } = state;
    let now_millis = u64::try_from(context.time.elapsed().as_millis()).unwrap_or(u64::MAX);
    runtime.observe_item_use_delay(item_use.rearm_millis());
    let mut attack = (|| {
        if context
            .input
            .snapshot()
            .is_some_and(|input| input.ordered.is_some())
        {
            return None;
        }
        if context.selection_pending() {
            return None;
        }
        let mut picked = target.attack?;
        let input = context.input.snapshot()?;
        let stream = context.client_world.stream()?;
        if movement.has_held_release() {
            return None;
        }
        let item = selected_attack_timing(&player, &context.client_world);
        if target.waiting_for_hand {
            // Holding a light block changes which cells obstruct the actor. Use
            // the published ray and boxes again without advancing frame history.
            let resolved = crosshair::resolve_crosshair(
                &player,
                &context,
                &target.frames,
                movement.position_authority_identity().1,
            );
            target.publish_pick(resolved, &player, &context, &movement);
            target.waiting_for_hand = false;
            target.attack = None;
            if item_use.vetoes_build_action(&player, Some(stream.authority())) {
                runtime.cancel();
                return None;
            }
            picked = resolved?;
            picked.crosshair = runtime.observe_attack_target(
                picked.crosshair,
                item.is_some_and(|timing| timing.piercing_weapon),
            );
            target.attack = Some(picked);
        }
        let selection = hand_interaction_selection(&player)?;
        let sample = runtime.between_ticks_press(&movement).or_else(|| {
            runtime.press_sample(
                picked.crosshair,
                &movement,
                context.effects.recent_tick_count(),
                now_millis,
            )
        })?;
        Some((
            picked.crosshair,
            PressContext {
                refused_destroy: None,
                actor_life: match picked.crosshair {
                    gameplay::melee::Crosshair::Actor(hit) => stream
                        .authority()
                        .actor(hit.runtime_id)
                        .map(|actor| actor.life().life),
                    _ => None,
                },
                tick: sample.tick,
                player_position: sample.position,
                input_mode: protocol_input_mode(input.input_mode),
                local_runtime_id: stream.local_player_runtime_id(),
                selection: Some(selection),
                swing_duration: item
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
                now_millis,
                creative: player.facts.player_game_mode()
                    == Some(protocol::PlayerGameMode::Creative),
                item_attack: item.filter(|timing| timing.piercing_weapon).map(|_| {
                    gameplay::melee::ItemAttackPress {
                        direction: picked.direction,
                    }
                }),
                attack_cooldown: item.and_then(|timing| timing.attack_cooldown.clone()),
            },
        ))
    })();
    let focused =
        !context.focus.menu_visible && context.windows.single().is_ok_and(|window| window.focused);
    let held = held_break::HeldMining::read(
        &player,
        &context,
        &target,
        &runtime,
        &item_use,
        block_use.as_deref(),
        focused,
    );
    let active = held.active;
    let attack_held = held.attack;
    let wants_target = active
        && (held.directed || !runtime.actor_in_front())
        && (attack_held || runtime.press_pending());
    // A block press is refused at its start even where the game mode cannot mine.
    let block_press = focused
        && attack
            .as_ref()
            .is_some_and(|(crosshair, _)| *crosshair == gameplay::melee::Crosshair::Block);
    let mut held_ray = None;
    let observation = if wants_target || block_press {
        let origin = target
            .frames
            .tick_ray(movement.position_authority_identity().1)
            .unwrap_or(&context.origin);
        held_ray = origin.outbound_ray().map(|ray| ray.direction().to_array());
        held.observe(&player, &context, &movement, origin)
    } else {
        None
    };
    let destroy = match observation {
        Some(gameplay::survival_mining::target::DestroyObservation::Refused(refused)) => {
            if let Some((_, press)) = attack.as_mut() {
                press.refused_destroy = Some(refused);
            }
            None
        }
        Some(gameplay::survival_mining::target::DestroyObservation::Target(target))
            if wants_target =>
        {
            held.accepts(&target).then_some(target)
        }
        _ => None,
    };
    let local_runtime_id = context
        .client_world
        .stream()
        .map_or(0, |stream| stream.local_player_runtime_id());
    let authority = held_break::authority(&player);
    let completed_tick = movement.completed_tick();
    let allow_mining_start = held_break::allows_start(&context, &item_use, &movement);
    let effects = &context.effects;
    let network = &context.network;
    let world = &mut context.client_world;
    let capture = target
        .attack
        .and_then(|pick| pick.capture)
        .map(|mut state| {
            runtime.synchronize(movement.interaction_authority_identity());
            state.press_frame = runtime
                .pending_capture_frame(now_millis)
                .unwrap_or_default();
            state
        });
    let press_tick = attack.as_ref().map(|(_, press)| press.tick);
    let frame = gameplay::melee::AttackFrame {
        attack,
        mining_target: destroy.as_ref(),
        attack_held,
        allow_mining_start,
        authority,
        now_millis,
        local_runtime_id,
    };
    let effects = gameplay::melee::AttackEffects {
        send: |packets| {
            network.send_inventory_packets(crosshair::capture_packets(packets, capture))
        },
        swing_duration: |tick| swing_duration(effects.mining_tick(tick, completed_tick).0),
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
    };
    let admitted = match phase {
        DispatchPhase::BeforeMovement => gameplay::melee::admit_attack_frame(
            &mut runtime,
            &mut mining,
            &mut swings,
            &mut movement,
            frame,
            effects,
        ),
        DispatchPhase::AfterMovement => gameplay::melee::resume_attack_press(
            &mut runtime,
            &mut mining,
            &mut swings,
            &mut movement,
            frame,
            effects,
        ),
    };
    if let Some((tick, picked)) = press_tick.zip(target.attack)
        && admitted.admitted.is_some()
    {
        movement.report_click_aim(tick, picked.direction);
    }
    if let Some(ray) = held_ray.filter(|_| !held.mod_aimed()) {
        let first = completed_tick.saturating_sub(context.effects.recent_tick_count() as u64) + 1;
        movement.report_held_mining_aim(first, ray);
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
        cues.attack.write(attack_cue(&context, hit.runtime_id));
    }
    if phase == DispatchPhase::BeforeMovement {
        requested_breaks::apply(&player, &mut context, &mut movement, active);
    }
    for cue in mining.take_break_cues() {
        let gameplay::survival_mining::BlockBreakCue::Break {
            position,
            block_runtime_id,
        } = cue;
        cues.block.write(client_audio::audio::LocalBlockCue::Break {
            position,
            block_runtime_id,
        });
    }
    if let Some(tick) = admitted.rotation_tick
        && let Some(rotation) = target.attack.and_then(|picked| picked.action_rotation)
    {
        client_interaction::camera::aim_assist::apply_action_rotation(
            rotation,
            &mut view,
            &mut movement,
            tick,
        );
    }
}

/// Whether `actor` is a mob, which every player is.
pub(crate) fn is_mob(actor: &client_world::ActorSnapshot) -> bool {
    match actor.kind {
        protocol::ActorKind::Player { .. } => true,
        protocol::ActorKind::Entity { .. } => gameplay::melee::is_mob(&actor.entity_fact),
    }
}

/// The local attack sound for an actor attack sent this frame, chosen from the player's
/// latest completed tick. Without local physics the player counts as standing.
pub(crate) fn attack_cue(
    context: &MeleeContext,
    target_runtime_id: u64,
) -> client_audio::audio::predicted::LocalAttackCue {
    let target_is_mob = context
        .client_world
        .stream()
        .and_then(|stream| stream.authority().actor(target_runtime_id))
        .is_none_or(is_mob);
    let physics = context.physics.as_deref();
    let state = physics.and_then(|physics| physics.state());
    let attacker = gameplay::melee::AttackerState {
        effects: context.effects.melee_effects(),
        fall_distance: state.map_or(0.0, |state| state.fall_distance()),
        on_ground: state.is_none_or(|state| state.on_ground),
        on_climbable: state.is_some_and(|state| state.on_climbable_block()),
        in_water: physics.is_some_and(|physics| physics.in_water()),
        riding: physics.is_some_and(|physics| physics.mode() == sim::MovementMode::Riding),
    };
    client_audio::audio::predicted::LocalAttackCue {
        event: gameplay::melee::attack_sound(attacker, target_is_mob).event(),
    }
}

/// Swing history reads the selected item's duration only for ticks in this frame.
pub(crate) fn history_swing_duration(
    effects: &LocalMovementEffectTimeline,
    player: &client_state::PlayerRuntime,
    world: &ClientWorld,
) -> Option<u32> {
    if effects.recent_tick_count() == 0 {
        return None;
    }
    selected_attack_timing(player, world)?.swing_duration_ticks
}

/// Resolves selected-item component facts through the admitted registry and active catalog.
pub(crate) fn selected_attack_timing<'a>(
    player: &client_state::PlayerRuntime,
    world: &'a ClientWorld,
) -> Option<&'a protocol::ItemAttackTiming> {
    let authority = world.stream()?.authority();
    let identifier = authority.stack_identifier(player.selected_backing_stack()?)?;
    authority.item_attack_timing(&identifier)
}

#[cfg(test)]
mod session_tests;

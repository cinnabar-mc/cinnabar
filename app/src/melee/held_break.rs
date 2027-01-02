//! Held mining that finishes its block before the frame's movement tick.

use super::{MeleeContext, MeleeTarget, selected_attack_timing};
use crate::survival_mining::{DestroyPick, observe_destroy_target};
use bevy::prelude::{Res, ResMut, Vec3};
use client_interaction::{
    block_use::BlockUseRuntime,
    item_use::ItemUseRuntime,
    melee::MeleeRuntime,
    movement::{LocomotionState, MovementTicker},
    survival_mining::SurvivalMiningRuntime,
};
use client_presentation::local_player::InteractionOriginSnapshot;
use gameplay::survival_mining::{
    BlockBreakingAuthority, DestroyTarget, target::DestroyObservation,
};
use semantic_input::Action;

/// The held Attack and what a mod directs it at.
pub(super) struct HeldMining {
    pub active: bool,
    pub attack: bool,
    /// The mod's point replaces the crosshair, even past an actor in front.
    pub directed: bool,
    requested: Option<[f32; 3]>,
}

impl HeldMining {
    pub fn read(
        player: &client_state::PlayerRuntime,
        context: &MeleeContext,
        target: &MeleeTarget,
        runtime: &MeleeRuntime,
        item_use: &ItemUseRuntime,
        block_use: Option<&BlockUseRuntime>,
        focused: bool,
    ) -> Self {
        let active = gameplay::survival_mining::mining_active(
            player.facts.game_mode_capabilities(),
            focused,
            context.input.snapshot().is_some(),
        );
        // A start that waits for its tick holds back the release that already ended its press.
        let ordered = context.ordered.as_deref();
        let released = runtime.start_waiting()
            && crate::ordered_interactions::later_button_events(
                ordered,
                &context.input,
                Action::Attack,
            )
            .any(|event| !event.pressed);
        // A Place slide tries Use first. If nothing takes the press, Attack keeps mining.
        let used = block_use.is_some_and(|use_state| {
            use_state.press_consumed() || use_state.last_success_destination().is_some()
        });
        let button = !released
            && crate::ordered_interactions::mining_held(
                ordered,
                &context.input,
                context.touch.as_deref().filter(|_| used),
            );
        let request = context.mod_interaction.as_ref();
        // An item in use ignores a held Attack as it ignores a press, so no held mining starts
        // or continues; queued work already accepted still drains and an existing destroy aborts.
        let attack = active
            && (button || request.is_some_and(|request| request.block_mining))
            && !item_use.vetoes_build_action(
                player,
                context
                    .client_world
                    .stream()
                    .map(|stream| stream.authority()),
            );
        let requested = request
            .and_then(|request| request.block_mining_target)
            .filter(|_| button);
        let directed = requested.is_some()
            && target.attack.is_some_and(|pick| {
                !matches!(pick.crosshair, gameplay::melee::Crosshair::Actor(_))
            })
            && !selected_attack_timing(player, &context.client_world)
                .is_some_and(|item| item.piercing_weapon);
        Self {
            active,
            attack,
            directed,
            requested,
        }
    }

    /// Picks the block along `origin`, or under the mod's point.
    pub fn observe(
        &self,
        player: &client_state::PlayerRuntime,
        context: &MeleeContext,
        movement: &MovementTicker,
        origin: &InteractionOriginSnapshot,
    ) -> Option<DestroyObservation> {
        let input = context.input.snapshot()?;
        let mut origin = origin.clone();
        if let Some(point) = self.requested
            && let Some(ray) = origin.outbound_ray()
        {
            origin.redirect(Vec3::from_array(point) - ray.origin());
        }
        observe_destroy_target(
            player,
            context,
            DestroyPick {
                origin: &origin,
                ticked: context
                    .physics
                    .as_deref()
                    .and_then(|physics| physics.network_position()),
            },
            player.facts.game_mode_capabilities(),
            input.input_mode,
            (input.authority_generation, input.frame_sequence),
            movement.position_authority_identity().1,
        )
    }

    /// Whether a mod's point aims the mining instead of the player.
    pub const fn mod_aimed(&self) -> bool {
        self.requested.is_some()
    }

    /// Whether a picked block is the one a mod asked for, when it asked for one.
    pub fn accepts(&self, target: &DestroyTarget) -> bool {
        self.requested
            .is_none_or(|point| target.position == point.map(|axis| axis.floor() as i32))
    }
}

pub(super) fn authority(player: &client_state::PlayerRuntime) -> BlockBreakingAuthority {
    player.facts.server_authoritative_block_breaking().map_or(
        BlockBreakingAuthority::Server,
        BlockBreakingAuthority::from_negotiation,
    )
}

/// Fresh held mining waits for undispatched edges and an accepted item release.
pub(super) fn allows_start(
    context: &MeleeContext,
    item_use: &ItemUseRuntime,
    movement: &MovementTicker,
) -> bool {
    if context.selection_pending() {
        return false;
    }
    context.ordered.as_deref().is_none_or(|ordered| {
        !ordered.maintenance_pending(&context.input)
            && !crate::ordered_interactions::release_pending(item_use, movement)
    })
}

/// Checks the same tick decision as movement after block use has settled dismount holds.
pub(crate) fn prediction_due(
    collisions: Option<Res<client_interaction::movement::PhysicsCollisionRegistries>>,
    physics: Option<Res<client_interaction::movement::LocalPhysicsController>>,
    movement: Res<MovementTicker>,
    locomotion: Res<LocomotionState>,
    time: Res<bevy::prelude::Time<bevy::prelude::Real>>,
) -> bool {
    collisions.is_some()
        && physics.as_deref().is_some_and(|physics| {
            gameplay::movement::frame_simulates_tick(physics, &movement, &locomotion, time.delta())
        })
}

/// Removes a block held mining finishes on the coming tick, as vanilla destroys blocks
/// before it moves the player.
pub(crate) fn predict_held_break(
    player: Res<client_state::PlayerRuntime>,
    mut context: MeleeContext,
    target: Res<MeleeTarget>,
    mut runtime: ResMut<MeleeRuntime>,
    item_use: Res<ItemUseRuntime>,
    block_use: Option<Res<BlockUseRuntime>>,
    movement: Res<MovementTicker>,
    mut mining: ResMut<SurvivalMiningRuntime>,
) {
    let Some(on_ground) = context
        .physics
        .as_deref()
        .and_then(|physics| physics.state())
        .map(|state| state.on_ground)
    else {
        return;
    };
    let focused =
        !context.focus.menu_visible && context.windows.single().is_ok_and(|window| window.focused);
    let held = HeldMining::read(
        &player,
        &context,
        &target,
        &runtime,
        &item_use,
        block_use.as_deref(),
        focused,
    );
    // A release or a new press this frame decides the tick once it is dispatched.
    if !held.attack
        || (!held.directed && runtime.actor_in_front())
        || crate::ordered_interactions::later_button_events(
            context.ordered.as_deref(),
            &context.input,
            Action::Attack,
        )
        .next()
        .is_some()
    {
        return;
    }
    let Some(DestroyObservation::Target(block)) =
        held.observe(&player, &context, &movement, &context.origin)
    else {
        return;
    };
    if !held.accepts(&block) {
        return;
    }
    let broken = gameplay::melee::predict_held_break(
        &mut runtime,
        &mut mining,
        &movement,
        gameplay::melee::HeldBreakFrame {
            mining_target: &block,
            allow_mining_start: allows_start(&context, &item_use, &movement),
            authority: authority(&player),
            now_millis: u64::try_from(context.time.elapsed().as_millis()).unwrap_or(u64::MAX),
            on_ground,
        },
    );
    if let Some(position) = broken
        && let Some(stream) = context.client_world.stream_mut()
    {
        stream.predict_block(position, 0, stream.air_block_id());
    }
}

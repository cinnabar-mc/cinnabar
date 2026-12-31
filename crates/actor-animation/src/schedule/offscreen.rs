//! Rigs outside the animation view: which they are, and what they still evaluate and commit.
use super::*;
use assets::EntityOffscreenUpdate;

/// Selects only unresolved poses that the current animation view can admit.
pub(super) fn initially_admitted(
    state: &ActorRigState,
    actor: &dyn AnimatedActor,
    view: Option<&ActorAnimationView>,
    exempt: Option<u64>,
    vanilla: Option<&RuntimeEntityAssets>,
    pack: Option<&PackCatalog>,
) -> bool {
    if state.initialized || state.fallback == EntityRigFallback::GeometryOnly {
        return false;
    }
    let catalog = if state.pack {
        pack.map(|pack| &*pack.assets)
    } else {
        vanilla
    };
    catalog.is_some_and(|catalog| !out_of_view(view, exempt, state, actor, catalog))
}

/// A box enclosing any view, for a controller model without authored visible bounds; finite so
/// plane tests stay well defined.
const UNBOUNDED_MODEL: assets::SkinGeometryBounds = assets::SkinGeometryBounds {
    center: [0.0; 3],
    half_extents: [1.0e6; 3],
};

/// Whether the rig sits outside the animation view on both of its last two positions.
pub(super) fn out_of_view(
    view: Option<&ActorAnimationView>,
    exempt: Option<u64>,
    state: &ActorRigState,
    actor: &dyn AnimatedActor,
    assets: &RuntimeEntityAssets,
) -> bool {
    let Some(view) = view.filter(|_| exempt != Some(actor.runtime_id())) else {
        return false;
    };
    let scale = model_scale(state, assets) * actor.render_scale();
    let player = matches!(actor.kind(), ActorKind::Player { .. });
    let base = assets.rig_geometries().get(state.geometry_binding);
    let mut bounds = if let Some(skin) = state.skin_skeleton() {
        skin.prepared.geometry.visible_bounds.unwrap_or_default()
    } else {
        base.and_then(|binding| assets.geometry_visible_bounds(binding.geometry as usize))
            .unwrap_or_default()
    };
    // A player's rig keeps its default model while its controllers draw other models beside it,
    // so any of those reaching into view keeps it animating. A model without authored bounds
    // passes the frustum test, but the player distance limit still applies.
    if player {
        for &geometry in state
            .layer_models
            .skeletons
            .keys()
            .filter(|&&geometry| base.is_none_or(|base| base.geometry != geometry))
        {
            bounds = bounds.union(
                assets
                    .geometry_visible_bounds(geometry as usize)
                    .unwrap_or(UNBOUNDED_MODEL),
            );
        }
    }
    let bounds = crate::actor_culling_bounds(bounds, actor, scale);
    let position = actor.position();
    if view.admits(position, scale, player, bounds) {
        return false;
    }
    let previous = actor.previous_position();
    previous == position || !view.admits(previous, scale, player, bounds)
}

/// What a rig outside the view still evaluates; `None` holds all of it, as it does for every rig
/// beyond the view's range.
pub(super) fn step(
    view: Option<&ActorAnimationView>,
    state: &ActorRigState,
    actor: &dyn AnimatedActor,
    assets: &RuntimeEntityAssets,
) -> Option<Step> {
    let player = matches!(actor.kind(), ActorKind::Player { .. });
    if !view?.in_range(actor.position(), player) {
        return None;
    }
    let pack = state.pack;
    match assets.rig_bindings().get(state.rig_binding)?.offscreen {
        EntityOffscreenUpdate::Hold => None,
        // A new rig poses once, so it has a pose to hold.
        EntityOffscreenUpdate::Effects if state.initialized => Some(Step::Effects { pack }),
        EntityOffscreenUpdate::Effects | EntityOffscreenUpdate::BonesAndEffects => {
            Some(Step::Evaluate { pack })
        }
    }
}

impl Ledger<'_> {
    /// Commits a tick that posed no bone. It keeps the tick's starting inputs, so a rig that
    /// returns to view can still pose that tick without running its scripts and effects again.
    pub(super) fn commit_effects(&mut self, job: &mut TickJob<'_>, mut evaluated: EvaluatedState) {
        let state = &mut *job.state;
        state.clips.held = false;
        clip_events::commit(
            &mut state.clips,
            (job.lifetime, state.pack, state.rig_binding),
            std::mem::take(&mut evaluated.clip_effects),
            false,
            &mut self.clip_effects,
        );
        replay::Replay::commit(state, &mut evaluated, &job.context, self.tick, false, true);
        // Scripts that ran on no longer match the held frame.
        state.render_frame = None;
        if state.reset_pending {
            state.reset_pending = false;
            state.reset_generation = self.take_reset_generation();
            state.animation_epoch = self.tick;
        }
    }
}

/// Holds the pose of a rig outside the view. View facts its draws may still read stay live;
/// the actor's own item facts hold with the pose until the rig animates again.
pub(super) fn hold_culled(
    state: &mut ActorRigState,
    context: &ActorTickContext,
    advance_history: bool,
    tick: u64,
) {
    state.query_context.combat_visuals = context.combat_visuals;
    state.query_context.camera_rotation = context.camera_rotation;
    state.query_context.camera_position = context.camera_position;
    state.culled = true;
    if advance_history {
        hold_pose_history(state);
    }
    state.completed_tick = tick;
}

/// Collapses both interpolation endpoints onto the last committed pose.
pub(super) fn hold_pose_history(state: &mut ActorRigState) {
    state.previous.clone_from(&state.current);
    if let Some(head) = state.head_rotation.as_mut() {
        head.previous = head.current;
    }
    if let Some(frame) = state.render_frame.as_mut() {
        frame.hold_motion();
    }
}

/// Only direct clips with ordinary elapsed clocks can miss a pose without skipping
/// a controller transition, an authored clock update or a scheduled effect.
fn pose_only(state: &ActorRigState, assets: &RuntimeEntityAssets) -> bool {
    let rig = &assets.rig_bindings()[state.rig_binding];
    let geometry = &assets.rig_geometries()[state.geometry_binding];
    if !state.controllers.is_empty()
        || geometry.controller_count != 0
        || !state.server_animations.is_empty()
        || rig.pre_animation.is_some()
        || state.may_sample_camera
        || state.clips.held
    {
        return false;
    }
    let first = geometry.first_animation as usize;
    assets.rig_animations()[first..first + geometry.animation_count as usize]
        .iter()
        .all(|binding| {
            let index = state
                .skin
                .clips
                .clip(Some(binding.name))
                .unwrap_or(binding.clip);
            let clip = &assets.animation_clips()[index as usize];
            binding.weight.is_none()
                && clip.anim_time_update.is_none()
                && assets.clip_schedule(clip.symbol).is_none()
        })
}

/// Motion has already advanced. Require two consecutive comparable visible observations,
/// including the completed equipment context, before holding a single interpolation endpoint.
pub(super) fn pace(
    state: &mut ActorRigState,
    actor: &dyn AnimatedActor,
    context: &ActorTickContext,
    view: &ActorAnimationView,
    tick: u64,
    assets: &RuntimeEntityAssets,
) -> bool {
    const DISTANCE: f32 = 24.0;
    let position = actor.position();
    let squared = position
        .into_iter()
        .zip(view.camera)
        .map(|(p, c)| (p - c) * (p - c))
        .sum::<f32>();
    if !state.initialized
        || state.culled
        || state.reset_pending
        || !squared.is_finite()
        || squared <= DISTANCE * DISTANCE
        || context.is_local
        || context.is_local_player
        || context.is_local_first_person
        || context.is_riding
        || context.ridden.is_some()
        || context.has_player_rider
        || context.has_rider
        || context.is_flying
        || actor.previous_position() != position
        || actor.velocity() != [0.0; 3]
        || actor.native_velocity() != [0.0; 3]
        || !pose_only(state, assets)
        || actor.hurt_time() != 0
        || actor.shows_damage()
        || actor.shake_time() != 0
        || actor.is_using_item()
        || actor.is_dead()
        || actor.is_on_fire()
        || actor.shows_fire()
        || actor.creeper_swell_changes()
        || actor.dragon_flap_phase().is_some()
        || state.local_swing.is_some()
        || state.motion.swing_start().is_some()
        || state.remote_swing().is_some()
    {
        return false;
    }
    let mut history = state.history.iter().rev();
    let (Some(now), Some(last)) = (history.next(), history.next()) else {
        return false;
    };
    if now.position_delta != [0.0; 3]
        || now.move_speed != 0.0
        || now.item_use_ticks != 0
        || now.body_yaw != last.body_yaw
        || now.yaw != last.yaw
        || now.head_yaw != last.head_yaw
        || now.pitch != last.pitch
        || now.on_ground != last.on_ground
        || now.swim_amount != last.swim_amount
        || now.arm_height != 1.0
        || now.off_hand_arm_height != 1.0
    {
        return false;
    }
    let idle = &mut state.scratch.get().idle;
    let same = idle.as_ref().is_some_and(|(_, old, _)| {
        old.metadata() == actor.metadata()
            && old.int_properties() == actor.int_properties()
            && old.float_properties() == actor.float_properties()
            && old.health() == actor.health()
            && old.fluid() == actor.fluid()
            && old.player_game_mode() == actor.player_game_mode()
            && old.render_scale() == actor.render_scale()
    });
    if !same {
        *idle = Some((tick, actor.to_shared(), view.camera));
        return false;
    }
    let (previous, _, camera) = idle.as_mut().unwrap();
    let consecutive = previous.checked_add(1) == Some(tick) && *previous == state.completed_tick;
    let moved = *camera != view.camera;
    *previous = tick;
    *camera = view.camera;
    let old = &state.query_context;
    if !consecutive
        || moved
        || actor.runtime_id() & 1 == tick & 1
        || old.main_hand != context.main_hand
        || old.off_hand != context.off_hand
        || old.held_variants != context.held_variants
        || old.held_item_facts != context.held_item_facts
        || old.held_custom_tags != context.held_custom_tags
        || old.main_hand_slot != context.main_hand_slot
        || old.main_hand_stack_id != context.main_hand_stack_id
        || old.main_hand_metadata != context.main_hand_metadata
        || old.armor != context.armor
        || old.equipment_count != context.equipment_count
        || old.main_hand_max_use_ticks != context.main_hand_max_use_ticks
        || old.off_hand_max_use_ticks != context.off_hand_max_use_ticks
        || old.main_hand_swing_seconds != context.main_hand_swing_seconds
        || old.main_hand_is_spear != context.main_hand_is_spear
        || old.hand_charged != context.hand_charged
        || old.combat_visuals != context.combat_visuals
        || old.has_cape != context.has_cape
        || old.world_game_mode != context.world_game_mode
    {
        return false;
    }
    hold_pose_history(state);
    state.completed_tick = tick;
    true
}

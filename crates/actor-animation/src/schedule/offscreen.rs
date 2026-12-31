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

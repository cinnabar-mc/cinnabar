//! Samples ordinary remote bodies between ordered admission-budget barriers.
use super::*;

/// One admitted remote body, held so the queue publishes in admission order.
pub(super) struct RemoteBody<'a> {
    pub presentation: ActorRigPresentation,
    /// The rig and actor of a player awaiting the queue's shared pose sample; other bodies are
    /// already finished.
    pub unsampled: Option<(
        actor_animation::ActorRigSnapshot<'a>,
        &'a client_world::ActorSnapshot,
    )>,
}

#[cfg(test)]
thread_local! {
    /// Shared pose samples taken on this test thread.
    pub(in super::super) static PLAYER_SAMPLES: std::cell::Cell<u32> =
        const { std::cell::Cell::new(0) };
}

/// Whether admitting a mob or object can spend the frame budget queued players still need.
pub(super) fn may_spend_budget(
    rig: &actor_animation::ActorRigSnapshot<'_>,
    frame: Option<&actor_animation::ActorRenderFrame<'_>>,
) -> bool {
    frame.is_some_and(|frame| frame.samples_during_admission(rig.actor.runtime_id))
        || crate::presentation::actors::rig_may_replace_geometry(rig, frame)
}

/// Finishes every queued body before the next admission step can spend the shared budget. `ids`
/// is storage reused between samples.
#[allow(clippy::too_many_arguments)]
pub(super) fn publish(
    pending: &mut Vec<RemoteBody<'_>>,
    ids: &mut Vec<u64>,
    frame: Option<&mut actor_animation::ActorRenderFrame<'_>>,
    cull_view: Option<ActorCullView>,
    combat_visuals: render_api::CombatVisuals,
    poses: &mut PoseConversions,
    profiler: Option<&RuntimeStageProfiler>,
    skin_rigs: &mut SkinRigCache,
    mut equipment: Option<&mut EquipmentRuntime>,
    new_geometries: &mut Vec<render_model::ActorRigGeometry>,
    remote_skin_layers: &mut RemoteSkinLayers,
    remotes: &mut Vec<ActorRigPresentation>,
) {
    if pending.is_empty() {
        return;
    }
    let Some(frame) = frame else {
        return;
    };
    ids.clear();
    ids.extend(
        pending
            .iter()
            .filter_map(|body| Some(body.unsampled.as_ref()?.0.actor.runtime_id)),
    );
    let sampling = profiler.map(|profiler| profiler.time(RuntimeStage::ActorPoseSampling));
    #[cfg(test)]
    PLAYER_SAMPLES.set(PLAYER_SAMPLES.get() + 1);
    frame.sample_remote_players(ids);
    drop(sampling);
    for RemoteBody {
        mut presentation,
        unsampled,
    } in pending.drain(..)
    {
        let Some((rig, actor)) = unsampled else {
            remotes.push(presentation);
            continue;
        };
        let skin = hand::NativePoseCache::apply_frame_body(frame, &mut presentation, poses);
        if let Some(skin) = &skin {
            remote_skin_layers.insert(rig.actor.runtime_id, skin.clone());
        }
        let admission_rig =
            emote_geometry::skin_layer_snapshot(rig, None, None, skin.as_ref().map(AsRef::as_ref));
        if !crate::presentation::actors::admit_frame_bounds(
            &mut presentation,
            &admission_rig,
            actor,
            cull_view,
            Some(frame),
        ) {
            continue;
        }
        preparation::register_player_skin(
            &mut presentation,
            &rig,
            skin_rigs,
            equipment.as_deref_mut(),
            new_geometries,
        );
        presentation.submission.overlay_rgba8 =
            crate::presentation::combat::overlay(actor, combat_visuals);
        remotes.push(presentation);
    }
}

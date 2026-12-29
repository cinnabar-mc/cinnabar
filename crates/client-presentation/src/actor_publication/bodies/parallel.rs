//! Samples a frame's ordinary remote bodies together, once every actor has been admitted.
use super::*;

/// One admitted remote body, held so the queue publishes in admission order.
pub(super) struct RemoteBody<'a> {
    pub presentation: ActorRigPresentation,
    /// Players and geometry-selecting mobs awaiting their sample, with equipment visibility.
    pub unsampled: Option<(
        actor_animation::ActorRigSnapshot<'a>,
        &'a client_world::ActorSnapshot,
        bool,
    )>,
}

#[cfg(test)]
thread_local! {
    /// Shared pose samples taken on this test thread.
    pub(in super::super) static PLAYER_SAMPLES: std::cell::Cell<u32> =
        const { std::cell::Cell::new(0) };
}

/// Samples every queued body at once, then publishes all of them in admission order. Actors that
/// had to sample while being admitted have already spent their share of the budget. `ids` is
/// storage reused between frames.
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
        let Some((rig, actor, equipment_in_view)) = unsampled else {
            remotes.push(presentation);
            continue;
        };
        let skin = if matches!(actor.kind, protocol::ActorKind::Player { .. }) {
            hand::NativePoseCache::apply_frame_body(frame, &mut presentation, poses)
        } else {
            None
        };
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
        ) && !equipment_in_view
        {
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

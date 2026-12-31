//! Samples a frame's ordinary remote bodies together, once every actor has been admitted.
use super::*;

/// One admitted remote body, held so the queue publishes in admission order.
pub(super) struct RemoteBody {
    pub presentation: ActorRigPresentation,
    pub index: usize,
    /// Whether equipment alone keeps the body in view, for one awaiting its sample. Absent once
    /// the body was posed and admitted, and only waits for nearer ones to register their models.
    pub unsampled: Option<bool>,
}

#[cfg(test)]
thread_local! {
    /// Shared pose samples taken on this test thread.
    pub(in super::super) static PLAYER_SAMPLES: std::cell::Cell<u32> =
        const { std::cell::Cell::new(0) };
}

/// Samples every queued body at once, then publishes all of them in admission order. Actors that
/// had to sample while being admitted have already spent their share of the budget. `samples` paces
/// the bodies still awaiting theirs.
#[allow(clippy::too_many_arguments)]
pub(super) fn publish(
    (stream, stacks, paced, artwork): (&WorldStream, &mut RemoteEquipment, bool, [u8; 32]),
    pending: &mut Vec<RemoteBody>,
    rigs: &[AdmittedRig<'_>],
    alpha: f32,
    samples: &[actor_animation::PacedSample],
    frame: Option<&mut actor_animation::ActorRenderFrame<'_>>,
    cull_view: Option<ActorCullView>,
    combat_visuals: render_api::CombatVisuals,
    poses: &mut PoseConversions,
    profiler: Option<&RuntimeStageProfiler>,
    skin_rigs: &mut SkinRigCache,
    mut equipment: Option<&mut EquipmentRuntime>,
    new_geometries: &mut Vec<render_model::ActorRigGeometry>,
    emotes: &bevy::platform::collections::HashMap<u64, actor_animation::CustomEmotePose>,
    remote_skin_layers: &mut RemoteSkinLayers,
    remotes: &mut Vec<ActorRigPresentation>,
) {
    if pending.is_empty() {
        return;
    }
    let Some(frame) = frame else {
        return;
    };
    let sampling = profiler.map(|profiler| profiler.time(RuntimeStage::ActorPoseSampling));
    #[cfg(test)]
    PLAYER_SAMPLES.set(PLAYER_SAMPLES.get() + 1);
    frame.sample_paced(samples);
    drop(sampling);
    for RemoteBody {
        mut presentation,
        index,
        unsampled,
    } in pending.drain(..)
    {
        let (actor, ref rig) = rigs[index];
        let id = rig.actor.runtime_id;
        if let Some(equipment_in_view) = unsampled {
            let skin = if matches!(actor.kind, protocol::ActorKind::Player { .. }) {
                hand::NativePoseCache::apply_frame_body(frame, &mut presentation, poses)
            } else {
                None
            };
            let admission_rig = skin.as_ref().map(|layers| {
                emote_geometry::skin_layer_snapshot(*rig, None, None, Some(layers.as_ref()))
            });
            if !crate::presentation::actors::admit_frame_bounds(
                &mut presentation,
                admission_rig.as_ref().unwrap_or(rig),
                actor,
                cull_view,
                Some(frame),
            ) && !equipment_in_view
            {
                continue;
            }
            if let Some(skin) = skin {
                remote_skin_layers.insert(id, skin);
            }
        }
        let emote_rig = emotes.get(&id).map(|pose| pose.snapshot(*rig));
        preparation::register_player_skin(
            &mut presentation,
            emote_rig.as_ref().unwrap_or(rig),
            skin_rigs,
            equipment.as_deref_mut(),
            new_geometries,
        );
        presentation.submission.overlay_rgba8 =
            crate::presentation::combat::overlay(actor, combat_visuals);
        if paced
            && unsampled.is_some()
            && matches!(actor.kind, protocol::ActorKind::Player { .. })
            && let Some(layers) = frame.sampled_layers(id)
            && layers.skin.is_empty()
            && layers.render.len() <= 1
            && !layers.render.iter().any(|layer| {
                layer.geometry.is_some() || layer.material_state.is_some_and(|state| state.glint)
            })
            && rig.skin_layers.is_empty()
            && rig.skin_geometry.is_none()
            && !actor.is_gliding()
            && !actor.is_spinning()
            && !actor.is_on_fire()
            && actor.status.death_time == 0
        {
            stacks.stage_player(stream, &presentation, combat_visuals, artwork, alpha);
        }
        remotes.push(presentation);
    }
}

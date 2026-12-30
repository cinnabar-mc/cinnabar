//! Samples ordinary remote bodies together after nearest-first pacing.
use super::*;
use crate::presentation::actors::{SampledPose, admit_sampled_bounds};

/// Keep a 30-player crowd on the caller after the animation pool has already run.
const BODIES_PER_TASK: usize = 32;

pub(super) struct PreparedBody {
    visible: bool,
    tick: Option<retained::Tick>,
    converted: Option<SampledPose>,
    skin: Option<actor_animation::SharedRenderLayers<'static>>,
}

/// One admitted remote body, held so the queue publishes in admission order.
pub(super) struct RemoteBody<'a> {
    pub presentation: ActorRigPresentation,
    pub rig: actor_animation::ActorRigSnapshot<'a>,
    pub actor: &'a client_world::ActorSnapshot,
    /// Whether equipment alone keeps the body in view, for one awaiting its sample. Absent once
    /// the body was posed and admitted, and only waits for nearer ones to register their models.
    pub unsampled: Option<bool>,
    pub replaces_geometry: bool,
    pub sampled: Option<actor_animation::SharedRenderLayers<'a>>,
    pub prepared: Option<PreparedBody>,
}

#[cfg(test)]
thread_local! {
    /// Shared pose samples taken on this test thread.
    pub(in super::super) static PLAYER_SAMPLES: std::cell::Cell<u32> =
        const { std::cell::Cell::new(0) };
    /// Reused bodies admitted directly from their placed local box.
    pub(in super::super) static REUSED_BOUNDS: std::cell::Cell<u32> =
        const { std::cell::Cell::new(0) };
}

/// Converts and culls disjoint bodies. Workers only read completed samples and never
/// spend controller budget or assign skin slots.
fn prepare(
    group: &mut [RemoteBody<'_>],
    view: Option<ActorCullView>,
    poses: &PoseConversions,
    retained: &RemoteSkinLayers<'_>,
) {
    for body in group {
        let Some(equipment_in_view) = body.unsampled else {
            continue;
        };
        let presentation = &mut body.presentation;
        let sample = body.sampled.as_ref();
        let (reused, mut skin) = retained.check_sample(sample, presentation);
        let tick = (!reused).then(|| retained.tick(presentation)).flatten();
        let mut converted = None;
        if !reused
            && matches!(body.actor.kind, protocol::ActorKind::Player { .. })
            && let Some((conversion, persona)) = sample.and_then(|sample| {
                hand::NativePoseCache::prepare_frame_body(sample, presentation, poses)
            })
        {
            converted = Some(conversion);
            skin = persona;
        }
        let persona = skin
            .as_ref()
            .map(AsRef::as_ref)
            .unwrap_or(body.rig.skin_layers);
        let visible = if reused && !body.replaces_geometry && persona.is_empty() {
            // Placement already refreshed the collision union when the scale changed.
            #[cfg(test)]
            REUSED_BOUNDS.set(REUSED_BOUNDS.get() + 1);
            render_model::actor_rig_submission_is_visible(&presentation.submission, view)
        } else {
            let admission = actor_animation::ActorRigSnapshot {
                skin_layers: persona,
                ..body.rig
            };
            admit_sampled_bounds(
                presentation,
                &admission,
                body.actor,
                view,
                body.replaces_geometry,
                sample.map(|layers| layers.render.as_ref()),
            )
        } || equipment_in_view;
        body.prepared = Some(PreparedBody {
            visible,
            tick,
            converted,
            skin,
        });
    }
}

/// Samples every queued body at once, then publishes all of them in admission order. Actors that
/// had to sample while being admitted have already spent their share of the budget. `samples` paces
/// the bodies still awaiting theirs.
#[allow(clippy::too_many_arguments)]
pub(super) fn publish<'a>(
    pending: &mut Vec<RemoteBody<'a>>,
    samples: &[actor_animation::PacedSample],
    frame: Option<&mut actor_animation::ActorRenderFrame<'a>>,
    cull_view: Option<ActorCullView>,
    combat_visuals: render_api::CombatVisuals,
    poses: &mut PoseConversions,
    profiler: Option<&RuntimeStageProfiler>,
    skin_rigs: &mut SkinRigCache,
    mut equipment: Option<&mut EquipmentRuntime>,
    new_geometries: &mut Vec<render_model::ActorRigGeometry>,
    emotes: &bevy::platform::collections::HashMap<u64, actor_animation::CustomEmotePose>,
    remote_skin_layers: &mut RemoteSkinLayers<'_>,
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
    for body in pending.iter_mut().filter(|body| body.unsampled.is_some()) {
        body.sampled = frame.layers_with_skin(body.rig.actor.runtime_id);
    }
    let fresh = samples.len().saturating_sub(frame.animation_work().held);
    if fresh >= 2 * BODIES_PER_TASK
        && let Some(pool) = bevy::tasks::ComputeTaskPool::try_get()
        && pool.thread_num() > 1
    {
        let tasks = (fresh / BODIES_PER_TASK).min(pool.thread_num());
        let chunk = pending.len().div_ceil(tasks);
        let poses = &*poses;
        let retained = &*remote_skin_layers;
        let _ = pool.scope(|scope| {
            for group in pending.chunks_mut(chunk) {
                scope.spawn(async move {
                    prepare(group, cull_view, poses, retained);
                });
            }
        });
    } else {
        prepare(pending, cull_view, poses, remote_skin_layers);
    }
    for RemoteBody {
        mut presentation,
        rig,
        actor,
        prepared,
        sampled,
        ..
    } in pending.drain(..)
    {
        let id = rig.actor.runtime_id;
        let mut tick = None;
        if let Some(prepared) = prepared {
            if let Some(conversion) = prepared.converted {
                poses.store_sampled(id, conversion);
            }
            if let Some(skin) = prepared.skin {
                remote_skin_layers.skins.insert(id, skin);
            }
            if !prepared.visible {
                continue;
            }
            tick = prepared.tick;
        }
        let registration = emotes.get(&id).map_or(rig, |pose| pose.snapshot(rig));
        if let Some(geometry) = registration.skin_geometry
            && !skin_rigs.touch(presentation.submission.input.rig, geometry)
        {
            preparation::register_player_skin(
                &mut presentation,
                &registration,
                skin_rigs,
                equipment.as_deref_mut(),
                new_geometries,
            );
            if tick.is_none() {
                remote_skin_layers.readmit(&presentation);
            }
        }
        if let Some(tick) = tick {
            remote_skin_layers.remember(sampled.as_ref(), &presentation, tick);
        }
        presentation.submission.overlay_rgba8 =
            crate::presentation::combat::overlay(actor, combat_visuals);
        remotes.push(presentation);
    }
}

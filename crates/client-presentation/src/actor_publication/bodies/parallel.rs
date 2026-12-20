//! Samples ordinary remote bodies between ordered admission-budget barriers.
use super::*;

/// Prepares adjacent mandatory scale samples before the first player's bounds are tested.
/// The caller has already drained pending body work. Stop at any candidate whose sample
/// might depend on visibility, so the frame budget is consumed in the same order.
pub(super) fn sample_scales<'a>(
    first: actor_animation::ActorRigSnapshot<'a>,
    rigs: &mut std::iter::Peekable<impl Iterator<Item = actor_animation::ActorRigSnapshot<'a>>>,
    scaled: &mut std::collections::VecDeque<actor_animation::ActorRigSnapshot<'a>>,
    frame: &mut actor_animation::ActorRenderFrame<'a>,
    stream: &WorldStream,
    partial_tick: f32,
    view: Option<ActorCullView>,
) {
    while let Some(next) = rigs.next_if(|rig| {
        let id = rig.actor.runtime_id;
        frame.samples_rig_scale(id)
            && stream.authority().actor(id).is_some_and(|actor| {
                actor.painting.is_none()
                    && crate::presentation::actors::actor_is_render_candidate(
                        actor,
                        partial_tick,
                        view,
                    )
            })
    }) {
        scaled.push_back(next);
    }
    if !scaled.is_empty() {
        frame.sample_ordered_iter(
            std::iter::once(first.actor.runtime_id)
                .chain(scaled.iter().map(|rig| rig.actor.runtime_id)),
        );
    }
}

pub(super) struct RemoteBody<'a> {
    pub rig: actor_animation::ActorRigSnapshot<'a>,
    pub actor: &'a client_world::ActorSnapshot,
    pub presentation: ActorRigPresentation,
    pub endpoints: crate::presentation::actors::SampledEndpoints,
    pub skin: Option<Arc<[actor_animation::SkinRenderLayer]>>,
}

impl actor_animation::FrameBody for RemoteBody<'_> {
    fn runtime_id(&self) -> u64 {
        self.rig.actor.runtime_id
    }

    fn apply_layers(&mut self, layers: &actor_animation::ActorRenderLayers<'_>) {
        self.skin = hand::NativePoseCache::apply_body_layers(
            layers,
            &mut self.presentation,
            Some(&mut self.endpoints),
        );
    }
}

/// Finishes every queued body before the next admission step can spend the shared budget.
#[allow(clippy::too_many_arguments)]
pub(super) fn publish(
    pending: &mut Vec<RemoteBody<'_>>,
    frame: Option<&mut actor_animation::ActorRenderFrame<'_>>,
    cull_view: Option<ActorCullView>,
    combat_visuals: render_api::CombatVisuals,
    poses: &mut PoseConversions,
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
    // These bodies already have both tick endpoints. Later layer and equipment readers
    // must use the same sample, even when another player still needs full replay.
    static CROWD_MODE: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        std::env::var("CINNABAR_CROWD_MODE").is_ok_and(|value| value == "1")
    });
    if *CROWD_MODE {
        for body in pending.iter() {
            frame.prefer_remote_player_tick(body.rig.actor.runtime_id);
        }
    }
    frame.sample_bodies(pending);
    for RemoteBody {
        rig,
        actor,
        mut presentation,
        endpoints,
        skin,
    } in pending.drain(..)
    {
        if let Some(slot) = poses.sampled_endpoints(rig.actor.runtime_id) {
            *slot = endpoints;
        }
        let admission_rig = emote_geometry::skin_layer_snapshot(rig, None, None, skin.as_deref());
        if !crate::presentation::actors::admit_frame_bounds(
            &mut presentation,
            &admission_rig,
            actor,
            cull_view,
            Some(frame),
        ) {
            continue;
        }
        if !admission_rig.skin_layers.is_empty() {
            remote_skin_layers.insert(rig.actor.runtime_id, skin);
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

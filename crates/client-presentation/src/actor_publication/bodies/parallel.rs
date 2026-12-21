//! Samples ordinary remote bodies between ordered admission-budget barriers.
use super::*;
use crate::presentation::equipment::ActorEquipmentInput;

/// Prepares adjacent mandatory scale samples before the first player's bounds are tested.
/// The caller has already drained pending body work. Stop at any candidate whose sample
/// might depend on visibility, so the frame budget is consumed in the same order.
pub(super) fn sample_scales<'a>(
    first: u64,
    rigs: &mut std::iter::Peekable<impl Iterator<Item = BodyRig<'a>>>,
    scaled: &mut std::collections::VecDeque<BodyRig<'a>>,
    frame: &mut actor_animation::ActorRenderFrame<'a>,
    partial_tick: f32,
    view: Option<ActorCullView>,
) {
    while let Some(next) = rigs.next_if(|&(actor, rig)| {
        actor.painting.is_none()
            && rig.samples_rig_scale(actor)
            && crate::presentation::actors::actor_is_render_candidate(actor, partial_tick, view)
    }) {
        scaled.push_back(next);
    }
    if !scaled.is_empty() {
        frame.sample_ordered_iter(
            std::iter::once(first).chain(scaled.iter().map(|(_, rig)| rig.runtime_id())),
        );
    }
}

pub(super) struct RemoteBody<'a> {
    pub rig: actor_animation::ActorRigSnapshot<'a>,
    pub actor: &'a client_world::ActorSnapshot,
    pub stream: Option<&'a WorldStream>,
    pub view: Option<&'a ActorCullView>,
    pub items: Option<Box<Option<ActorEquipmentInput>>>,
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
        if let Some(stream) = self.stream {
            equipment_layers::sample_remote_items(
                stream,
                &self.presentation.submission,
                self.view,
                &mut self.items,
            );
        }
    }
}

/// How remote player animation trades detail for crowd frame time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::actor_publication) enum CrowdMode {
    Exact,
    Adaptive,
    /// Remote players draw their completed tick, and their finished layers are reused
    /// between ticks.
    Tick,
}

impl CrowdMode {
    /// Remote players reuse recent layers by default; `0` samples every frame and `1` draws
    /// completed ticks.
    fn from_setting(value: Option<&str>) -> Self {
        match value {
            Some("0") => Self::Exact,
            Some("1") => Self::Tick,
            _ => Self::Adaptive,
        }
    }
}

impl Default for CrowdMode {
    /// The `CINNABAR_CROWD_MODE` launch setting, read once per process.
    fn default() -> Self {
        static MODE: std::sync::LazyLock<CrowdMode> = std::sync::LazyLock::new(|| {
            CrowdMode::from_setting(std::env::var("CINNABAR_CROWD_MODE").as_deref().ok())
        });
        *MODE
    }
}

/// Finishes every queued body before the next admission step can spend the shared budget.
#[allow(clippy::too_many_arguments)]
pub(super) fn publish(
    pending: &mut Vec<RemoteBody<'_>>,
    frame: Option<&mut actor_animation::ActorRenderFrame<'_>>,
    (cull_view, combat_visuals, mode): (
        Option<ActorCullView>,
        render_api::CombatVisuals,
        CrowdMode,
    ),
    retained: &mut super::super::retained::RetainedRemotes,
    poses: &mut PoseConversions,
    skin_rigs: &mut SkinRigCache,
    mut equipment: Option<&mut EquipmentRuntime>,
    new_geometries: &mut Vec<render_model::ActorRigGeometry>,
    remote_skin_layers: &mut RemoteSkinLayers,
    remotes: &mut Vec<ActorRigPresentation>,
    profiler: Option<&RuntimeStageProfiler>,
) {
    if pending.is_empty() {
        return;
    }
    let Some(frame) = frame else {
        return;
    };
    let poses_timer = profiler.map(|p| p.time(RuntimeStage::ActorRemotePoses));
    // Share the selected body sample with all equipment and layer readers this frame.
    // Only bodies drawn from their completed tick poses may be reused until the next tick.
    let mut ticked = Vec::new();
    match mode {
        CrowdMode::Exact => frame.sample_bodies(pending),
        CrowdMode::Adaptive => frame.sample_remote_bodies(pending),
        CrowdMode::Tick => {
            ticked.extend(
                pending
                    .iter()
                    .map(|body| frame.prefer_remote_player_tick(body.rig.actor.runtime_id)),
            );
            frame.sample_bodies(pending);
        }
    }
    drop(poses_timer);
    let _admission = profiler.map(|p| p.time(RuntimeStage::ActorRemoteAdmission));
    for (
        index,
        RemoteBody {
            rig,
            actor,
            mut presentation,
            endpoints,
            skin,
            items,
            stream: _,
            view: _,
        },
    ) in pending.drain(..).enumerate()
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
        if let (Some(equipment), Some(items)) = (equipment.as_deref_mut(), items)
            && items.is_some()
        {
            equipment.sampled_items.insert(rig.actor.runtime_id, items);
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
        if ticked.get(index).copied().unwrap_or(false) {
            retained.sampled(&rig);
        }
        remotes.push(presentation);
    }
}

#[cfg(test)]
mod tests {
    use super::CrowdMode;

    #[test]
    fn remote_players_reuse_recent_layers_unless_a_mode_is_chosen() {
        for setting in [None, Some(""), Some("adaptive"), Some("unknown")] {
            assert_eq!(CrowdMode::from_setting(setting), CrowdMode::Adaptive);
        }
        assert_eq!(CrowdMode::from_setting(Some("0")), CrowdMode::Exact);
        assert_eq!(CrowdMode::from_setting(Some("1")), CrowdMode::Tick);
    }
}

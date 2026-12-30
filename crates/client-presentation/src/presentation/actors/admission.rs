/// Admits non-player actors inside vanilla's camera-centred candidate cube, including its edge.
pub fn within_actor_candidate_cube(position: [f32; 3], camera: [f32; 3]) -> bool {
    within_cube(
        position,
        camera,
        render_model::ACTOR_CANDIDATE_RADIUS_BLOCKS,
    )
}

/// Whether the Entity Distance setting draws a non-player at `position`. The full distance adds
/// no limit, so callers keep their own.
pub fn within_entity_distance(
    position: [f32; 3],
    camera: [f32; 3],
    distance: render_api::EntityDistance,
) -> bool {
    distance.is_full()
        || within_cube(
            position,
            camera,
            distance.scale(render_model::ACTOR_CANDIDATE_RADIUS_BLOCKS),
        )
}

fn within_cube(position: [f32; 3], camera: [f32; 3], radius: f32) -> bool {
    !(0..3).any(|axis| (position[axis] - camera[axis]).abs() > radius)
}

/// [`within_entity_distance`] at an actor's drawn feet; players are always within it.
pub(crate) fn actor_within_entity_distance(
    actor: &client_world::ActorSnapshot,
    partial_tick: f32,
    view: Option<render_model::ActorCullView>,
    distance: render_api::EntityDistance,
) -> bool {
    if distance.is_full() || matches!(actor.kind, protocol::ActorKind::Player { .. }) {
        return true;
    }
    let (Some(view), Some(feet)) = (
        view,
        super::interpolated_position(actor, partial_tick.clamp(0.0, 1.0)),
    ) else {
        return true;
    };
    within_entity_distance(feet, view.camera_position.to_array(), distance)
}

/// Rejects distant actors before frame model sampling, including the non-player candidate cube.
pub(crate) fn actor_is_render_candidate(
    actor: &client_world::ActorSnapshot,
    partial_tick: f32,
    view: Option<render_model::ActorCullView>,
) -> bool {
    let (Some(view), Some(feet)) = (
        view,
        super::interpolated_position(actor, partial_tick.clamp(0.0, 1.0)),
    ) else {
        return true;
    };
    let camera = view.camera_position.to_array();
    (!matches!(actor.kind, protocol::ActorKind::Entity { .. })
        || within_actor_candidate_cube(feet, camera))
        && view.contains_distance(feet)
}

/// Orders bodies for admission: the local player, then nearest to the camera, then runtime id.
pub(crate) fn admission_order(
    actor: &client_world::ActorSnapshot,
    local_runtime_id: u64,
    partial_tick: f32,
    view: Option<render_model::ActorCullView>,
) -> (bool, u32, u64) {
    let distance_squared = view.map_or(0.0, |view| {
        super::interpolated_position(actor, partial_tick.clamp(0.0, 1.0))
            .map_or(f32::INFINITY, |feet| {
                view.camera_position.distance_squared(feet.into())
            })
    });
    // Non-negative floats order by their bits.
    let distance = distance_squared.to_bits();
    (
        actor.runtime_id != local_runtime_id,
        distance,
        actor.runtime_id,
    )
}

/// Rejects ineligible remote bodies before invoking their authored scale sampler.
pub(crate) fn sample_candidate_scale<'a>(
    rig: actor_animation::ActorRigSnapshot<'a>,
    actor: &client_world::ActorSnapshot,
    partial_tick: f32,
    view: Option<render_model::ActorCullView>,
    sample: impl FnOnce(actor_animation::ActorRigSnapshot<'a>) -> actor_animation::ActorRigSnapshot<'a>,
) -> Option<actor_animation::ActorRigSnapshot<'a>> {
    actor_is_render_candidate(actor, partial_tick, view).then(|| sample(rig))
}

/// The current admission box and the actor-space origin and scale used to expand it.
pub(crate) struct PlacedBounds {
    pub feet: [f32; 3],
    pub scale: f32,
    pub low: [f32; 3],
    pub high: [f32; 3],
}

/// Checks the body and its controller models before sampling a pose.
pub fn rig_may_be_visible(
    rig: &actor_animation::ActorRigSnapshot<'_>,
    actor: &client_world::ActorSnapshot,
    partial_tick: f32,
    view: Option<render_model::ActorCullView>,
    frame: Option<&mut actor_animation::ActorRenderFrame<'_>>,
    mut occluded: impl FnMut([f32; 3], [f32; 3]) -> bool,
) -> bool {
    if !actor_is_render_candidate(actor, partial_tick, view) {
        return false;
    }
    let replaces = rig_may_replace_geometry(rig, frame.as_deref());
    super::rig_with_equipment_may_be_visible(
        rig,
        actor,
        partial_tick,
        view,
        frame,
        (false, replaces),
        |bounds| occluded(bounds.low, bounds.high),
    )
}

/// A default frustum box cannot prove terrain coverage. A known union can, even for an empty base.
pub(super) fn layered_culling_bounds(
    rig: &actor_animation::ActorRigSnapshot<'_>,
    actor: &client_world::ActorSnapshot,
    frame: Option<&actor_animation::ActorRenderFrame<'_>>,
    replaces_geometry: bool,
) -> Option<(assets::SkinGeometryBounds, bool)> {
    let (bounds, measured) = if replaces_geometry {
        let mut union = frame?.body_geometry_bounds(rig.actor.runtime_id)?;
        // A runtime skin can draw beside every controller model, including the base.
        if matches!(actor.kind, protocol::ActorKind::Player { .. }) || rig.skin_geometry.is_some() {
            union = union.union(rig.visible_bounds()?);
        }
        (union, true)
    } else {
        let authored = rig.visible_bounds();
        (authored.unwrap_or_default(), authored.is_some())
    };
    let bounds = rig.skin_layers.iter().try_fold(bounds, |bounds, layer| {
        Some(bounds.union(layer.geometry.visible_bounds?))
    })?;
    Some((bounds, measured))
}

/// Reads cached geometry choices without evaluating controllers or spending their frame budget.
pub(crate) fn rig_may_replace_geometry(
    rig: &actor_animation::ActorRigSnapshot<'_>,
    frame: Option<&actor_animation::ActorRenderFrame<'_>>,
) -> bool {
    rig.render.iter().any(|layer| layer.geometry.is_some())
        || frame.is_some_and(|frame| frame.may_replace_body_geometry(rig.actor.runtime_id))
}

/// Admits a placed remote before skin registration using conservative frame-selected boxes.
/// Runtime skins cover their body and sampled persona boxes; catalog bodies cover base fallback.
/// Unknown selected bounds fail open. Selected bounds pass through the presentation's model
/// frame like the base box. The shared frame retains the sampled controller result.
pub(crate) fn admit_frame_bounds(
    presentation: &mut super::ActorRigPresentation,
    rig: &actor_animation::ActorRigSnapshot<'_>,
    actor: &client_world::ActorSnapshot,
    view: Option<render_model::ActorCullView>,
    frame: Option<&mut actor_animation::ActorRenderFrame<'_>>,
) -> bool {
    admit_bounds(presentation, rig, actor, view, Frame::Admission(frame))
}

/// All controller draws were already sampled in budget order, so workers only read the frame.
pub(crate) fn admit_sampled_bounds(
    presentation: &mut super::ActorRigPresentation,
    rig: &actor_animation::ActorRigSnapshot<'_>,
    actor: &client_world::ActorSnapshot,
    view: Option<render_model::ActorCullView>,
    replaces_geometry: bool,
    layers: Option<&[actor_animation::RenderTextureLayer]>,
) -> bool {
    admit_bounds(
        presentation,
        rig,
        actor,
        view,
        Frame::Sampled(replaces_geometry, layers),
    )
}

/// Admission can still request controllers. Workers only inspect completed requests.
enum Frame<'f, 'a> {
    Admission(Option<&'f mut actor_animation::ActorRenderFrame<'a>>),
    Sampled(bool, Option<&'f [actor_animation::RenderTextureLayer]>),
}

/// Selects the same placed bounds before and after the sampling barrier.
fn admit_bounds(
    presentation: &mut super::ActorRigPresentation,
    rig: &actor_animation::ActorRigSnapshot<'_>,
    actor: &client_world::ActorSnapshot,
    view: Option<render_model::ActorCullView>,
    source: Frame<'_, '_>,
) -> bool {
    use actor_animation::actor_culling_bounds;
    use render_model::actor_bounds_are_visible;

    if view.is_none() {
        return true;
    }
    let feet = presentation.submission.world_from_actor.map(|row| row[3]);
    if view.is_some_and(|view| !view.contains_distance(feet)) {
        return false;
    }
    let scale = presentation.submission.culling_scale();
    let mut bounds = presentation.submission.culling_bounds;
    let mut visible = actor_bounds_are_visible(feet, scale, bounds, view);
    for layer in rig.skin_layers {
        let Some(selected) = layer.geometry.visible_bounds else {
            presentation.submission.culling_bounds = bounds;
            return true;
        };
        let selected = presentation
            .model_frame
            .culling_bounds(actor_culling_bounds(selected, actor, scale));
        visible |= actor_bounds_are_visible(feet, scale, selected, view);
        bounds = bounds.union(selected);
    }
    presentation.submission.culling_bounds = bounds;
    // A runtime player skin also draws its controllers' own models beside the body.
    if presentation.artwork.is_none() && presentation.skin_rgba8.is_none() {
        return visible;
    }
    let replaces_geometry = match &source {
        Frame::Admission(frame) => rig_may_replace_geometry(rig, frame.as_deref()),
        Frame::Sampled(replaces, _) => *replaces,
    };
    if !replaces_geometry {
        return visible;
    }
    let Some((assets, _)) = rig.geometry_source() else {
        return true;
    };
    let sampled;
    let id = rig.actor.runtime_id;
    let layers: &[actor_animation::RenderTextureLayer] = match source {
        Frame::Admission(None) => rig.render,
        Frame::Admission(Some(frame)) => {
            let Some(layers) = frame.layers_with_skin(id) else {
                return true;
            };
            sampled = layers;
            &sampled.render
        }
        Frame::Sampled(_, Some(layers)) => layers,
        Frame::Sampled(_, None) => return true,
    };
    for layer in layers {
        let Some(geometry) = layer.geometry else {
            continue;
        };
        let Some(selected) = assets.geometry_visible_bounds(geometry as usize) else {
            presentation.submission.culling_bounds = bounds;
            return true;
        };
        let selected = presentation
            .model_frame
            .culling_bounds(actor_culling_bounds(selected, actor, scale));
        visible |= actor_bounds_are_visible(feet, scale, selected, view);
        bounds = bounds.union(selected);
    }
    presentation.submission.culling_bounds = bounds;
    visible
}

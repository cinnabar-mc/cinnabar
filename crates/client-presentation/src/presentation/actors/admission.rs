use super::{
    ActorCullView, ActorRigSnapshot, ActorSnapshot, ModelFrame, actor_bounds_are_visible,
    interpolated_position, sampled_rig_placement,
};

/// Admits non-player actors inside vanilla's camera-centred candidate cube, including its edge.
pub fn within_actor_candidate_cube(position: [f32; 3], camera: [f32; 3]) -> bool {
    !(0..3).any(|axis| {
        (position[axis] - camera[axis]).abs() > render_model::ACTOR_CANDIDATE_RADIUS_BLOCKS
    })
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

/// Reads cached geometry choices without evaluating controllers or spending their frame budget.
fn rig_may_replace_geometry(
    rig: &actor_animation::ActorRigSnapshot<'_>,
    frame: Option<&actor_animation::ActorRenderFrame<'_>>,
) -> bool {
    rig.render.iter().any(|layer| layer.geometry.is_some())
        || frame.is_some_and(|frame| frame.may_replace_body_geometry(rig.actor.runtime_id))
}

/// Tests a distance-admitted actor. Finish older queued samples only if the occlusion
/// decision actually needs this rig's material, preserving the order of the shared budget.
pub(crate) fn candidate_is_visible<'a>(
    rig: &ActorRigSnapshot<'_>,
    actor: &ActorSnapshot,
    partial_tick: f32,
    view: Option<ActorCullView>,
    frame: Option<&mut actor_animation::ActorRenderFrame<'a>>,
    before_material: impl FnOnce(&mut actor_animation::ActorRenderFrame<'a>),
    occluded: impl Fn([f32; 3], [f32; 3]) -> bool,
) -> bool {
    let Some(view) = view else {
        return true;
    };
    // The base box cannot prove exclusion for replacement or persona geometry.
    // Feet-based candidate and distance admission still apply above.
    if !rig.skin_layers.is_empty() || rig_may_replace_geometry(rig, frame.as_deref()) {
        return true;
    }
    let Some(feet) = interpolated_position(actor, partial_tick.clamp(0.0, 1.0)) else {
        return true;
    };
    // Per-axis scale and the death tilt never lengthen the up axis past the largest axis scale.
    let largest_axis = rig
        .axis_scale
        .iter()
        .fold(1.0_f32, |largest, axis| largest.max(axis.abs()));
    let scale = rig.scale * actor.render_scale() * largest_axis;
    let culling_bounds = actor_animation::actor_culling_bounds(rig.culling_bounds(), actor, scale);
    // Culling places the model frame's box at the model origin, as the drawn submission does.
    let (origin, bounds) = if ModelFrame::of(actor) == ModelFrame::Upright
        && actor.entity_fact.native_class != assets::facts::entity::NativeEntityClass::Boat
    {
        // Yaw and tilts leave the upright origin at the feet. A boat rocks about a raised pivot.
        (feet, culling_bounds)
    } else {
        sampled_rig_placement(
            rig,
            actor,
            partial_tick,
            [
                rig.scale,
                rig.axis_scale[0],
                rig.axis_scale[1],
                rig.axis_scale[2],
            ],
        )
        .map_or((feet, culling_bounds), |placement| {
            (
                placement.model_origin(),
                placement.frame.culling_bounds(culling_bounds),
            )
        })
    };
    if !actor_bounds_are_visible(origin, scale, bounds, Some(view)) {
        return false;
    }
    let (low, high) = bounds.at(origin, scale);
    !occluded(low, high)
        || frame.map_or_else(
            || {
                rig.render.iter().any(|layer| {
                    layer
                        .render_state
                        .is_some_and(|raster| raster.may_pass_behind_terrain())
                })
            },
            |frame| frame.occlusion_bypass_after(rig.actor.runtime_id, before_material),
        )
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
    use actor_animation::actor_culling_bounds;
    use render_model::actor_rig_submission_is_visible;

    if view.is_none() {
        return true;
    }
    let feet = presentation.submission.world_from_actor.map(|row| row[3]);
    if view.is_some_and(|view| !view.contains_distance(feet)) {
        return false;
    }
    let scale = presentation.submission.culling_scale();
    let mut visible = actor_rig_submission_is_visible(&presentation.submission, view);
    let mut bounds = presentation.submission.culling_bounds;
    for layer in rig.skin_layers {
        let Some(selected) = layer.geometry.visible_bounds else {
            presentation.submission.culling_bounds = bounds;
            return true;
        };
        let selected = presentation
            .model_frame
            .culling_bounds(actor_culling_bounds(selected, actor, scale));
        presentation.submission.culling_bounds = selected;
        visible |= actor_rig_submission_is_visible(&presentation.submission, view);
        bounds = bounds.union(selected);
    }
    presentation.submission.culling_bounds = bounds;
    // A runtime player skin also draws its controllers' own models beside the body.
    if (presentation.artwork.is_none() && presentation.skin_rgba8.is_none())
        || !rig_may_replace_geometry(rig, frame.as_deref())
    {
        return visible;
    }
    let Some((assets, _)) = rig.geometry_source() else {
        return true;
    };
    let layers = match frame {
        Some(frame) => match frame.cached_layers(rig.actor.runtime_id) {
            Some(layers) => layers.render.as_ref(),
            None => return true,
        },
        None => rig.render,
    };
    for layer in layers.iter() {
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
        presentation.submission.culling_bounds = selected;
        visible |= actor_rig_submission_is_visible(&presentation.submission, view);
        bounds = bounds.union(selected);
    }
    presentation.submission.culling_bounds = bounds;
    visible
}

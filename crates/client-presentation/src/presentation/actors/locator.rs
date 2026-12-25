//! Controller attachments sample the same placement and completed poses as actor rendering.
use super::*;
use render_model::{ActorEmitterTransform, sampled_locator_transform};

/// Resolves an authored locator in a sampled render layer through the placed model; absent or
/// unresolved locators use the actor's interpolated position with the model's axes. Also returns
/// what 32-bit rounding took from the position, for drawing only.
pub fn actor_emitter_transform(
    actor: &ActorSnapshot,
    rig: Option<&ActorRigSnapshot<'_>>,
    layers: &[actor_animation::RenderTextureLayer],
    locator: Option<&str>,
    alpha: f32,
) -> Option<(ActorEmitterTransform, [f32; 3])> {
    let alpha = alpha.clamp(0.0, 1.0);
    let remainder = actor.interpolated_position_remainder(alpha);
    let Some(rig) = rig else {
        let transform = ActorEmitterTransform {
            position: actor.interpolated_position(alpha)?.into_inner(),
            basis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        };
        return Some((transform, remainder));
    };
    let authored = layers
        .iter()
        .find_map(|layer| layer.sampled_scale)
        .unwrap_or([
            rig.scale,
            rig.axis_scale[0],
            rig.axis_scale[1],
            rig.axis_scale[2],
        ]);
    let placement = sampled_rig_placement(rig, actor, alpha, authored)?;
    let world = placement.world_from_model;
    let unlocated = ActorEmitterTransform {
        position: placement.position,
        basis: std::array::from_fn(|axis| world.map(|row| row[axis])),
    };
    let (Some(name), Some((assets, base))) = (locator, rig.geometry_source()) else {
        return Some((unlocated, remainder));
    };
    let around_model = world.map(|[x, y, z, _]| [x, y, z, 0.0]);
    for layer in layers
        .iter()
        .rev()
        .map(Some)
        .chain(layers.is_empty().then_some(None))
    {
        let geometry = layer
            .and_then(|layer| layer.geometry)
            .map_or(base, |index| index as usize);
        let Some(binding) = assets.geometry_locator(geometry, name) else {
            continue;
        };
        let index = binding.bone_index as usize;
        let (previous, current) = match layer {
            Some(layer) if !layer.pose.is_empty() => (&*layer.previous_pose, &*layer.pose),
            _ => (rig.previous, rig.current),
        };
        let convert = |bone: &actor_animation::BoneTransform| {
            RenderBoneTransform::from_model_space_scaled(
                bone.rotation,
                bone.translation_scale,
                bone.axis_scale,
            )
        };
        return sampled_locator_transform(
            &binding.locator,
            binding.pivot,
            convert(previous.get(index)?)?,
            convert(current.get(index)?)?,
            around_model,
            alpha,
        )?
        .placed_at(placement.model_origin(), remainder);
    }
    Some((unlocated, remainder))
}

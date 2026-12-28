//! Camera-space controller models use the hand pass's pose and projection.
use bevy::{
    camera::Projection,
    math::{Mat4, Vec3, Vec4},
};
use client_presentation::camera::{hand_point_to_world_view, perspective_ref};
use render_model::{
    ActorEmitterTransform, ActorRigRenderFrame, EntityRigId, RenderBoneTransform,
    hand::HAND_LAYER_RUNTIME_ID, is_layer_geometry_rig_id, is_pack_rig_id, layer_geometry_rig_id,
    sampled_locator_transform,
};

use super::{ActorParticleFrame, ActorParticleSample};

#[derive(Clone, Copy)]
pub(super) struct HandPlacement<'a> {
    published: &'a ActorRigRenderFrame,
    view: particles::ParticleView,
    projection: &'a Projection,
    hand_fov: f32,
}

impl<'a> ActorParticleFrame<'a> {
    /// Records the two camera projections while the hand pass draws controller models.
    pub(in crate::particles) fn set_hand(
        &mut self,
        published: &'a ActorRigRenderFrame,
        view: particles::ParticleView,
        projection: &'a Projection,
        hand_fov: f32,
    ) {
        self.hand = Some(HandPlacement {
            published,
            view,
            projection,
            hand_fov,
        });
    }

    /// Other actors still use their world poses in first person.
    pub(super) fn hand_for(&self, runtime_id: u64) -> Option<HandPlacement<'a>> {
        self.hand
            .filter(|_| runtime_id == self.stream.local_player_runtime_id())
    }
}

impl ActorParticleSample<'_> {
    /// A hand controller can choose a different geometry and pose from the world actor.
    pub(super) fn placement(
        &self,
        actor: &client_world::ActorSnapshot,
        locator: Option<&str>,
        alpha: f32,
        hand: Option<HandPlacement<'_>>,
    ) -> Option<(ActorEmitterTransform, [f32; 3])> {
        if let (Some(hand), Some(name), Some(rig)) = (hand, locator, &self.rig)
            && let Some(placed) = hand.locator(rig, name)
        {
            return Some(placed);
        }
        client_presentation::presentation::actors::actor_emitter_transform(
            actor,
            self.rig.as_ref(),
            &self.layers,
            locator,
            alpha,
        )
    }
}

/// Converts the three affine rows shared by the published hand instances and bone palettes.
fn matrix([x, y, z]: [[f32; 4]; 3]) -> Mat4 {
    Mat4::from_cols(x.into(), y.into(), z.into(), Vec4::W).transpose()
}

impl HandPlacement<'_> {
    /// Finds the topmost drawn hand model that owns the named attachment.
    fn locator(
        self,
        rig: &actor_animation::ActorRigSnapshot<'_>,
        name: &str,
    ) -> Option<(ActorEmitterTransform, [f32; 3])> {
        let (assets, base) = rig.geometry_source()?;
        let body = EntityRigId(rig.rig.0);
        let frame = self.published;
        let layers = frame
            .manifest
            .iter()
            .filter(|layer| layer.identity.runtime_id == HAND_LAYER_RUNTIME_ID);
        for layer in layers.rev() {
            let geometry = if layer.rig == body {
                base
            } else if is_layer_geometry_rig_id(layer.rig)
                && is_pack_rig_id(layer.rig) == is_pack_rig_id(body)
            {
                (layer.rig.0 - layer_geometry_rig_id(body, 0).0) as usize
            } else {
                continue;
            };
            let Some(binding) = assets.geometry_locator(geometry, name) else {
                continue;
            };
            let bone = binding.bone_index;
            if bone >= layer.bone_count {
                continue;
            }
            let instance = frame.instances.get(layer.instance_index as usize)?;
            let previous = frame
                .previous_bones
                .get((layer.previous_bone_base + bone) as usize)?;
            let current = frame
                .current_bones
                .get((layer.current_bone_base + bone) as usize)?;
            // The palette already includes bind-pivot removal. Interpolate the completed
            // affine rows just as the vertex shader interpolates their transformed points.
            let pose = std::array::from_fn(|i| {
                Vec4::from_array(previous[i])
                    .lerp(current[i].into(), instance.partial_tick)
                    .to_array()
            });
            // A visibility mask zeroes the bone's affine rows. A lower layer can
            // still draw the same geometry with this locator exposed.
            if pose == [[0.; 4]; 3] {
                continue;
            }
            let [x, y, z, _] = (matrix(instance.world_from_actor) * matrix(pose))
                .transpose()
                .to_cols_array_2d();
            let identity =
                RenderBoneTransform::from_model_space(Vec4::W.to_array(), Vec4::W.to_array())?;
            if let Some(local) = sampled_locator_transform(
                &binding.locator,
                [0.; 3],
                identity,
                identity,
                [x, y, z],
                0.,
            ) {
                return self.to_world(local);
            }
        }
        None
    }

    /// Reprojects a hand-space anchor and preserves its sub-block position far from spawn.
    fn to_world(self, local: ActorEmitterTransform) -> Option<(ActorEmitterTransform, [f32; 3])> {
        let view = self.view;
        let rotate = |[x, y, z]: [f32; 3]| {
            (Vec3::from_array(view.right) * x + Vec3::from_array(view.up) * y
                - Vec3::from_array(view.forward) * z)
                .to_array()
        };
        // Only the anchor is reprojected. Emission axes follow the physical hand pose.
        let position = hand_point_to_world_view(
            local.position,
            self.projection,
            perspective_ref(self.projection)?.aspect_ratio,
            self.hand_fov,
        )?;
        let offset = ActorEmitterTransform {
            position: rotate(position.to_array()),
            basis: local.basis.map(rotate),
        };
        let origin = view.position.map(|v| v as f32);
        offset.placed_at(
            origin,
            std::array::from_fn(|i| (view.position[i] - f64::from(origin[i])) as f32),
        )
    }
}

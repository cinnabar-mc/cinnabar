//! Read-only native body, arm and item-parent poses retained for unchanged captured frames.
use super::*;
use crate::presentation::entity_layers;
use std::borrow::Cow;

type RenderPose = Arc<[render_model::RenderBoneTransform]>;

#[derive(Clone, Copy)]
struct NativePoseInput {
    alpha: f32,
    camera: Option<([f32; 2], [f32; 3])>,
    sample_skin: bool,
    visibility_only: bool,
}

#[derive(Clone, Copy, PartialEq)]
struct PoseKey {
    /// The actor revision covers metadata, the rig and its catalog. The native layer
    /// sampler reads the camera and local fractions separately, but no hand-use inputs.
    revision: client_world::ActorPresentationRevision,
    view: u64,
    actor_alpha: u32,
    physics_alpha: Option<u32>,
    body_alpha: Option<u32>,
    sample_skin: bool,
    visibility_only: bool,
}

impl NativePoseInput {
    /// Fences retained samples and conversions by the same captured inputs.
    fn key(
        self,
        stream: &WorldStream,
        rig: &actor_animation::ActorRigSnapshot<'_>,
    ) -> Option<PoseKey> {
        Some(PoseKey {
            revision: stream
                .authority()
                .actor_presentation_revision(rig.actor.runtime_id)?,
            view: stream.authority().actor_view_revision(),
            actor_alpha: self.alpha.to_bits(),
            physics_alpha: rig.java.local_swing_alpha.map(f32::to_bits),
            body_alpha: rig.java.body_frame_alpha.map(f32::to_bits),
            sample_skin: self.sample_skin,
            visibility_only: self.visibility_only,
        })
    }
}

/// Keeps one lifetime's sampled pose instead of resampling unchanged captured inputs.
#[derive(Default)]
pub(in super::super) struct NativePoseCache {
    pub(super) maps: super::maps::MapCache,
    rest: Option<(
        (
            actor_animation::ActorLifetimeId,
            actor_animation::EntityRigId,
            u64,
        ),
        RenderPose,
    )>,
    key: Option<PoseKey>,
    sample_key: Option<PoseKey>,
    sampled: Option<SampledLayers>,
    render_scratch: Vec<actor_animation::RenderTextureLayer>,
    pose: Option<[RenderPose; 2]>,
    conversions: crate::presentation::actors::PoseConversions,
    layer_poses: entity_layers::LayerPoseCache,
    skin_layers: Option<Arc<[actor_animation::SkinRenderLayer]>>,
    pub(in super::super) held_item_scale: Option<f32>,
    #[cfg(test)]
    pub(super) sample_work: (u64, u64),
    #[cfg(test)]
    pub(super) layer_samples: u64,
    /// The part of `layer_samples` that also posed the body.
    #[cfg(test)]
    pub(super) pose_samples: u64,
}

/// Only changed layers need ownership beyond the authority borrow.
struct SampledLayers {
    render: Option<Vec<actor_animation::RenderTextureLayer>>,
    visibility: actor_animation::RenderVisibility,
    held_item_scale: Option<f32>,
    skin: Option<Arc<[actor_animation::SkinRenderLayer]>>,
}

impl NativePoseCache {
    /// Reads visibility from the same retained sample later used by the native pose, or from the
    /// visibility gates alone when `unposed` promises that no later consumer needs that pose.
    pub(in super::super) fn visibility(
        &mut self,
        inputs: &HandInputs<'_>,
        unposed: bool,
    ) -> Option<actor_animation::RenderVisibility> {
        self.visibility_for_reuse(inputs, unposed, false)
    }

    /// A previously hidden pack body needs only its gates until it becomes visible again.
    pub(in super::super) fn visibility_for_reuse(
        &mut self,
        inputs: &HandInputs<'_>,
        unposed: bool,
        hidden_sprite: bool,
    ) -> Option<actor_animation::RenderVisibility> {
        let runtime_id = inputs.presentation.submission.input.identity.runtime_id;
        let rig = inputs.stream.authority().actor_rig(runtime_id)?;
        // A pack still draws its player layers over a camera-space item. One full
        // sample supplies both its visibility gates and the subsequent pack draw.
        let visibility_only = hidden_sprite
            || (unposed && !rig.render.iter().any(|layer| layer.pack))
            || (inputs.equipment_input.main.is_none()
                && inputs.equipment_input.off.is_none()
                && inputs
                    .stream
                    .authority()
                    .actor(runtime_id)
                    .is_some_and(|actor| rig.animation_variables.uses_legacy_hand(actor)));
        let input = NativePoseInput {
            alpha: inputs.alpha,
            camera: inputs.sampling_camera,
            sample_skin: false,
            visibility_only,
        };
        self.sample_layers(
            inputs.stream,
            runtime_id,
            input,
            input.key(inputs.stream, &rig)?,
        )?;
        Some(self.sampled.as_ref()?.visibility)
    }

    /// Samples once for matching captured inputs; completed slices need no retained copy.
    fn sample_layers(
        &mut self,
        stream: &WorldStream,
        runtime_id: u64,
        input: NativePoseInput,
        mut key: PoseKey,
    ) -> Option<()> {
        if input.camera.is_some() {
            // A full native sample also serves a later visibility-only consumer.
            if key.visibility_only {
                key.visibility_only = false;
                if self.sample_key.as_ref() == Some(&key) {
                    return self.sampled.as_ref().map(|_| ());
                }
                key.visibility_only = true;
            }
            if self.sample_key.as_ref() == Some(&key) {
                return self.sampled.as_ref().map(|_| ());
            }
        }
        #[cfg(test)]
        {
            self.layer_samples += 1;
            self.pose_samples += u64::from(!input.visibility_only);
        }
        if let Some(render) = self
            .sampled
            .as_mut()
            .and_then(|sample| sample.render.take())
        {
            self.render_scratch = render;
        }
        self.sampled = stream
            .authority()
            .actor_render_frame(input.alpha)
            .into_layers_reusing(
                runtime_id,
                input.sample_skin,
                input.visibility_only,
                &mut self.render_scratch,
            )
            .map(|layers| SampledLayers {
                render: match layers.render {
                    Cow::Owned(render) => Some(render),
                    Cow::Borrowed(_) => None,
                },
                visibility: layers.visibility,
                held_item_scale: layers.held_item_scale,
                skin: match layers.skin {
                    Cow::Owned(skin) => Some(skin.into()),
                    Cow::Borrowed(_) => None,
                },
            });
        self.sample_key = Some(key);
        self.sampled.as_ref().map(|_| ())
    }

    /// What a pack's own player controllers draw at the captured frame, at the sampled pose;
    /// `None` leaves the built-in arms.
    pub(in super::super) fn pack_layers(
        &mut self,
        inputs: &HandInputs<'_>,
    ) -> Option<entity_layers::FirstPersonLayers> {
        let runtime_id = inputs.presentation.submission.input.identity.runtime_id;
        let rig = inputs.stream.authority().actor_rig(runtime_id)?;
        if !rig.render.iter().any(|layer| layer.pack) {
            return None;
        }
        let mut inputs = inputs.clone();
        self.apply(&mut inputs);
        let layers = self
            .sampled
            .as_ref()
            .and_then(|sampled| sampled.render.as_deref())
            .unwrap_or(rig.render);
        self.layer_poses.begin_frame();
        entity_layers::first_person_layers(
            &inputs.presentation.submission,
            layers,
            inputs.artwork,
            &mut self.layer_poses,
        )
    }

    /// Converts immutable rest geometry once for the bare-arm camera stack.
    pub(super) fn rest_pose(
        &mut self,
        rig: &actor_animation::ActorRigSnapshot<'_>,
    ) -> Option<RenderPose> {
        let key = (rig.actor, rig.rig, rig.rest_reset_generation);
        if self
            .rest
            .as_ref()
            .is_none_or(|(retained, _)| *retained != key)
        {
            self.rest = Some((key, crate::presentation::actors::convert_bones(rig.rest)?));
        }
        self.rest.as_ref().map(|(_, pose)| Arc::clone(pose))
    }

    /// Applies the sampled parent only when a native arm or attachable consumes its bones.
    pub(in super::super) fn apply(&mut self, inputs: &mut HandInputs<'_>) {
        if let Some([previous, current]) = self.sample(
            inputs.stream,
            &inputs.presentation,
            inputs.alpha,
            inputs.sampling_camera,
        ) {
            inputs.presentation.submission.input.previous_bones = previous;
            inputs.presentation.submission.input.current_bones = current;
        }
    }

    /// The body-only sampled persona slice; borrowed completed layers stay on the actor snapshot.
    pub(in super::super) fn skin_layers(&self) -> Option<&[actor_animation::SkinRenderLayer]> {
        self.skin_layers.as_deref()
    }

    /// Shares a body's native sample with its equipment and persona layers.
    pub(in super::super) fn apply_body(
        &mut self,
        stream: &WorldStream,
        presentation: &mut ActorRigPresentation,
        alpha: f32,
        camera: Option<([f32; 2], [f32; 3])>,
    ) {
        if let Some([previous, current]) = self.sample_with_skin(
            stream,
            presentation,
            NativePoseInput {
                alpha,
                camera,
                sample_skin: true,
                visibility_only: false,
            },
        ) {
            presentation.submission.input.previous_bones = previous;
            presentation.submission.input.current_bones = current;
        }
    }

    /// Publishes a remote body and returns its sampled persona layers from the shared frame.
    pub(in super::super) fn apply_frame_body(
        frame: &mut actor_animation::ActorRenderFrame<'_>,
        presentation: &mut ActorRigPresentation,
        poses: &mut crate::presentation::actors::PoseConversions,
    ) -> Option<actor_animation::SharedRenderLayers<'static>> {
        let runtime_id = presentation.submission.input.identity.runtime_id;
        let sampled = frame.layers_with_skin(runtime_id)?;
        let Cow::Owned(layers) = &sampled.render else {
            return None;
        };
        let layer = body_layer(presentation, layers)?;
        let [previous, current] =
            poses.convert_sampled(runtime_id, [&layer.previous_pose, &layer.pose])?;
        presentation.submission.input.previous_bones = previous;
        presentation.submission.input.current_bones = current;
        sampled.owned_skin_sample()
    }

    /// Samples native parent bones without requesting unused first-person persona layers.
    pub(super) fn sample(
        &mut self,
        stream: &WorldStream,
        presentation: &ActorRigPresentation,
        alpha: f32,
        camera: Option<([f32; 2], [f32; 3])>,
    ) -> Option<[RenderPose; 2]> {
        self.sample_with_skin(
            stream,
            presentation,
            NativePoseInput {
                alpha,
                camera,
                sample_skin: false,
                visibility_only: false,
            },
        )
    }

    /// Retains the exact native consumer's read-only result for unchanged captured inputs.
    fn sample_with_skin(
        &mut self,
        stream: &WorldStream,
        presentation: &ActorRigPresentation,
        input: NativePoseInput,
    ) -> Option<[RenderPose; 2]> {
        let runtime_id = presentation.submission.input.identity.runtime_id;
        let key = input.key(stream, &stream.authority().actor_rig(runtime_id)?)?;
        if input.camera.is_some() && self.key.as_ref() == Some(&key) {
            return self.pose.clone();
        }
        #[cfg(test)]
        let allocated = test_alloc::thread_allocations();
        self.sample_layers(stream, runtime_id, input, key)?;
        let sampled = self.sampled.as_ref()?;
        self.held_item_scale = sampled.held_item_scale;
        self.skin_layers = sampled.skin.clone();
        self.conversions.begin_frame();
        let pose = sampled
            .render
            .as_deref()
            .and_then(|layers| body_layer(presentation, layers))
            .and_then(|layer| {
                self.conversions
                    .convert_sampled(runtime_id, [&layer.previous_pose, &layer.pose])
            });
        #[cfg(test)]
        {
            self.sample_work.0 += 1;
            self.sample_work.1 += test_alloc::thread_allocations() - allocated;
        }
        self.key = Some(key);
        self.pose = pose.clone();
        pose
    }
}

/// The sampled layer posing the presented body's own skeleton.
fn body_layer<'a>(
    presentation: &ActorRigPresentation,
    layers: &'a [actor_animation::RenderTextureLayer],
) -> Option<&'a actor_animation::RenderTextureLayer> {
    layers.iter().find(|layer| {
        layer.geometry.is_none()
            && layer.pose.len() == presentation.submission.input.current_bones.len()
            && layer.previous_pose.len() == presentation.submission.input.previous_bones.len()
            && !layer.pose.is_empty()
    })
}

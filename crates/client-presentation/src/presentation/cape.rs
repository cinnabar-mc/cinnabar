//! Draws player capes with prepared skin pixels and the shared cape pose.
use super::actors::ActorPresentationBatch;
use actor_animation::ActorRigSnapshot;
use assets::RuntimeEntityAssets;
use bevy::platform::collections::HashMap;
use client_world::PlayerProfile;
use protocol::PlayerSkin;
use render_api::SkinRgba8;
use render_model::{
    ACTOR_LAYER_BODY, ActorRigRoute, ActorRigSubmission, RenderBoneTransform, cape::CapeRig,
    java_animation::JavaCapeInput,
};
use std::{borrow::Cow, sync::Arc};

/// Render layer of a player's cape, below the extra texture layers.
pub const ACTOR_LAYER_CAPE: u8 = 24;

/// The cape rig, resolved on first use; an absent geometry leaves capes undrawn.
#[derive(Default)]
pub struct CapeState {
    resolved: bool,
    rig: Option<CapeRig>,
    preparation: actor_animation::CapePreparationQueue,
    memo: CapePoseMemo,
}

impl CapeState {
    /// Resolves the rig once and borrows its worker readiness queue for this draw pass.
    pub fn rig(
        &mut self,
        assets: Option<&RuntimeEntityAssets>,
    ) -> Option<(&CapeRig, &mut actor_animation::CapePreparationQueue)> {
        self.cached_rig(assets).map(|(rig, queue, _)| (rig, queue))
    }

    /// Borrows the pose memo alongside the resident rig and its preparation queue.
    pub(crate) fn cached_rig(
        &mut self,
        assets: Option<&RuntimeEntityAssets>,
    ) -> Option<(
        &CapeRig,
        &mut actor_animation::CapePreparationQueue,
        &mut CapePoseMemo,
    )> {
        if !self.resolved
            && let Some(assets) = assets
        {
            self.resolved = true;
            self.rig = CapeRig::resolve(assets);
        }
        Some((self.rig.as_ref()?, &mut self.preparation, &mut self.memo))
    }

    /// How far any cape can swing from its wearer's shoulder, in blocks; zero while none can draw.
    pub(crate) fn reach(&mut self, assets: Option<&RuntimeEntityAssets>) -> f32 {
        self.rig(assets).map_or(0.0, |(rig, ..)| rig.reach())
    }
}

type Pose = Arc<[RenderBoneTransform]>;

/// One cape rig's pose endpoints and frame-local publication scratch.
#[derive(Default)]
pub(crate) struct CapePoseMemo {
    entries: HashMap<u64, CapeEndpoints>,
    scratch: Vec<RenderBoneTransform>,
    capes: HashMap<SkinRgba8, u32>,
    extras: Vec<ActorRigSubmission>,
}

#[derive(Default)]
struct CapeEndpoints {
    used: bool,
    rest_ptr: usize,
    revision: Option<actor_animation::PresentationRevision>,
    rest: Vec<actor_animation::BoneTransform>,
    bindings: Vec<render_model::CapeBoneBinding>,
    java: Option<[u32; 7]>,
    poses: [Option<(Pose, Pose)>; 2],
}

/// Preserve signed zeros when matching Java motion.
fn java_bits(input: JavaCapeInput) -> [u32; 7] {
    let [x, y, z] = input.chase.to_array().map(f32::to_bits);
    [
        x,
        y,
        z,
        input.body_yaw.to_bits(),
        input.bob.to_bits(),
        input.walked.to_bits(),
        u32::from(input.sneaking),
    ]
}

impl CapePoseMemo {
    /// The borrowed rest slice may be replaced at the same address after a skin change.
    fn pose(
        &mut self,
        cape: &CapeRig,
        rig: &ActorRigSnapshot<'_>,
        bindings: &[render_model::CapeBoneBinding],
        body: &ActorRigSubmission,
        java: Option<JavaCapeInput>,
    ) -> [Pose; 2] {
        let entry = self
            .entries
            .entry(body.input.identity.runtime_id)
            .or_default();
        entry.used = true;
        let rest_ptr = rig.rest.as_ptr() as usize;
        let bits = java.map(java_bits);
        let same_revision = entry.revision == Some(rig.presentation_revision)
            && rig.presentation_revision != Default::default();
        entry.revision = Some(rig.presentation_revision);
        if entry.rest_ptr != rest_ptr
            || (!same_revision && entry.rest != rig.rest)
            || entry.bindings != bindings
        {
            entry.rest_ptr = rest_ptr;
            entry.rest.clear();
            entry.rest.extend_from_slice(rig.rest);
            entry.bindings.clear();
            entry.bindings.extend_from_slice(bindings);
            entry.poses = Default::default();
        }
        if entry.java != bits {
            entry.java = bits;
            entry.poses = Default::default();
        }
        let previous = if java.is_some() {
            &body.input.current_bones
        } else {
            &body.input.previous_bones
        };
        if entry.poses[1]
            .as_ref()
            .is_some_and(|(known, _)| Arc::ptr_eq(known, previous))
        {
            entry.poses.swap(0, 1);
        }
        let mut resolve = |index: usize, pose: &Pose| {
            if let Some((_, posed)) = entry
                .poses
                .iter()
                .flatten()
                .find(|(known, _)| Arc::ptr_eq(known, pose))
            {
                return Arc::clone(posed);
            }
            cape.pose_bound_into(
                bindings,
                |bone| rest_pose(rig.rest, bone),
                pose,
                java.as_ref(),
                &mut self.scratch,
            );
            let posed: Pose = Arc::from(self.scratch.as_slice());
            entry.poses[index] = Some((Arc::clone(pose), Arc::clone(&posed)));
            posed
        };
        [resolve(0, previous), resolve(1, &body.input.current_bones)]
    }
}

/// Converts one immutable body rest bone from model pixels to block coordinates.
fn rest_pose(
    bones: &[actor_animation::BoneTransform],
    index: usize,
) -> Option<RenderBoneTransform> {
    let bone = bones.get(index)?;
    RenderBoneTransform::from_model_space_scaled(
        bone.rotation,
        bone.translation_scale,
        bone.axis_scale,
    )
}

/// Queues a published profile's cape and reads only its ready worker result.
fn cape_of(
    profile: &PlayerProfile,
    preparation: &mut actor_animation::CapePreparationQueue,
) -> Option<SkinRgba8> {
    let PlayerSkin::Standard(skin) = &profile.skin else {
        return None;
    };
    preparation.request(skin.cape.as_ref()?)
}

/// Uses cape art on worn wings, otherwise appends a cape with Java inputs when supplied.
/// Capes beyond the skin-layer budget are dropped without invalidating the frame.
pub fn apply_capes<'a>(
    batch: &mut ActorPresentationBatch,
    cape: &CapeRig,
    preparation: &mut actor_animation::CapePreparationQueue,
    rig_of: impl Fn(u64) -> Option<ActorRigSnapshot<'a>>,
    profile_of: impl Fn(u64) -> Option<&'a PlayerProfile>,
    java_cape: impl Fn(u64) -> Option<JavaCapeInput>,
    elytra_of: impl FnMut(u64) -> bool,
) {
    apply_capes_cached(
        batch,
        cape,
        (preparation, &mut CapePoseMemo::default()),
        rig_of,
        profile_of,
        java_cape,
        elytra_of,
    );
}

/// Reuses the active session's cape poses and publication storage.
pub(crate) fn apply_capes_cached<'a>(
    batch: &mut ActorPresentationBatch,
    cape: &CapeRig,
    (preparation, memo): (
        &mut actor_animation::CapePreparationQueue,
        &mut CapePoseMemo,
    ),
    rig_of: impl Fn(u64) -> Option<ActorRigSnapshot<'a>>,
    profile_of: impl Fn(u64) -> Option<&'a PlayerProfile>,
    java_cape: impl Fn(u64) -> Option<JavaCapeInput>,
    mut elytra_of: impl FnMut(u64) -> bool,
) {
    preparation.begin_frame();
    memo.capes.clear();
    for index in 0..batch.submissions.len() {
        let body = &batch.submissions[index];
        let identity = body.input.identity;
        if identity.layer != ACTOR_LAYER_BODY || batch.artwork.at(index, identity).is_some() {
            continue;
        }
        let wearing_elytra = elytra_of(identity.runtime_id);
        if body.route == ActorRigRoute::NoDraw && !wearing_elytra {
            continue;
        }
        let Some(cape_pixels) =
            profile_of(identity.runtime_id).and_then(|profile| cape_of(profile, preparation))
        else {
            continue;
        };
        let layer = match memo.capes.get(&cape_pixels) {
            Some(layer) => *layer,
            None => {
                let Some(layer) = batch.admit_skin(cape_pixels.clone()) else {
                    continue;
                };
                memo.capes.insert(cape_pixels, layer);
                layer
            }
        };
        if wearing_elytra {
            replace_elytra_texture(batch, identity.runtime_id, layer);
            continue;
        }
        let Some(rig) = rig_of(identity.runtime_id) else {
            continue;
        };
        let bindings = rig
            .attachments
            .and_then(|bindings| bindings.cape_for(cape))
            .map_or_else(|| Cow::Owned(cape.bind(rig.bone_names)), Cow::Borrowed);
        let body = &batch.submissions[index];
        let mut submission: ActorRigSubmission = body.clone();
        submission.input.identity.layer = ACTOR_LAYER_CAPE;
        submission.input.rig = cape.geometry.id;
        let [previous, current] =
            memo.pose(cape, &rig, &bindings, body, java_cape(identity.runtime_id));
        submission.input.previous_bones = previous;
        submission.input.current_bones = current;
        submission.texture_layer = layer;
        submission.tint = 0;
        submission.overlay_rgba8 = 0;
        batch.artwork.push(submission.input.identity, None);
        memo.extras.push(submission);
    }
    preparation.submit();
    batch.submissions.append(&mut memo.extras);
    memo.entries
        .retain(|_, entry| std::mem::take(&mut entry.used));
}

/// The cape replaces the worn wings' base image while retaining their geometry and glint.
fn replace_elytra_texture(batch: &mut ActorPresentationBatch, runtime_id: u64, layer: u32) {
    for (index, submission) in batch.submissions.iter_mut().enumerate() {
        let identity = submission.input.identity;
        if identity.runtime_id == runtime_id && super::equipment::is_elytra_layer(identity.layer) {
            submission.texture_layer = layer;
            batch.artwork.set(index, identity, None);
        }
    }
}

#[cfg(test)]
#[path = "cape_elytra_tests.rs"]
mod elytra_tests;

#[cfg(test)]
mod tests {
    /// Builds an original cape rig for pose and wing-routing tests.
    pub(super) fn fixture_cape() -> super::CapeRig {
        let source = serde_json::json!({
            "format_version":"1.12.0",
            "minecraft:geometry":[{
                "description":{"identifier":"geometry.fixture","texture_width":64,"texture_height":32},
                "bones":[{"name":"body","pivot":[0,24,0]},
                    {"name":"cape","parent":"body","pivot":[0,24,3],"bind_pose_rotation":[0,180,0],
                    "cubes":[{"origin":[-5,8,3],"size":[10,16,1],"uv":[0,0]}]}]
            }]
        });
        let model = assets::parse_skin_geometry(
            r#"{"geometry":{"default":"geometry.fixture"}}"#,
            &source.to_string(),
        )
        .unwrap()
        .unwrap();
        let geometry = render_model::skin_geometry(&model, render_model::EntityRigId(1)).unwrap();
        super::CapeRig::new(geometry, &model.bones)
    }
}

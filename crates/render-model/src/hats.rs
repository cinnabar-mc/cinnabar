//! Catalog attachments shared by world players and wardrobe previews.
use crate::{ActorRigGeometry, ActorVertex, EntityRigId, RenderBoneTransform};
use cosmetics::Item;
use glam::{Quat, Vec3};
use render_api::{CapeImage, SkinRgba8};
use std::sync::{Arc, RwLock};

/// First cosmetic attachment layer, following animated skins and world flames.
pub const ACTOR_LAYER_HAT: u8 = crate::ACTOR_LAYER_FLAME + 1;
const _: () = assert!(cosmetics::SLOT_COUNT <= (u8::MAX - ACTOR_LAYER_HAT) as usize);
/// Exclusive end of the cosmetic range; authored controller layers start here.
pub const ACTOR_LAYER_HAT_END: u8 = ACTOR_LAYER_HAT + cosmetics::SLOT_COUNT as u8;

/// Distinguishes every supported cosmetic slot from skins, flames and equipment.
pub const fn is_cosmetic_layer(layer: u8) -> bool {
    layer >= ACTOR_LAYER_HAT && layer < ACTOR_LAYER_HAT_END
}

pub struct HatRig {
    pub slot_layer: u8,
    pub is_pet: bool,
    pub geometry: ActorRigGeometry,
    parents: Vec<Option<usize>>,
    flex: Vec<f32>,
    rest_rotations: Vec<Quat>,
    head: usize,
    offset: [f32; 3],
    wind: Option<cosmetics_animation::Wind>,
    playback: Option<cosmetics_animation::Playback>,
    pub rest_vertices: Arc<[ActorVertex]>,
    preview_part: u32,
    preview_frame: std::sync::OnceLock<thumbnail::Frame>,
    pub texture: CapeImage,
    pub pixels: SkinRgba8,
    world_pixels: Option<SkinRgba8>,
    emitters: Box<[emitters::CosmeticEmitter]>,
    cloth: Option<cloth::ClothRig>,
    companion: Option<companion::Rig>,
    reach: f32,
}

static RIGS: RwLock<Vec<Option<&'static HatRig>>> = RwLock::new(Vec::new());

/// Resolves immutable geometry for a handle admitted with all of its verified assets.
pub fn rig(item: Item) -> &'static HatRig {
    RIGS.read().unwrap_or_else(|error| error.into_inner())[usize::from(item.index())]
        .expect("admitted cosmetic rig")
}

/// Installs verified content once, bounding immutable per-process model allocations.
pub fn admit(
    descriptor: cosmetics::Descriptor,
    geometry: &[u8],
    texture: &[u8],
    animation: &[u8],
) -> Option<Item> {
    install(prepare(descriptor, geometry, texture, animation)?)
}

/// A verified catalog item whose rig is built but not yet registered.
pub struct PreparedHat {
    descriptor: cosmetics::Descriptor,
    rig: Option<HatRig>,
}

/// Verifies assets and builds the rig without holding the registry; safe to run in parallel.
pub fn prepare(
    mut descriptor: cosmetics::Descriptor,
    geometry: &[u8],
    texture: &[u8],
    animation: &[u8],
) -> Option<PreparedHat> {
    if !cosmetics::supported(&descriptor)
        || !descriptor.assets.geometry.verifies(geometry)
        || !descriptor.assets.texture.verifies(texture)
        || descriptor
            .assets
            .animation
            .as_ref()
            .is_some_and(|asset| !asset.verifies(animation))
    {
        return None;
    }
    if descriptor.needs_cloth_classification()
        && descriptor.assets.animation.is_some()
        && serde_json::from_slice::<cosmetics_animation::Animation>(animation)
            .is_ok_and(|definition| definition.cloth.is_some())
    {
        descriptor.tags.push(cosmetics::cloth_cape_tag().to_owned());
    }
    let installed = Item::admitted(&descriptor).is_some_and(|item| {
        RIGS.read()
            .unwrap_or_else(|error| error.into_inner())
            .get(usize::from(item.index()))
            .is_some_and(Option::is_some)
    });
    let rig = if installed {
        None
    } else {
        Some(model::build(
            &descriptor,
            std::str::from_utf8(geometry).ok()?,
            texture,
            animation,
        )?)
    };
    Some(PreparedHat { descriptor, rig })
}

/// Registers a prepared rig once; call in catalog order so item indices stay deterministic.
pub fn install(prepared: PreparedHat) -> Option<Item> {
    let PreparedHat { descriptor, rig } = prepared;
    let mut rigs = RIGS.write().unwrap_or_else(|error| error.into_inner());
    let item = Item::admit(descriptor)?;
    let index = usize::from(item.index());
    if rigs.get(index).is_some_and(Option::is_some) {
        return Some(item);
    }
    let mut rig = rig?;
    rig.geometry.id = crate::actor::cosmetic_rig_id(item.index());
    if rigs.len() <= index {
        rigs.resize(index + 1, None);
    }
    rigs[index] = Some(Box::leak(Box::new(rig)));
    Some(item)
}

impl HatRig {
    /// How far the item draws from its attachment bone at most, in blocks. Infinite for items that
    /// leave the wearer or move freely: companions, fabric, particles and authored playback.
    #[must_use]
    pub fn reach(&self) -> f32 {
        self.reach
    }

    /// Ground-following controller declared by this catalog item, if present.
    pub fn companion(&self) -> Option<&companion::Rig> {
        self.companion.as_ref()
    }

    /// Whether the item declares a fabric surface needing per-actor simulation history.
    pub fn has_cloth(&self) -> bool {
        self.cloth.is_some()
    }
    /// Whether an authored animation changes any attachment joints.
    pub fn bends_in_wind(&self) -> bool {
        self.wind.is_some() && self.flex.iter().any(|weight| *weight > 0.0)
    }

    /// Attaches authored joints to the evaluated bone with catalog offsets and bounded motion.
    pub fn pose(
        &self,
        attachment: RenderBoneTransform,
        motion: Motion,
    ) -> Arc<[RenderBoneTransform]> {
        self.pose_sample(attachment, motion, None)
    }

    /// Poses an independent companion using a controller-selected clip.
    pub fn companion_pose(&self, state: companion::Pose) -> Arc<[RenderBoneTransform]> {
        self.pose_sample(
            RenderBoneTransform {
                rotation: Quat::IDENTITY.to_array(),
                translation_scale: [
                    self.geometry.bone_pivots[self.head][0],
                    self.geometry.bone_pivots[self.head][1],
                    self.geometry.bone_pivots[self.head][2],
                    1.0,
                ],
                axis_scale: crate::UNIT_AXIS_SCALE,
            },
            Motion::default(),
            Some(state),
        )
    }

    /// Evaluates hierarchy once with either attachment playback or companion playback.
    fn pose_sample(
        &self,
        attachment: RenderBoneTransform,
        motion: Motion,
        selection: Option<companion::Pose>,
    ) -> Arc<[RenderBoneTransform]> {
        let mut poses = vec![attachment; self.parents.len()];
        self.write_pose(attachment, motion, selection, &mut poses);
        poses.into()
    }

    /// Evaluates one exact pose into exclusive storage retained by the attachment cache.
    fn write_pose(
        &self,
        mut attachment: RenderBoneTransform,
        motion: Motion,
        selection: Option<companion::Pose>,
        poses: &mut [RenderBoneTransform],
    ) {
        let sample = |bone| {
            if let Some(rig) = &self.companion {
                rig.sample(
                    bone,
                    selection.unwrap_or(companion::Pose {
                        gait: companion::Gait::Idle,
                        seconds: motion.seconds,
                    }),
                )
            } else {
                self.playback
                    .as_ref()
                    .map_or((Quat::IDENTITY, Vec3::ZERO), |clip| {
                        (
                            clip.rotation(bone, motion.seconds),
                            clip.translation(bone, motion.seconds),
                        )
                    })
            }
        };
        let rotation = Quat::from_array(attachment.rotation);
        let scale = Vec3::from_array(
            [0, 1, 2].map(|i| attachment.axis_scale[i] * attachment.translation_scale[3]),
        );
        let position = Vec3::from_slice(&attachment.translation_scale[..3])
            + rotation * (Vec3::from_array(self.offset) * scale);
        attachment.translation_scale[..3].copy_from_slice(&position.to_array());
        let curvature = self
            .playback
            .as_ref()
            .map_or(0.0, |clip| clip.curvature(motion.seconds));
        for index in 0..self.parents.len() {
            let mut pose = attachment;
            if index == self.head {
                let delta = sample(index).1;
                let position = position + rotation * (delta * scale);
                pose.translation_scale[..3].copy_from_slice(&position.to_array());
                pose.rotation =
                    (rotation * self.rest_rotations[index] * sample(index).0).to_array();
            }
            if index != self.head {
                let parent = self.parents[index].expect("admitted attachment parent");
                let parent_pose = poses[parent];
                let offset = Vec3::from_array(self.geometry.bone_pivots[index])
                    - Vec3::from_array(self.geometry.bone_pivots[parent]);
                let (delta, span_rotation) = self
                    .playback
                    .as_ref()
                    .map_or((Vec3::ZERO, Quat::IDENTITY), |clip| {
                        clip.span(index, curvature)
                    });
                let position = Vec3::from_slice(&parent_pose.translation_scale[..3])
                    + Quat::from_array(parent_pose.rotation)
                        * ((offset + delta + sample(index).1) * scale);
                pose.translation_scale[..3].copy_from_slice(&position.to_array());
                let axis = self
                    .wind
                    .as_ref()
                    .map_or(Vec3::X, |wind| match wind.axis.as_str() {
                        "y" => Vec3::Y,
                        "z" => Vec3::Z,
                        _ => Vec3::X,
                    });
                pose.rotation = (Quat::from_array(parent_pose.rotation)
                    * self.rest_rotations[index]
                    * Quat::from_axis_angle(
                        axis,
                        motion.bend * (self.flex[index] - self.flex[parent]),
                    )
                    * sample(index).0
                    * span_rotation)
                    .to_array();
            }
            poses[index] = pose;
        }
    }
}

#[derive(Default)]
pub struct EarWind {
    bend: f32,
}

/// Projects native tick displacement onto the player's horizontal look direction.
pub fn forward_speed(velocity_per_tick: [f32; 3], yaw_degrees: f32) -> f32 {
    let (sin, cos) = yaw_degrees.to_radians().sin_cos();
    (-velocity_per_tick[0] * sin + velocity_per_tick[2] * cos)
        * simulation_clock::TICKS_PER_SECOND as f32
}

impl EarWind {
    /// Evaluates catalog motion using caller-owned forward speed and elapsed seconds.
    pub fn advance(&mut self, item: Item, speed: f32, seconds: f32) -> f32 {
        let Some(wind) = rig(item).wind.as_ref() else {
            self.bend = 0.0;
            return 0.0;
        };
        let speed = if speed.is_finite() {
            speed.max(0.0)
        } else {
            0.0
        };
        let target = (speed / wind.speed).clamp(0.0, 1.0) * wind.max_degrees.to_radians();
        if seconds.is_finite() && seconds > 0.0 {
            let response = if target > self.bend {
                wind.rise
            } else {
                wind.fall
            };
            self.bend += (target - self.bend) * (1.0 - (-response * seconds).exp());
            if (target - self.bend).abs() < 0.0001 {
                self.bend = target;
            }
        }
        self.bend
    }
}

/// Evaluated cosmetic motion shared by world and HUD renderers.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Motion {
    pub bend: f32,
    pub seconds: f32,
}
impl Motion {
    /// Advances caller-owned playback time; invalid frame deltas leave the phase unchanged.
    pub fn advance(&mut self, item: Item, seconds: f32) {
        self.seconds = match &rig(item).playback {
            Some(clip) if seconds.is_finite() && seconds > 0.0 => {
                clip.normalize(f64::from(self.seconds) + f64::from(seconds))
            }
            Some(_) => self.seconds,
            None => match &rig(item).companion {
                Some(_) if seconds.is_finite() && seconds > 0.0 => {
                    (self.seconds + seconds).rem_euclid(60.0)
                }
                _ => 0.0,
            },
        };
    }
}

#[derive(Default)]
pub struct HatPoseCache {
    anchor: Option<(Item, Arc<crate::ActorAttachmentBindings>, Option<usize>)>,
    key: Option<(Item, RenderBoneTransform, Motion)>,
    pose: Arc<[RenderBoneTransform]>,
    // Reuse only released frames so readers keep immutable pose snapshots.
    retired: Vec<Arc<[RenderBoneTransform]>>,
}
impl HatPoseCache {
    /// Rebinds an equipped anchor only when its item or retained appearance changes.
    /// Newly admitted items use the same skeleton index without rebuilding the appearance.
    pub fn anchor(
        &mut self,
        item: Item,
        bindings: Option<&Arc<crate::ActorAttachmentBindings>>,
        names: &[Box<str>],
    ) -> Option<usize> {
        let Some(bindings) = bindings else {
            #[cfg(test)]
            crate::actor_bindings::ANCHOR_LOOKUPS.with(|count| count.set(count.get() + 1));
            return names
                .iter()
                .position(|name| name.eq_ignore_ascii_case(&item.descriptor().attachment_bone));
        };
        if let Some((previous, appearance, bone)) = &self.anchor
            && *previous == item
            && Arc::ptr_eq(appearance, bindings)
        {
            return *bone;
        }
        let bone = bindings.anchor(item);
        self.anchor = Some((item, Arc::clone(bindings), bone));
        bone
    }

    /// Reuses immutable poses when the attachment bone and its evaluated motion are unchanged.
    pub fn pose(
        &mut self,
        item: Item,
        head: RenderBoneTransform,
        mut motion: Motion,
    ) -> Arc<[RenderBoneTransform]> {
        let model = rig(item);
        if !model.bends_in_wind() || !motion.bend.is_finite() {
            motion.bend = 0.0;
        }
        motion.seconds = model
            .playback
            .as_ref()
            .filter(|_| motion.seconds.is_finite())
            .map_or_else(
                || {
                    if model.companion.is_some() && motion.seconds.is_finite() {
                        motion.seconds.max(0.0).rem_euclid(60.0)
                    } else {
                        0.0
                    }
                },
                |clip| clip.normalize(f64::from(motion.seconds)),
            );
        let key = (item, head, motion);
        if self.key != Some(key) {
            if self.pose.len() != model.parents.len() {
                self.pose = vec![head; model.parents.len()].into();
                self.retired.clear();
            } else if Arc::get_mut(&mut self.pose).is_none() {
                if let Some(index) = self
                    .retired
                    .iter_mut()
                    .position(|pose| Arc::get_mut(pose).is_some())
                {
                    std::mem::swap(&mut self.pose, &mut self.retired[index]);
                } else {
                    let replacement = vec![head; model.parents.len()].into();
                    self.retired
                        .push(std::mem::replace(&mut self.pose, replacement));
                }
            }
            model.write_pose(
                head,
                motion,
                None,
                Arc::get_mut(&mut self.pose).expect("exclusive pose storage"),
            );
            self.key = Some(key);
        }
        self.pose.clone()
    }
}

#[cfg(test)]
mod animation_tests;
#[cfg(test)]
mod catalog_tests;
mod clip_playback;
mod cosmetics_animation;
#[cfg(test)]
mod emitter_tests;
mod emitters;
pub mod ground;
pub use emitters::{
    COSMETIC_EFFECT_NAMESPACE, COSMETIC_PARTICLE_TEXTURE, COSMETIC_SPRITE_SIDE, CosmeticEmitter,
    CosmeticSprite, CosmeticTrigger, MAX_COSMETIC_EMITTERS,
};
pub mod cloth;
#[cfg(any(test, feature = "test-support"))]
pub mod fixture;
#[cfg(test)]
mod flight_tests;
mod model;
mod preview;
#[cfg(test)]
mod tests;
pub mod thumbnail;

pub mod companion;

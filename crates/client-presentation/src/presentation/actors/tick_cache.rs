//! Per-tick pose conversions and presentations, reused by every frame of a tick.

use super::*;

/// Render-space poses and presentations of each rig's latest tick, kept across frames: every
/// frame of a tick shares one conversion and presentation, re-placing only its transform, and an
/// unchanged pose keeps its allocation so its bone matrices are reused.
#[derive(Debug, Default)]
pub struct PoseConversions {
    entries: bevy::platform::collections::HashMap<u64, PoseEntry>,
    presentations: bevy::platform::collections::HashMap<u64, PresentationEntry>,
    /// Each body's latest frame sample.
    sampled: bevy::platform::collections::HashMap<u64, SampledPose>,
    scratch: Vec<RenderBoneTransform>,
    frame: u64,
    next_pose_expiry: u64,
    builds: u64,
}

#[derive(Debug)]
struct PresentationEntry {
    key: TickKey,
    presentation: Option<TickPresentation>,
    used: u64,
}

/// Every input a [`TickPresentation`] reads; any difference rebuilds it.
#[derive(Debug, PartialEq)]
pub(super) struct TickKey {
    lifetime: actor_animation::ActorLifetimeId,
    rig: u32,
    completed_tick: u64,
    reset_generation: u64,
    /// Address and length of the previous, current and rest poses.
    poses: [(usize, usize); 3],
    rest_tick: (u64, u64),
    fallback: EntityRigFallback,
    bounds: assets::SkinGeometryBounds,
    scale: u32,
    actor: (u64, u64, std::num::NonZeroU64, i64),
    skin: SkinKey,
    location: Option<ActorArtworkLocation>,
}

impl TickKey {
    /// `selected` is the pose drawn; `rig` supplies the rest pose a rest-mode rig validates.
    pub(super) fn new(
        selected: &ActorRigSnapshot<'_>,
        rig: &ActorRigSnapshot<'_>,
        actor: &ActorSnapshot,
        profile: Option<&PlayerProfile>,
        location: Option<ActorArtworkLocation>,
    ) -> Self {
        let pose =
            |bones: &[actor_animation::BoneTransform]| (bones.as_ptr() as usize, bones.len());
        Self {
            lifetime: selected.actor,
            rig: selected.rig.0,
            completed_tick: selected.completed_tick,
            reset_generation: selected.reset_generation,
            poses: [
                pose(selected.previous),
                pose(selected.current),
                pose(rig.rest),
            ],
            rest_tick: (rig.rest_completed_tick, rig.rest_reset_generation),
            fallback: selected.fallback,
            bounds: selected.culling_bounds(),
            scale: selected.scale.to_bits(),
            actor: (
                actor.runtime_id,
                actor.spawn_revision,
                actor.render_spawn_revision,
                actor.unique_id,
            ),
            skin: SkinKey::new(actor, profile),
            location,
        }
    }
}

/// The profile skin a player's presentation draws, by allocation.
#[derive(Debug)]
pub(crate) enum SkinKey {
    NotPlayer,
    Default,
    Standard(Arc<[u8]>, u32, u32),
}

impl SkinKey {
    /// Checks the world-validated player's profile without acquiring another pixel handle.
    pub(crate) fn matches_player(&self, profile: Option<&PlayerProfile>) -> bool {
        match profile.map(|p| &p.skin) {
            Some(PlayerSkin::Standard(skin)) => matches!(
                self,
                Self::Standard(pixels, width, height)
                    if Arc::ptr_eq(pixels, skin.rgba8.pixels())
                        && (*width, *height) == (skin.width, skin.height)
            ),
            _ => matches!(self, Self::Default),
        }
    }

    pub(crate) fn new(actor: &ActorSnapshot, profile: Option<&PlayerProfile>) -> Self {
        if !matches!(actor.kind, ActorKind::Player { .. }) {
            return Self::NotPlayer;
        }
        match profile
            .filter(|profile| profile.unique_id == actor.unique_id)
            .map(|profile| &profile.skin)
        {
            Some(PlayerSkin::Standard(skin)) => {
                Self::Standard(Arc::clone(skin.rgba8.pixels()), skin.width, skin.height)
            }
            Some(PlayerSkin::Packed(_) | PlayerSkin::Unavailable(_)) | None => Self::Default,
        }
    }
}

impl PartialEq for SkinKey {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::NotPlayer, Self::NotPlayer) | (Self::Default, Self::Default) => true,
            (
                Self::Standard(left, left_width, left_height),
                Self::Standard(right, width, height),
            ) => Arc::ptr_eq(left, right) && (left_width, left_height) == (width, height),
            _ => false,
        }
    }
}

#[derive(Debug)]
struct PoseEntry {
    /// Spawn revision, completed tick, reset generation and pose storage of the conversion.
    stamp: (u64, u64, u64, usize, usize),
    previous: Arc<[RenderBoneTransform]>,
    current: Arc<[RenderBoneTransform]>,
    used: u64,
}

type RenderPose = Arc<[RenderBoneTransform]>;

/// One body's sampled endpoints, previous then current, and their conversions.
#[derive(Debug)]
pub(crate) struct SampledPose {
    /// Held so their addresses keep naming these poses.
    sources: [Arc<[actor_animation::BoneTransform]>; 2],
    pub(crate) bones: [RenderPose; 2],
    used: u64,
}

/// Frames a rig may go undrawn before its conversions are released.
const POSE_RETENTION_FRAMES: u64 = 120;
/// Presentations go sooner because they hold skin pixels and are rebuilt every tick anyway.
const PRESENTATION_RETENTION_FRAMES: u64 = 1;

impl PoseConversions {
    pub fn begin_frame(&mut self) {
        self.frame += 1;
        let frame = self.frame;
        self.presentations
            .retain(|_, entry| entry.used + PRESENTATION_RETENTION_FRAMES >= frame);
        // A hit can only postpone expiry. New conversions start at this frame or later.
        if frame >= self.next_pose_expiry {
            let mut oldest = frame;
            let mut keep = |used: u64| {
                if used + POSE_RETENTION_FRAMES < frame {
                    return false;
                }
                oldest = oldest.min(used);
                true
            };
            self.entries.retain(|_, entry| keep(entry.used));
            self.sampled.retain(|_, entry| keep(entry.used));
            self.next_pose_expiry = oldest + POSE_RETENTION_FRAMES + 1;
        }
    }

    /// Converts a body's sampled previous and current poses; `None` if any bone is not finite.
    /// A pose the sampler hands back again keeps its conversion's allocation, so equipment
    /// placement and bone matrices keyed by it are reused too.
    pub(crate) fn convert_sampled(
        &mut self,
        runtime_id: u64,
        sources: [&Arc<[actor_animation::BoneTransform]>; 2],
    ) -> Option<[RenderPose; 2]> {
        let [previous, current] = sources;
        if let Some(entry) = self.sampled.get_mut(&runtime_id)
            && Arc::ptr_eq(previous, &entry.sources[0])
            && Arc::ptr_eq(current, &entry.sources[1])
        {
            entry.used = self.frame;
            return Some(entry.bones.clone());
        }
        let sample = self.prepare_sampled(runtime_id, sources)?;
        let bones = sample.bones.clone();
        self.store_sampled(runtime_id, sample);
        Some(bones)
    }

    /// Computes the replacement without mutating shared cache state during a crowd draw.
    pub(crate) fn prepare_sampled(
        &self,
        runtime_id: u64,
        sources: [&Arc<[actor_animation::BoneTransform]>; 2],
    ) -> Option<SampledPose> {
        let [previous, current] = sources;
        let known = self.sampled.get(&runtime_id);
        let reuse = |source: &Arc<[actor_animation::BoneTransform]>, endpoint: usize| {
            let entry = known?;
            let index = entry
                .sources
                .iter()
                .position(|old| Arc::ptr_eq(old, source))
                .or_else(|| same_sample(source, &entry.sources[endpoint]).then_some(endpoint))
                .or_else(|| {
                    // A new tick can recompose the old current endpoint into a fresh allocation.
                    (endpoint == 0
                        && !Arc::ptr_eq(&entry.bones[0], &entry.bones[1])
                        && same_sample(source, &entry.sources[1]))
                    .then_some(1)
                })?;
            Some(Arc::clone(&entry.bones[index]))
        };
        let current_bones = reuse(current, 1).or_else(|| convert_bones(current))?;
        let previous_bones = if Arc::ptr_eq(previous, current) {
            Arc::clone(&current_bones)
        } else if let Some(bones) = reuse(previous, 0) {
            bones
        } else if same_sample(previous, current) {
            // The animation owner composes the two endpoints independently.
            Arc::clone(&current_bones)
        } else {
            convert_bones(previous)?
        };
        Some(SampledPose {
            sources: sources.map(Arc::clone),
            bones: [previous_bones, current_bones],
            used: self.frame,
        })
    }

    /// Publishes a valid conversion in admission order, preserving the previous pair on failure.
    pub(crate) fn store_sampled(&mut self, runtime_id: u64, sample: SampledPose) {
        self.sampled.insert(runtime_id, sample);
    }

    /// Tick presentations built rather than reused.
    #[cfg(any(test, feature = "test-support"))]
    pub const fn presentation_builds(&self) -> u64 {
        self.builds
    }

    pub(super) fn tick_presentation(
        &mut self,
        key: TickKey,
        build: impl FnOnce(&mut Self) -> Option<TickPresentation>,
    ) -> Option<TickPresentation> {
        let (frame, runtime_id) = (self.frame, key.lifetime.runtime_id);
        if let Some(entry) = self.presentations.get_mut(&runtime_id)
            && entry.key == key
        {
            entry.used = frame;
            if let Some(pose) = self.entries.get_mut(&runtime_id) {
                pose.used = frame;
            }
            return entry.presentation.clone();
        }
        self.builds += 1;
        let presentation = build(self);
        self.presentations.insert(
            runtime_id,
            PresentationEntry {
                key,
                presentation: presentation.clone(),
                used: frame,
            },
        );
        presentation
    }

    pub(super) fn convert(
        &mut self,
        rig: &ActorRigSnapshot<'_>,
    ) -> Option<(RenderPose, RenderPose)> {
        let stamp = (
            rig.actor.spawn_revision,
            rig.completed_tick,
            rig.reset_generation,
            rig.previous.as_ptr() as usize,
            rig.current.as_ptr() as usize,
        );
        let frame = self.frame;
        let mut old = self.entries.get_mut(&rig.actor.runtime_id);
        if let Some(entry) = &mut old
            && entry.stamp == stamp
        {
            entry.used = frame;
            return Some((Arc::clone(&entry.previous), Arc::clone(&entry.current)));
        }
        let mut reuse = |bones: &[actor_animation::BoneTransform]| {
            self.scratch.clear();
            for bone in bones {
                self.scratch
                    .push(RenderBoneTransform::from_model_space_scaled(
                        bone.rotation,
                        bone.translation_scale,
                        bone.axis_scale,
                    )?);
            }
            // The new tick's previous pose is usually the last tick's current one.
            Some(
                old.iter()
                    .flat_map(|entry| [&entry.current, &entry.previous])
                    .find(|pose| ***pose == *self.scratch)
                    .map_or_else(|| Arc::from(self.scratch.as_slice()), Arc::clone),
            )
        };
        let previous = reuse(rig.previous)?;
        let current = if rig.current == rig.previous {
            Arc::clone(&previous)
        } else {
            reuse(rig.current)?
        };
        self.entries.insert(
            rig.actor.runtime_id,
            PoseEntry {
                stamp,
                previous: Arc::clone(&previous),
                current: Arc::clone(&current),
                used: frame,
            },
        );
        Some((previous, current))
    }
}

/// Only identical model-space bits can share a conversion, including the signs of zeros.
fn same_sample(a: &[actor_animation::BoneTransform], b: &[actor_animation::BoneTransform]) -> bool {
    let same = |(a, b): (
        &actor_animation::BoneTransform,
        &actor_animation::BoneTransform,
    )| {
        a.rotation.map(f32::to_bits) == b.rotation.map(f32::to_bits)
            && a.translation_scale.map(f32::to_bits) == b.translation_scale.map(f32::to_bits)
            && a.axis_scale.map(f32::to_bits) == b.axis_scale.map(f32::to_bits)
    };
    // Check both ends first so motion confined to a leaf needn't scan the entire rig.
    let mut pairs = a.iter().zip(b);
    a.len() == b.len()
        && pairs.next().is_none_or(same)
        && pairs.next_back().is_none_or(same)
        && pairs.all(same)
}

/// Converts a pose to render space in one exactly sized allocation; `None` if any bone is not
/// finite.
pub(crate) fn convert_bones(
    bones: &[actor_animation::BoneTransform],
) -> Option<Arc<[RenderBoneTransform]>> {
    let mut finite = true;
    // A mapped slice iterator has an exact length, so the shared pose is allocated once.
    let converted: Arc<[RenderBoneTransform]> = bones
        .iter()
        .map(|bone| {
            RenderBoneTransform::from_model_space_scaled(
                bone.rotation,
                bone.translation_scale,
                bone.axis_scale,
            )
            .unwrap_or_else(|| {
                finite = false;
                RenderBoneTransform::default()
            })
        })
        .collect();
    finite.then_some(converted)
}

/// [`convert_bones`] staging the conversion in `scratch`, so only the shared pose allocates.
pub(crate) fn convert_bones_with(
    bones: &[actor_animation::BoneTransform],
    scratch: &mut Vec<RenderBoneTransform>,
) -> Option<Arc<[RenderBoneTransform]>> {
    scratch.clear();
    for bone in bones {
        scratch.push(RenderBoneTransform::from_model_space_scaled(
            bone.rotation,
            bone.translation_scale,
            bone.axis_scale,
        )?);
    }
    Some(Arc::from(scratch.as_slice()))
}

#[cfg(test)]
mod tests;

//! Perspective placement and allocation-free boom collision.

use bevy::{
    log::debug,
    prelude::{Quat, Transform, Vec3, default},
};
use render_api::CAMERA_NEAR_PLANE_BLOCKS;
use semantic_input::PerspectiveMode;
use sim::{CollisionWorld, LenientSkipCounts, Vec3 as SimVec3};

use super::{CameraRig, THIRD_PERSON_COLLISION_RADIUS_BLOCKS, THIRD_PERSON_RADIUS_BLOCKS};

/// A camera held at `offset` from its subject. Adding the two rounds to 32 bits, which is coarse far
/// from the origin, so the offset stays apart until the camera is placed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CameraBoom {
    pub offset: Vec3,
    /// The look back from the rounded camera position, which touch aims along.
    pub rotation: Quat,
    /// The look before that rounding, for drawing only.
    pub drawn_rotation: Quat,
}

impl CameraBoom {
    /// Computes preset placement before the collision stage shortens the boom.
    #[must_use]
    pub fn perspective(
        subject_translation: Vec3,
        subject_rotation: Quat,
        perspective: PerspectiveMode,
    ) -> Self {
        let forward = subject_rotation * Vec3::NEG_Z;
        match perspective {
            PerspectiveMode::FirstPerson => Self {
                offset: Vec3::ZERO,
                rotation: subject_rotation,
                drawn_rotation: subject_rotation,
            },
            PerspectiveMode::ThirdPersonBack => Self {
                offset: -forward * THIRD_PERSON_RADIUS_BLOCKS,
                rotation: subject_rotation,
                drawn_rotation: subject_rotation,
            },
            // Vanilla reverse orbit retains the full player look vector;
            // looking at the player keeps global Y as up.
            PerspectiveMode::ThirdPersonFront => {
                let offset = forward * THIRD_PERSON_RADIUS_BLOCKS;
                Self {
                    offset,
                    rotation: Transform::from_translation(subject_translation + offset)
                        .looking_at(subject_translation, Vec3::Y)
                        .rotation,
                    drawn_rotation: Transform::IDENTITY.looking_to(-forward, Vec3::Y).rotation,
                }
            }
        }
    }

    /// The rig's boom from the eye, keeping the eye's look direction.
    #[must_use]
    pub fn rig(subject_rotation: Quat, rig: CameraRig) -> Self {
        Self {
            offset: subject_rotation * rig.offset,
            rotation: subject_rotation,
            drawn_rotation: subject_rotation,
        }
    }

    /// The boom from `subject_translation` as far as collision lets it reach.
    #[must_use]
    pub fn clipped(mut self, subject_translation: Vec3, world: &impl CollisionWorld) -> Self {
        if self.offset != Vec3::ZERO
            && let Some(offset) = sweep_boom(subject_translation, self.offset, world)
        {
            self.offset = offset;
        }
        self
    }

    #[must_use]
    pub fn pose(self, subject_translation: Vec3) -> Transform {
        Transform {
            translation: subject_translation + self.offset,
            rotation: self.rotation,
            ..default()
        }
    }
}

/// Computes preset placement before the collision stage shortens its boom.
#[must_use]
pub fn perspective_pose(
    subject_translation: Vec3,
    subject_rotation: Quat,
    perspective: PerspectiveMode,
) -> Transform {
    CameraBoom::perspective(subject_translation, subject_rotation, perspective)
        .pose(subject_translation)
}

/// Traces eight corner rays along the third-person boom, skipping unreadable cells.
/// Invalid queries retain the full preset reach.
#[must_use]
pub fn collision_safe_perspective_pose(
    subject_translation: Vec3,
    subject_rotation: Quat,
    perspective: PerspectiveMode,
    world: &impl CollisionWorld,
) -> Transform {
    CameraBoom::perspective(subject_translation, subject_rotation, perspective)
        .clipped(subject_translation, world)
        .pose(subject_translation)
}

/// The rig's boom from the eye, keeping the eye's look direction.
#[must_use]
pub fn rig_pose(subject_translation: Vec3, subject_rotation: Quat, rig: CameraRig) -> Transform {
    CameraBoom::rig(subject_rotation, rig).pose(subject_translation)
}

/// Shortens a rig boom against collision exactly like the third-person boom.
#[must_use]
pub fn collision_safe_rig_pose(
    subject_translation: Vec3,
    subject_rotation: Quat,
    rig: CameraRig,
    world: &impl CollisionWorld,
) -> Transform {
    CameraBoom::rig(subject_rotation, rig)
        .clipped(subject_translation, world)
        .pose(subject_translation)
}

/// Clips eight corner rays along the boom `delta`, walking only the cells each ray crosses. Returns
/// the shorter boom when one of them hits.
pub(super) fn sweep_boom(
    subject_translation: Vec3,
    delta: Vec3,
    world: &impl CollisionWorld,
) -> Option<Vec3> {
    let origin = SimVec3::new(
        f64::from(subject_translation.x),
        f64::from(subject_translation.y),
        f64::from(subject_translation.z),
    );
    let sweep = SimVec3::new(f64::from(delta.x), f64::from(delta.y), f64::from(delta.z));
    let radius = f64::from(THIRD_PERSON_COLLISION_RADIUS_BLOCKS);
    let distance = f64::from(delta.length());
    let near_clip = f64::from(CAMERA_NEAR_PLANE_BLOCKS);
    let mut safe_distance = distance;
    let mut skipped = LenientSkipCounts::default();
    let offsets = std::array::from_fn(|corner| {
        SimVec3::new(
            if corner & 1 == 0 { -radius } else { radius },
            if corner & 2 == 0 { -radius } else { radius },
            if corner & 4 == 0 { -radius } else { radius },
        )
    });
    let entries = world.camera_segment_entries(offsets.map(|offset| origin + offset), sweep);
    for (offset, entry) in offsets.into_iter().zip(entries) {
        let Ok((entry, corner_skipped)) = entry else {
            continue;
        };
        skipped.unknown_runtime_id = skipped
            .unknown_runtime_id
            .saturating_add(corner_skipped.unknown_runtime_id);
        skipped.unloaded_chunk = skipped
            .unloaded_chunk
            .saturating_add(corner_skipped.unloaded_chunk);
        if let Some(entry) = entry {
            let hit = offset + sweep * entry;
            safe_distance =
                safe_distance.min((hit.length_squared().sqrt() - near_clip).max(near_clip));
        }
    }
    let shortened = (safe_distance < distance)
        .then(|| delta.normalize_or_zero() * safe_distance.max(0.25) as f32);
    record_boom_telemetry(shortened.unwrap_or(delta).length(), skipped);
    shortened
}

/// Logs only changes to the resolved radius bucket or skip tally.
fn record_boom_telemetry(radius: f32, skipped: LenientSkipCounts) {
    use std::sync::atomic::{AtomicU32, Ordering};
    static LAST_STATE: AtomicU32 = AtomicU32::new(u32::MAX);

    let bucket = (radius.clamp(0.0, THIRD_PERSON_RADIUS_BLOCKS) * 4.0).round() as u32;
    let unknown = skipped.unknown_runtime_id.min(0xFF);
    let unloaded = skipped.unloaded_chunk.min(0xFF);
    let state = bucket | (unknown << 16) | (unloaded << 24);
    if LAST_STATE.swap(state, Ordering::Relaxed) == state {
        return;
    }
    debug!(
        boom_radius = radius,
        skipped_unknown_runtime_id = skipped.unknown_runtime_id,
        skipped_unloaded_chunk = skipped.unloaded_chunk,
        "third-person camera boom resolved"
    );
}

/// Keeps the camera at the eye until authoritative collision data is available.
#[must_use]
pub fn unavailable_world_perspective_pose(
    subject_translation: Vec3,
    subject_rotation: Quat,
    _perspective: PerspectiveMode,
) -> Transform {
    Transform {
        translation: subject_translation,
        rotation: subject_rotation,
        ..default()
    }
}

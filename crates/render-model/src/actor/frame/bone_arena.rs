//! Bone matrices appended directly to the frame arena without per-actor temporary buffers.

use std::sync::Arc;

use foldhash::fast::FixedState;
use hashbrown::HashMap;

use super::{EntityRigId, RenderBoneTransform, affine_matrix};

/// One drawn pose's matrices for one geometry.
#[derive(Debug)]
struct CachedMatrices {
    /// Held so the pose's address names this pose while the entry lives.
    pose: Arc<[RenderBoneTransform]>,
    matrices: Vec<[[f32; 4]; 3]>,
    /// The frame that last drew the pose.
    frame: u64,
    pivots: Arc<[[f32; 3]]>,
}

impl CachedMatrices {
    /// Whether these are `pose`'s matrices about `pivots`.
    fn matches(&self, pose: &Arc<[RenderBoneTransform]>, pivots: &Arc<[[f32; 3]]>) -> bool {
        Arc::ptr_eq(&self.pose, pose)
            && (Arc::ptr_eq(&self.pivots, pivots) || *self.pivots == **pivots)
    }
}

/// Bone matrices of recently drawn poses keyed by pose allocation and geometry: every frame of
/// a tick shares a pose, so its matrices are computed once. Entries are checked against the
/// geometry's pivots on every use, so they stay valid across catalog changes.
#[derive(Debug, Default)]
pub(super) struct PoseMatrixCache {
    entries: HashMap<(usize, EntityRigId), CachedMatrices, FixedState>,
    /// Matrix buffers of released entries, reused by the next poses computed.
    spare: Vec<Vec<[[f32; 4]; 3]>>,
    frame: u64,
}

impl PoseMatrixCache {
    /// Releases poses no frame drew since the previous one, keeping their buffers for reuse.
    pub(super) fn begin_frame(&mut self) {
        self.frame += 1;
        let oldest = self.frame.saturating_sub(1);
        let spare = &mut self.spare;
        spare.clear();
        self.entries.retain(|_, entry| {
            let keep = entry.frame >= oldest;
            if !keep {
                spare.push(std::mem::take(&mut entry.matrices));
            }
            keep
        });
    }

    /// Validates a pose without changing cache ownership or frame counters.
    pub(super) fn pose_is_valid(
        &self,
        pose: &Arc<[RenderBoneTransform]>,
        geometry: EntityRigId,
        pivots: &Arc<[[f32; 3]]>,
    ) -> bool {
        let key = (Arc::as_ptr(pose).cast::<u8>() as usize, geometry);
        if let Some(entry) = self.entries.get(&key)
            && entry.matches(pose, pivots)
        {
            return true;
        }
        pose_matrices(pose, pivots).all(|matrix| matrix.is_some())
    }

    /// Whether `pose` already has cached matrices for `geometry`. Only finite poses are ever
    /// cached and an entry holds its pose allocation, so a hit proves every bone is finite.
    pub(super) fn holds_finite(
        &self,
        pose: &Arc<[RenderBoneTransform]>,
        geometry: EntityRigId,
    ) -> bool {
        let key = (Arc::as_ptr(pose).cast::<u8>() as usize, geometry);
        self.entries
            .get(&key)
            .is_some_and(|entry| Arc::ptr_eq(&entry.pose, pose))
    }

    /// [`append_pose_matrices`] through the cache.
    pub(super) fn append(
        &mut self,
        arena: &mut Vec<[[f32; 4]; 3]>,
        pose: &Arc<[RenderBoneTransform]>,
        geometry: EntityRigId,
        pivots: &Arc<[[f32; 3]]>,
    ) -> bool {
        let key = (Arc::as_ptr(pose).cast::<u8>() as usize, geometry);
        if let Some(entry) = self.entries.get_mut(&key)
            && entry.matches(pose, pivots)
        {
            entry.frame = self.frame;
            arena.extend_from_slice(&entry.matrices);
            return true;
        }
        let start = arena.len();
        if !append_pose_matrices(arena, pose, pivots) {
            return false;
        }
        let mut matrices = self.spare.pop().unwrap_or_default();
        matrices.clear();
        matrices.extend_from_slice(&arena[start..]);
        let replaced = self.entries.insert(
            key,
            CachedMatrices {
                pose: Arc::clone(pose),
                matrices,
                frame: self.frame,
                pivots: Arc::clone(pivots),
            },
        );
        if let Some(replaced) = replaced {
            self.spare.push(replaced.matrices);
        }
        true
    }
}

/// Composes each endpoint about the authored pivot or the origin for extra bones.
fn pose_matrices<'a>(
    transforms: &'a [RenderBoneTransform],
    pivots: &'a [[f32; 3]],
) -> impl Iterator<Item = Option<[[f32; 4]; 3]>> + 'a {
    transforms
        .iter()
        .enumerate()
        .map(move |(index, transform)| {
            affine_matrix(*transform, pivots.get(index).copied().unwrap_or([0.0; 3]))
        })
}

/// Writes one admitted span. Failure leaves scratch unpublished for a full rebuild.
pub(super) fn replace_pose_matrices(
    span: &mut [[[f32; 4]; 3]],
    transforms: &[RenderBoneTransform],
    pivots: &[[f32; 3]],
) -> bool {
    debug_assert_eq!(span.len(), transforms.len());
    for (slot, matrix) in span.iter_mut().zip(pose_matrices(transforms, pivots)) {
        let Some(matrix) = matrix else {
            return false;
        };
        *slot = matrix;
    }
    true
}

/// Appends one pose to its final arena; an invalid bone restores the original length.
pub(super) fn append_pose_matrices(
    arena: &mut Vec<[[f32; 4]; 3]>,
    transforms: &[RenderBoneTransform],
    pivots: &[[f32; 3]],
) -> bool {
    let start = arena.len();
    arena.reserve(transforms.len());
    for matrix in pose_matrices(transforms, pivots) {
        let Some(matrix) = matrix else {
            arena.truncate(start);
            return false;
        };
        arena.push(matrix);
    }
    true
}

#[cfg(test)]
#[path = "bone_arena/tests.rs"]
mod tests;

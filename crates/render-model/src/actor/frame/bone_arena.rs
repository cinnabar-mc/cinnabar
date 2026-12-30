//! Pose conversion and independent publication of the two dense bone arenas.

use std::sync::Arc;

use foldhash::fast::FixedState;
use hashbrown::HashMap;

use super::{ActorRigRenderInput, EntityRigId, RenderBoneTransform, affine_matrix};

type Matrix = [[f32; 4]; 3];

/// The exact inputs to one admitted matrix range. Strong references prevent address reuse.
#[derive(Debug)]
struct Sources {
    poses: [Arc<[RenderBoneTransform]>; 2],
    pivots: Arc<[[f32; 3]]>,
    geometry: EntityRigId,
}

/// Only admitted ranges participate in comparisons, in their final packed order.
#[derive(Debug, Default)]
pub(super) struct PublishedBones {
    sources: Vec<Sources>,
    arenas: [Arc<[Matrix]>; 2],
    scratch: Vec<Matrix>,
    changed: [bool; 2],
    shared: bool,
    len: usize,
}

// The manifest reuse check reads the very same poses that define the packed ranges.
impl std::ops::Index<usize> for PublishedBones {
    type Output = [Arc<[RenderBoneTransform]>; 2];

    fn index(&self, index: usize) -> &Self::Output {
        &self.sources[index].poses
    }
}

impl PublishedBones {
    /// Starts a comparison against the last complete draw sequence.
    pub(super) fn begin_frame(&mut self) {
        self.scratch.clear();
        self.changed = [false; 2];
        self.shared = true;
        self.len = 0;
    }

    /// Records a validated draw and returns its common base in both arenas.
    pub(super) fn admit(
        &mut self,
        index: usize,
        input: &ActorRigRenderInput,
        geometry: EntityRigId,
        pivots: &Arc<[[f32; 3]]>,
    ) -> u32 {
        let poses = [&input.previous_bones, &input.current_bones];
        self.shared &= Arc::ptr_eq(poses[0], poses[1]);
        if let Some(old) = self.sources.get_mut(index) {
            if !Arc::ptr_eq(&old.pivots, pivots) {
                self.changed = [true; 2];
                old.pivots = Arc::clone(pivots);
            }
            old.geometry = geometry;
            for (endpoint, pose) in poses.into_iter().enumerate() {
                if !Arc::ptr_eq(&old.poses[endpoint], pose) {
                    self.changed[endpoint] = true;
                    old.poses[endpoint] = Arc::clone(pose);
                }
            }
        } else {
            self.changed = [true; 2];
            self.sources.push(Sources {
                poses: poses.map(Arc::clone),
                geometry,
                pivots: Arc::clone(pivots),
            });
        }
        let base = self.len;
        self.len += poses[0].len();
        base as u32
    }

    /// Materializes only changed endpoints. A shared pair can reuse either unchanged arena.
    pub(super) fn publish(&mut self, count: usize, cache: &PoseMatrixCache) -> [Arc<[Matrix]>; 2] {
        if self.sources.len() != count {
            self.sources.truncate(count);
            self.changed = [true; 2];
        }
        if self.shared {
            let keep = usize::from(self.changed[0] && !self.changed[1]);
            self.rebuild_if_changed(keep, cache);
            if !Arc::ptr_eq(&self.arenas[0], &self.arenas[1]) {
                self.arenas[1 - keep] = Arc::clone(&self.arenas[keep]);
            }
        } else {
            self.rebuild_if_changed(0, cache);
            self.rebuild_if_changed(1, cache);
        }
        self.arenas.clone()
    }

    /// Every recorded source was prepared in this frame and stays resident through publication.
    fn rebuild_if_changed(&mut self, endpoint: usize, cache: &PoseMatrixCache) {
        if !self.changed[endpoint] {
            return;
        }
        self.scratch.clear();
        self.scratch.reserve(self.len);
        for source in &self.sources {
            let key = pose_key(&source.poses[endpoint], source.geometry);
            self.scratch
                .extend_from_slice(&cache.entries[&key].matrices);
        }
        Self::update(&mut self.arenas[endpoint], &self.scratch);
    }

    /// Keeps readers of earlier frames isolated when any packed matrix changed.
    fn update(published: &mut Arc<[Matrix]>, matrices: &[Matrix]) {
        if bytemuck::cast_slice::<_, u8>(published.as_ref())
            != bytemuck::cast_slice::<_, u8>(matrices)
        {
            *published = Arc::from(matrices);
        }
    }
}

/// The entry retains its pose, so two live poses cannot share a key for the same geometry.
fn pose_key(pose: &Arc<[RenderBoneTransform]>, geometry: EntityRigId) -> (usize, EntityRigId) {
    (Arc::as_ptr(pose).cast::<u8>() as usize, geometry)
}

/// One drawn pose's matrices for one geometry.
#[derive(Debug)]
struct CachedMatrices {
    /// Held so the pose's address names this pose while the entry lives.
    pose: Arc<[RenderBoneTransform]>,
    matrices: Vec<Matrix>,
    /// The frame that last drew the pose.
    frame: u64,
    pivots: Arc<[[f32; 3]]>,
}

impl CachedMatrices {
    /// Whether these are `pose`'s matrices about `pivots`.
    fn matches(&self, pose: &Arc<[RenderBoneTransform]>, pivots: &Arc<[[f32; 3]]>) -> bool {
        Arc::ptr_eq(&self.pose, pose)
            && (Arc::ptr_eq(&self.pivots, pivots)
                || bytemuck::cast_slice::<_, u8>(self.pivots.as_ref())
                    == bytemuck::cast_slice::<_, u8>(pivots.as_ref()))
    }
}

/// Bone matrices of recently drawn poses keyed by pose allocation and geometry: every frame of
/// a tick shares a pose, so its matrices are computed once. Entries are checked against the
/// geometry's pivots on every use, so they stay valid across catalog changes.
#[derive(Debug, Default)]
pub(super) struct PoseMatrixCache {
    entries: HashMap<(usize, EntityRigId), CachedMatrices, FixedState>,
    /// Matrix buffers of released entries, reused by the next poses computed.
    spare: Vec<Vec<Matrix>>,
    frame: u64,
    /// Entries the last rebuild left undrawn may remain.
    unswept: bool,
    #[cfg(test)]
    converted_bones: usize,
}

impl PoseMatrixCache {
    /// An unchanged manifest draws only what the last rebuild drew. The first such frame releases
    /// everything else, and later ones do no cache work.
    pub(super) fn reuse_frame(&mut self) {
        if std::mem::take(&mut self.unswept) {
            let drawn = self.frame;
            self.entries.retain(|_, entry| entry.frame == drawn);
            self.spare.clear();
        }
        #[cfg(test)]
        {
            self.converted_bones = 0;
        }
    }

    /// Releases poses no frame drew since the previous one, keeping their buffers for reuse.
    pub(super) fn begin_frame(&mut self) {
        self.frame += 1;
        self.unswept = true;
        #[cfg(test)]
        {
            self.converted_bones = 0;
        }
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
        let key = pose_key(pose, geometry);
        if let Some(entry) = self.entries.get(&key)
            && entry.matches(pose, pivots)
        {
            return true;
        }
        pose.iter().enumerate().all(|(index, transform)| {
            affine_matrix(*transform, pivots.get(index).copied().unwrap_or([0.0; 3])).is_some()
        })
    }

    /// Whether `pose` already has cached matrices for `geometry`. Only finite poses are ever
    /// cached and an entry holds its pose allocation, so a hit proves every bone is finite.
    pub(super) fn holds_finite(
        &self,
        pose: &Arc<[RenderBoneTransform]>,
        geometry: EntityRigId,
    ) -> bool {
        let key = pose_key(pose, geometry);
        self.entries
            .get(&key)
            .is_some_and(|entry| Arc::ptr_eq(&entry.pose, pose))
    }

    /// Validates and pins one converted slice until the next frame, returning the frame that last
    /// drew it or none for an invalid pose. No arena is written here.
    fn prepare(
        &mut self,
        pose: &Arc<[RenderBoneTransform]>,
        geometry: EntityRigId,
        pivots: &Arc<[[f32; 3]]>,
    ) -> Option<u64> {
        let key = pose_key(pose, geometry);
        if let Some(entry) = self.entries.get_mut(&key)
            && entry.matches(pose, pivots)
        {
            return Some(std::mem::replace(&mut entry.frame, self.frame));
        }
        let mut matrices = self.spare.pop().unwrap_or_default();
        // A succession of large models must not leave a large allocation on every small rig.
        if matrices.capacity() > (2 * pose.len()).max(4) {
            matrices = Vec::new();
        } else {
            matrices.clear();
        }
        if !append_pose_matrices(&mut matrices, pose, pivots) {
            self.spare.push(matrices);
            return None;
        }
        #[cfg(test)]
        {
            self.converted_bones += matrices.len();
        }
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
        Some(self.frame.saturating_sub(1))
    }

    /// Prepares each distinct endpoint once, also for the staged-geometry admission pass. A pair
    /// with an invalid endpoint counts neither as drawn.
    pub(super) fn prepare_pair(
        &mut self,
        input: &ActorRigRenderInput,
        geometry: EntityRigId,
        pivots: &Arc<[[f32; 3]]>,
    ) -> bool {
        let (previous, current) = (&input.previous_bones, &input.current_bones);
        let Some(drawn) = self.prepare(previous, geometry, pivots) else {
            return false;
        };
        if Arc::ptr_eq(previous, current) || self.prepare(current, geometry, pivots).is_some() {
            return true;
        }
        // Another draw of this frame may share the valid endpoint, so restore its own stamp.
        if let Some(entry) = self.entries.get_mut(&pose_key(previous, geometry)) {
            entry.frame = drawn;
        }
        false
    }
}

/// Appends one pose to its final arena; an invalid bone restores the original length.
pub(super) fn append_pose_matrices(
    arena: &mut Vec<[[f32; 4]; 3]>,
    transforms: &[RenderBoneTransform],
    pivots: &[[f32; 3]],
) -> bool {
    let start = arena.len();
    arena.reserve(transforms.len());
    for (index, transform) in transforms.iter().enumerate() {
        let Some(matrix) =
            affine_matrix(*transform, pivots.get(index).copied().unwrap_or([0.0; 3]))
        else {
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

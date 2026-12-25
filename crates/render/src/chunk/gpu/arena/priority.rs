use super::*;
use crate::chunk::queue::{RetainedUploadPriorities, upload_distance_key};
use std::cmp::Reverse;

type UploadOrder = (Reverse<bool>, i128, u32, SubChunkKey);

/// The camera that orders terrain uploads.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::chunk) struct UploadView {
    position: Vec3,
    forward: Option<Vec3>, // `None` orders by distance alone
}

impl UploadView {
    /// Directions per axis unit; small turns between them keep every retained rank.
    const DIRECTION_STEPS: f32 = 8.0;

    /// Orders uploads for a camera looking along `forward`.
    pub(in crate::chunk) fn new(position: Vec3, forward: Vec3) -> Self {
        Self {
            position,
            forward: Some(
                (forward * Self::DIRECTION_STEPS)
                    .round()
                    .normalize_or_zero(),
            ),
        }
    }

    /// Squared distance, doubled more than 60 degrees off the view axis and quadrupled behind the
    /// camera. Terrain at the player's feet still precedes the horizon, whichever way they face.
    fn rank(self, key: SubChunkKey) -> f32 {
        let distance = ChunkUploadPriority::from_camera(key, self.position).distance_squared();
        let Some(forward) = self.forward else {
            return distance;
        };
        let center = Vec3::from_array(chunk_origin(key).map(|axis| axis as f32 + 8.0));
        let along = (center - self.position).dot(forward);
        if along < -8.0 {
            distance * 4.0
        } else if along < 0.5 * distance.sqrt() {
            distance * 2.0
        } else {
            distance
        }
    }
}

impl From<Vec3> for UploadView {
    fn from(position: Vec3) -> Self {
        Self {
            position,
            forward: None,
        }
    }
}

/// Keeps rank buckets across frames while aging only changes scheduling tiers.
#[derive(Default)]
pub(super) struct GpuUpdatePriorities {
    view: Option<UploadView>,
    order: RetainedUploadPriorities<Entity, UploadOrder>,
    #[cfg(test)]
    rank_evaluations: usize,
}

/// Orders urgent, then starved, then best-ranked updates, retaining unchanged buckets and ranks.
pub(super) fn plan_updates(
    candidates: Vec<GpuUpdateCandidate>,
    allocations: &HashMap<Entity, ArenaAllocation>,
    view: UploadView,
    active_tint_identity: ChunkBiomeTintIdentity,
    fairness: &GpuUpdateFairness,
) -> Vec<Entity> {
    let mut priorities = fairness.priorities.lock().unwrap();
    let view_unchanged = priorities.view == Some(view);
    priorities.view = Some(view);
    #[cfg(test)]
    {
        priorities.rank_evaluations = 0;
    }
    priorities.order.begin();
    for candidate in candidates {
        if !chunk_tint_identity_is_active(candidate.tint_identity, active_tint_identity)
            || allocations
                .get(&candidate.entity)
                .is_some_and(|allocation| {
                    allocation.generation == candidate.generation
                        && allocation.tint_identity == candidate.tint_identity
                })
        {
            continue;
        }
        let cached = priorities
            .order
            .priority(candidate.entity)
            .filter(|order| view_unchanged && order.3 == candidate.key);
        let rank = if let Some(order) = cached {
            order.2
        } else {
            #[cfg(test)]
            {
                priorities.rank_evaluations += 1;
            }
            upload_distance_key(view.rank(candidate.key))
        };
        let age = fairness.wait_age(candidate.entity);
        // Birth frames retain oldest-first order without rekeying every starved waiter each frame.
        // Saturated ages tie, just as they do in the original age comparison.
        let birth = if age == u32::MAX {
            i128::MIN
        } else if age >= GPU_UPDATE_STARVED_FRAMES {
            i128::from(fairness.priority_frame) - i128::from(age)
        } else {
            i128::MAX
        };
        priorities.order.update(
            candidate.entity,
            (
                Reverse(candidate.priority.is_urgent() || fairness.is_urgent(candidate.entity)),
                birth,
                rank,
                candidate.key,
            ),
        );
    }
    priorities.order.finish();
    priorities.order.ordered().collect()
}

#[cfg(test)]
mod tests;

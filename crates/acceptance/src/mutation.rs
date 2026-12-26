use std::time::{Duration, Instant};

use world::SubChunkKey;

use {
    super::world_ready::{WorldReadySnapshot, authoritative_received_radius},
    diagnostics::markers::{MUTATION_COORDINATE, WORLD_READY},
};

const MUTATION_X_OFFSET_BLOCKS: i32 = 4;

#[derive(Debug, Clone)]
pub struct PendingMutation {
    pub key: SubChunkKey,
    pub observed_at: Instant,
}

#[derive(Debug)]
pub struct MutationTracker {
    pub coordinate: [i32; 3],
    pub armed_at: Instant,
    pub pending: Option<PendingMutation>,
    pub visible_count: u64,
}

impl MutationTracker {
    pub fn new(coordinate: [i32; 3]) -> Self {
        Self::armed(coordinate, Instant::now())
    }

    pub const fn armed(coordinate: [i32; 3], armed_at: Instant) -> Self {
        Self {
            coordinate,
            armed_at,
            pending: None,
            visible_count: 0,
        }
    }

    pub const fn coordinate(&self) -> [i32; 3] {
        self.coordinate
    }

    pub fn observe(&mut self, event: &protocol::WorldEvent, observed_at: Instant) -> bool {
        if observed_at < self.armed_at {
            return false;
        }
        let protocol::WorldEvent::BlockUpdates(updates) = event else {
            return false;
        };
        let Some(update) = updates
            .iter()
            .find(|update| update.position == self.coordinate)
        else {
            return false;
        };
        self.pending = Some(PendingMutation {
            key: SubChunkKey::new(
                update.dimension,
                update.position[0].div_euclid(16),
                update.position[1].div_euclid(16),
                update.position[2].div_euclid(16),
            ),
            observed_at,
        });
        true
    }

    pub fn acknowledge(
        &mut self,
        key: SubChunkKey,
        dirty_since: Instant,
        applied_at: Instant,
    ) -> Option<Duration> {
        let pending = self.pending.as_ref()?;
        if pending.key != key
            || dirty_since < pending.observed_at
            || applied_at < pending.observed_at
        {
            return None;
        }
        let observed_at = pending.observed_at;
        self.pending = None;
        self.visible_count = self.visible_count.saturating_add(1);
        Some(applied_at.saturating_duration_since(observed_at))
    }

    pub const fn visible_count(&self) -> u64 {
        self.visible_count
    }
}

pub fn deterministic_mutation_coordinate(
    surface_eye_position: [f32; 3],
    surface_anchor: [i32; 2],
) -> [i32; 3] {
    let surface_y = surface_eye_position[1]
        .floor()
        .clamp(i32::MIN as f32, i32::MAX as f32) as i32;
    [
        surface_anchor[0].saturating_add(MUTATION_X_OFFSET_BLOCKS),
        surface_y.saturating_sub(1),
        surface_anchor[1],
    ]
}

pub fn world_ready_markers(snapshot: WorldReadySnapshot) -> Option<[String; 2]> {
    let coordinate = snapshot.mutation_coordinate?;
    authoritative_received_radius(snapshot.received_radius_chunks)?;
    let cohort = snapshot.cohort.filter(|status| status.is_exact())?;
    if snapshot.rendered_sub_chunks == 0
        || snapshot.resident_sub_chunks == 0
        || snapshot.visible_sub_chunks == 0
        || !snapshot.mutation_target_rendered
        || !snapshot.mutation_target_visible
        || !snapshot.mutation_target_clean
        || !snapshot.work.is_empty_after_ingress_fence()
    {
        return None;
    }
    Some([
        format!(
            "{MUTATION_COORDINATE}={},{},{}",
            coordinate[0], coordinate[1], coordinate[2]
        ),
        format!(
            "{WORLD_READY} radius={} rendered={} resident={} visible={}",
            cohort.target.radius,
            snapshot.rendered_sub_chunks,
            snapshot.resident_sub_chunks,
            snapshot.visible_sub_chunks,
        ),
    ])
}

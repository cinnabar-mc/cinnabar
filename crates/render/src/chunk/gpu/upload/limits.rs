//! How much one frame's terrain upload preparation may spend.

use crate::chunk::*;
use render_scene::ChunkUploadBudget;

/// Bounds pack bursts even when no publication service supplied a deadline.
pub(in crate::chunk) fn frame_limits(budget: &ChunkUploadBudget, pack: bool) -> (usize, Duration) {
    let config = PublicationServiceConfig::DEFAULT;
    if pack {
        (
            128,
            budget
                .max_preparation_time
                .min(config.covered_frame_preparation_time),
        )
    } else {
        (
            budget.max_per_frame.max(config.maximum_frame_items),
            budget.max_preparation_time,
        )
    }
}

/// The upload budget, and whether a shader pack draws the terrain these uploads feed.
#[derive(SystemParam)]
pub(in crate::chunk) struct ChunkUploadLimits<'w> {
    pub(super) budget: Res<'w, ChunkUploadBudget>,
    pub(super) pack: Option<Res<'w, render_scene::shaderpack::ShaderPackDrawnCategories>>,
}

/// Elapsed-time allowance for one frame's upload preparation loop, from a caller-read start.
#[derive(Clone, Copy, Debug)]
pub(in crate::chunk) struct PreparationDeadline {
    started: Instant,
    allowance: Duration,
}

impl PreparationDeadline {
    /// Starts the allowance at the render edge's supplied observation.
    pub(in crate::chunk) const fn new(started: Instant, allowance: Duration) -> Self {
        Self { started, allowance }
    }

    /// Whether another candidate may be prepared at `now`; a frame that has admitted nothing
    /// always may, so one expensive item still progresses.
    pub(in crate::chunk) fn admits_more(self, now: Instant, admitted: usize) -> bool {
        admitted == 0 || now.saturating_duration_since(self.started) < self.allowance
    }
}

use std::time::Duration;

use bevy::{
    prelude::{App, DetectChangesMut, IntoScheduleConfigs, Res, ResMut, Resource, Time, Update},
    time::Real,
};
use client_state::RuntimeFrameSet;
use render_api::{PublicationAllowance, PublicationServiceConfig};
use render_scene::{ChunkRenderApplySet, ChunkRenderQueue, ChunkTextureReload, ChunkUploadBudget};

const NANOS_PER_SECOND: u128 = 1_000_000_000;
const RECOVERY_STREAK_FRAMES: u32 = 120;
const RENDER_QUEUE_PRESSURE_ITEMS: usize = 512;

/// Under sustained genuine pressure the per-frame operation caps collapse
/// toward this floor instead of one, so a draining backlog keeps making
/// progress and the pressure state stays escapable.
const MINIMUM_PRESSURE_OPERATIONS_PER_FRAME: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublicationFrameWork {
    pub mesh_jobs_dispatched: usize,
    pub mesh_changes_published: usize,
    pub mesh_payloads_published: usize,
    pub mesh_bytes_published: u64,
    pub pending_mesh_jobs: usize,
    pub in_flight_mesh_jobs: usize,
    pub upload_queue_items: usize,
    pub upload_queue_bytes: u64,
    pub allowance_live_permits: usize,
    pub allowance_live_payload_bytes: u64,
    pub stream_pending_mesh_changes: usize,
    pub cohort_expected: usize,
    pub cohort_loaded: usize,
    pub resident_meshes: usize,
    pub cave_visible_meshes: usize,
    pub frustum_visible_meshes: usize,
    pub submitted_meshes: usize,
    pub gpu_completed_meshes: usize,
}

impl PublicationFrameWork {
    #[must_use]
    /// Returns an empty frame observation with no publication pressure.
    pub const fn healthy() -> Self {
        Self {
            mesh_jobs_dispatched: 0,
            mesh_changes_published: 0,
            mesh_payloads_published: 0,
            mesh_bytes_published: 0,
            pending_mesh_jobs: 0,
            in_flight_mesh_jobs: 0,
            upload_queue_items: 0,
            upload_queue_bytes: 0,
            allowance_live_permits: 0,
            allowance_live_payload_bytes: 0,
            stream_pending_mesh_changes: 0,
            cohort_expected: 0,
            cohort_loaded: 0,
            resident_meshes: 0,
            cave_visible_meshes: 0,
            frustum_visible_meshes: 0,
            submitted_meshes: 0,
            gpu_completed_meshes: 0,
        }
    }
}

impl Default for PublicationFrameWork {
    fn default() -> Self {
        Self::healthy()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PublicationDiagnostics {
    pub frame_sequence: u64,
    pub observed_frame_time: Duration,
    pub budget: ChunkUploadBudget,
    pub under_target_streak: u32,
    pub multiplicative_decreases: u64,
    pub additive_increases: u64,
    pub last_work: PublicationFrameWork,
}

#[derive(Resource, Debug, Clone)]
pub struct PublicationController {
    config: PublicationServiceConfig,
    item_rate_per_second: u32,
    byte_rate_per_second: u64,
    zero_byte_operations_per_frame: usize,
    item_operations_per_frame: usize,
    allowance: PublicationAllowance,
    item_numerator_remainder: u128,
    byte_numerator_remainder: u128,
    pressure_active: bool,
    previous_upload_queue_items: usize,
    world_covered: bool, // a loading screen hides the world
    geometry_held: bool, // a pack reload kept the renderer from applying its queue
    diagnostics: PublicationDiagnostics,
}

/// It paces uploads for this machine's GPU, and each frame rewrites what it knows of the world.
impl session_scope::ProcessScoped for PublicationController {}

impl Default for PublicationController {
    fn default() -> Self {
        Self::new(PublicationServiceConfig::DEFAULT)
    }
}

impl PublicationController {
    #[must_use]
    /// Creates the shared publication allowance from validated service limits.
    pub fn new(config: PublicationServiceConfig) -> Self {
        assert!(config.minimum_items_per_second > 0);
        assert!(config.minimum_bytes_per_second > 0);
        assert!(config.minimum_items_per_second <= config.target_items_per_second);
        assert!(config.minimum_bytes_per_second <= config.target_bytes_per_second);
        assert!(config.maximum_frame_items <= config.maximum_burst_items);
        assert!(config.maximum_frame_bytes <= config.maximum_burst_bytes);
        let zero_byte_operations_per_frame = config.maximum_zero_byte_operations_per_frame;
        let item_operations_per_frame = config.maximum_frame_items;
        let budget = frame_budget(
            config,
            item_operations_per_frame,
            0,
            0,
            zero_byte_operations_per_frame,
            config.maximum_frame_preparation_time,
        );
        Self {
            config,
            item_rate_per_second: config.target_items_per_second,
            byte_rate_per_second: config.target_bytes_per_second,
            zero_byte_operations_per_frame,
            item_operations_per_frame,
            allowance: PublicationAllowance::new(config),
            item_numerator_remainder: 0,
            byte_numerator_remainder: 0,
            pressure_active: false,
            previous_upload_queue_items: 0,
            world_covered: false,
            geometry_held: false,
            diagnostics: PublicationDiagnostics {
                budget,
                ..Default::default()
            },
        }
    }

    /// Refills the frame allowance using elapsed time and the previous frame's pressure.
    pub fn begin_frame(&mut self, elapsed: Duration) {
        self.diagnostics.frame_sequence = self.diagnostics.frame_sequence.saturating_add(1);
        self.diagnostics.observed_frame_time = elapsed;
        self.update_pressure_state();
        // Frames without a world must not repeat the retired session's backlog.
        self.diagnostics.last_work = PublicationFrameWork::default();

        let (items, item_remainder) = accrue_tokens(
            u128::from(self.item_rate_per_second),
            elapsed,
            self.item_numerator_remainder,
            0,
            self.config.maximum_burst_items as u128,
        );
        let (bytes, byte_remainder) = accrue_tokens(
            u128::from(self.byte_rate_per_second),
            elapsed,
            self.byte_numerator_remainder,
            0,
            u128::from(self.config.maximum_burst_bytes),
        );
        let issued_items = usize::try_from(items)
            .unwrap_or(self.config.maximum_burst_items)
            .min(self.config.maximum_burst_items);
        let issued_bytes = u64::try_from(bytes)
            .unwrap_or(self.config.maximum_burst_bytes)
            .min(self.config.maximum_burst_bytes);
        self.item_numerator_remainder = item_remainder;
        self.byte_numerator_remainder = byte_remainder;
        self.allowance.begin_frame(
            self.diagnostics.frame_sequence,
            issued_items,
            issued_bytes,
            self.zero_byte_operations_per_frame,
            self.item_operations_per_frame,
        );
        self.diagnostics.budget = frame_budget(
            self.config,
            self.item_operations_per_frame,
            self.allowance.frame_remaining_items(),
            self.allowance.frame_remaining_bytes(),
            self.zero_byte_operations_per_frame,
            self.preparation_time(),
        );
    }

    /// Selects the upload-preparation time for a hidden or visible world, starting this frame.
    pub fn set_world_covered(&mut self, covered: bool) {
        self.world_covered = covered;
        self.diagnostics.budget = self
            .diagnostics
            .budget
            .with_preparation_time(self.preparation_time());
    }

    /// Returns the render-thread time one frame may spend preparing uploads.
    const fn preparation_time(&self) -> Duration {
        if self.world_covered {
            self.config.covered_frame_preparation_time
        } else {
            self.config.maximum_frame_preparation_time
        }
    }

    /// Retains this frame's work for diagnostics and the next pressure decision.
    pub fn finish_frame(&mut self, work: PublicationFrameWork) {
        self.diagnostics.last_work = work;
    }

    /// Replaces the backlog sample with what this frame's render application left queued.
    fn record_applied_backlog(&mut self, items: usize, bytes: u64) {
        self.diagnostics.last_work.upload_queue_items = items;
        self.diagnostics.last_work.upload_queue_bytes = bytes;
    }

    #[must_use]
    /// Returns the current frame's upload and zero-byte operation caps.
    pub const fn budget(&self) -> ChunkUploadBudget {
        self.diagnostics.budget
    }

    #[must_use]
    /// Returns a shared handle to the publication permits.
    pub fn allowance(&self) -> PublicationAllowance {
        self.allowance.clone()
    }

    #[must_use]
    #[cfg(any(test, feature = "test-support"))]
    /// Returns unused item permits for publication regression fixtures.
    pub fn accrued_items(&self) -> usize {
        self.allowance.remaining_items()
    }

    #[must_use]
    #[cfg(any(test, feature = "test-support"))]
    /// Returns unused byte permits for publication regression fixtures.
    pub fn accrued_bytes(&self) -> u64 {
        self.allowance.remaining_bytes()
    }

    #[must_use]
    /// Returns the latest budget and pressure observations.
    pub const fn diagnostics(&self) -> PublicationDiagnostics {
        self.diagnostics
    }

    /// Reduces stalled backlog caps and gradually restores them after recovery.
    fn update_pressure_state(&mut self) {
        let work = self.diagnostics.last_work;
        if self.geometry_held {
            // The renderer skipped its queue, so this backlog says nothing about GPU pressure.
            // Remembering its size lets the release frame's remainder count as draining.
            self.previous_upload_queue_items = work.upload_queue_items;
            return;
        }
        if work.upload_queue_items >= RENDER_QUEUE_PRESSURE_ITEMS
            || work.upload_queue_bytes >= self.config.maximum_frame_bytes
        {
            self.pressure_active = true;
        } else if work.upload_queue_items < RENDER_QUEUE_PRESSURE_ITEMS / 2
            && work.upload_queue_bytes < self.config.maximum_frame_bytes / 2
        {
            self.pressure_active = false;
        }
        let draining = work.upload_queue_items < self.previous_upload_queue_items;
        self.previous_upload_queue_items = work.upload_queue_items;
        // A backlog that is measurably draining proves the collapsed caps can
        // keep up; halving further would only dig the one-operation trap that
        // once starved live joins. Collapse only while the queue is stuck or
        // still growing.
        let gpu_backlog = self.pressure_active && !draining;
        if gpu_backlog {
            let previous_item_rate = self.item_rate_per_second;
            let previous_byte_rate = self.byte_rate_per_second;
            let previous_zero_cap = self.zero_byte_operations_per_frame;
            let previous_item_cap = self.item_operations_per_frame;
            self.item_rate_per_second = self.config.minimum_items_per_second;
            self.byte_rate_per_second = self.config.minimum_bytes_per_second;
            if self.zero_byte_operations_per_frame > 0 {
                self.zero_byte_operations_per_frame = self
                    .zero_byte_operations_per_frame
                    .saturating_div(2)
                    .max(MINIMUM_PRESSURE_OPERATIONS_PER_FRAME)
                    .min(self.config.maximum_zero_byte_operations_per_frame);
            }
            if self.item_operations_per_frame > 0 {
                self.item_operations_per_frame = self
                    .item_operations_per_frame
                    .saturating_div(2)
                    .max(MINIMUM_PRESSURE_OPERATIONS_PER_FRAME)
                    .min(self.config.maximum_frame_items);
            }
            if self.item_rate_per_second != previous_item_rate
                || self.byte_rate_per_second != previous_byte_rate
                || self.zero_byte_operations_per_frame != previous_zero_cap
                || self.item_operations_per_frame != previous_item_cap
            {
                self.diagnostics.multiplicative_decreases =
                    self.diagnostics.multiplicative_decreases.saturating_add(1);
            }
            self.diagnostics.under_target_streak = 0;
            return;
        }

        let recovering = self.item_rate_per_second != self.config.target_items_per_second
            || self.byte_rate_per_second != self.config.target_bytes_per_second
            || self.zero_byte_operations_per_frame
                < self.config.maximum_zero_byte_operations_per_frame
            || self.item_operations_per_frame < self.config.maximum_frame_items;
        if !recovering {
            self.diagnostics.under_target_streak = 0;
            return;
        }
        self.diagnostics.under_target_streak = self
            .diagnostics
            .under_target_streak
            .checked_add(1)
            .unwrap_or(RECOVERY_STREAK_FRAMES)
            .min(RECOVERY_STREAK_FRAMES);
        if self.diagnostics.under_target_streak < RECOVERY_STREAK_FRAMES {
            return;
        }
        self.diagnostics.under_target_streak = 0;
        let rates_recovered = self.item_rate_per_second != self.config.target_items_per_second
            || self.byte_rate_per_second != self.config.target_bytes_per_second;
        self.item_rate_per_second = self.config.target_items_per_second;
        self.byte_rate_per_second = self.config.target_bytes_per_second;
        let previous_zero_cap = self.zero_byte_operations_per_frame;
        self.zero_byte_operations_per_frame = geometric_cap_recovery(
            previous_zero_cap,
            self.config.maximum_zero_byte_operations_per_frame,
        );
        let previous_item_cap = self.item_operations_per_frame;
        self.item_operations_per_frame =
            geometric_cap_recovery(previous_item_cap, self.config.maximum_frame_items);
        if rates_recovered
            || self.zero_byte_operations_per_frame != previous_zero_cap
            || self.item_operations_per_frame != previous_item_cap
        {
            self.diagnostics.additive_increases =
                self.diagnostics.additive_increases.saturating_add(1);
        }
    }
}

/// Refills the allowance before world publication and samples the backlog after render application.
pub fn configure_publication_frame(app: &mut App) {
    app.add_systems(
        Update,
        (
            begin_publication_frame
                .in_set(RuntimeFrameSet::PublicationBudget)
                .before(ChunkRenderApplySet),
            sample_applied_backlog.after(ChunkRenderApplySet),
        ),
    );
}

/// A batch handed off this frame is applied in the same frame, so only the residue is pressure.
fn sample_applied_backlog(
    mut controller: ResMut<PublicationController>,
    queue: Option<Res<ChunkRenderQueue>>,
    reload: Option<Res<ChunkTextureReload>>,
) {
    controller.geometry_held |= reload.is_some_and(|reload| reload.geometry_pending());
    if let Some(queue) = queue {
        controller.record_applied_backlog(queue.retained_len(), queue.pending_bytes());
    }
}

/// Refills the runtime allowance and publishes the matching renderer budget.
pub fn begin_publication_frame(
    time: Res<Time<Real>>,
    mut controller: ResMut<PublicationController>,
    mut budget: ResMut<ChunkUploadBudget>,
    reload: Option<Res<ChunkTextureReload>>,
) {
    controller.begin_frame(time.delta());
    // The render thread can release the hold mid-frame, so it is sampled on both sides of the
    // renderer's queue application.
    controller.geometry_held = reload.is_some_and(|reload| reload.geometry_pending());
    // The budget is extracted whenever it counts as changed, so a steady budget is not rewritten.
    budget.set_if_neq(controller.budget());
}

#[must_use]
/// Formats the latest budget and backlog counters for diagnostics.
pub fn adaptive_publication_diagnostic_line(diagnostics: PublicationDiagnostics) -> String {
    let work = diagnostics.last_work;
    let published_zero_items = work
        .mesh_changes_published
        .saturating_sub(work.mesh_payloads_published);
    format!(
        "ADAPTIVE_PUBLICATION frame={} frame_us={} cap_items={} cap_bytes={} cap_zero={} under_target_streak={} decreases={} increases={} dispatched={} published={} published_payload_items={} published_zero_items={} published_bytes={} pending={} in_flight={} upload_items={} upload_bytes={} live_permits={} live_bytes={} stream_changes={} cohort_loaded={} cohort_expected={} resident={} cave={} frustum={} submitted={} gpu_completed={}",
        diagnostics.frame_sequence,
        diagnostics.observed_frame_time.as_micros(),
        diagnostics.budget.max_per_frame,
        diagnostics.budget.max_bytes_per_frame,
        diagnostics.budget.max_zero_byte_operations_per_frame,
        diagnostics.under_target_streak,
        diagnostics.multiplicative_decreases,
        diagnostics.additive_increases,
        work.mesh_jobs_dispatched,
        work.mesh_changes_published,
        work.mesh_payloads_published,
        published_zero_items,
        work.mesh_bytes_published,
        work.pending_mesh_jobs,
        work.in_flight_mesh_jobs,
        work.upload_queue_items,
        work.upload_queue_bytes,
        work.allowance_live_permits,
        work.allowance_live_payload_bytes,
        work.stream_pending_mesh_changes,
        work.cohort_loaded,
        work.cohort_expected,
        work.resident_meshes,
        work.cave_visible_meshes,
        work.frustum_visible_meshes,
        work.submitted_meshes,
        work.gpu_completed_meshes,
    )
}

/// Bounds renderer work by both available permits and per-frame caps.
fn frame_budget(
    config: PublicationServiceConfig,
    item_operations_per_frame: usize,
    accrued_items: usize,
    accrued_bytes: u64,
    zero_byte_operations_per_frame: usize,
    preparation_time: Duration,
) -> ChunkUploadBudget {
    ChunkUploadBudget::new(
        accrued_items
            .min(item_operations_per_frame)
            .min(config.maximum_frame_items),
        accrued_bytes.min(config.maximum_frame_bytes),
    )
    .with_zero_byte_operations_per_frame(zero_byte_operations_per_frame)
    .with_preparation_time(preparation_time)
}

/// Doubles a reduced operation cap without exceeding its configured maximum.
fn geometric_cap_recovery(current: usize, configured_maximum: usize) -> usize {
    if current == 0 || current >= configured_maximum {
        return configured_maximum;
    }
    current
        .saturating_mul(2)
        .max(current.saturating_add(1))
        .min(configured_maximum)
}

/// Converts elapsed time to bounded permits while retaining fractional progress.
fn accrue_tokens(
    rate_per_second: u128,
    elapsed: Duration,
    numerator_remainder: u128,
    accrued: u128,
    ceiling: u128,
) -> (u128, u128) {
    let Some(numerator) = rate_per_second
        .checked_mul(elapsed.as_nanos())
        .and_then(|value| value.checked_add(numerator_remainder))
    else {
        return (ceiling, 0);
    };
    let earned = numerator / NANOS_PER_SECOND;
    let remainder = numerator % NANOS_PER_SECOND;
    let total = accrued.checked_add(earned).unwrap_or(ceiling).min(ceiling);
    (total, if total == ceiling { 0 } else { remainder })
}

#[cfg(test)]
#[path = "publication/pressure_tests.rs"]
mod pressure_tests;

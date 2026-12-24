use std::io::Write;
use std::time::Instant;

use bevy::{
    log::{debug, error, info},
    prelude::{Transform, Vec3},
};
use chunk_pipeline::ViewCohortStatus;
use render_scene::{
    ChunkRenderQueue, PresentedFrameAck, PresentedFrameGate, RenderViewCohort,
    TargetRenderExpectation,
};

use crate::world_observation::WorldReadyObservation;
use client_presentation::camera;
use diagnostics::metrics::{DiagnosticQuadTracker, MetricsCollector};
use {
    super::{
        AcceptanceRun,
        mutation::{MutationTracker, world_ready_markers},
    },
    diagnostics::EVIDENCE_REQUESTED_RADIUS_CHUNKS,
};

pub const WORLD_READY_QUIET_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);
const WORLD_READY_DIAGNOSTIC_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);

impl AcceptanceRun {
    pub fn revoke_world_ready_if_cohort_changed(
        &mut self,
        current: Option<ViewCohortStatus>,
    ) -> bool {
        let Some((frozen, current)) = self.mutation_cohort.zip(current) else {
            return false;
        };
        if !self.world_ready
            || frozen.target != current.target
            || frozen.publisher_epoch != current.publisher_epoch
            || (current.is_exact()
                && frozen.expected == current.expected
                && frozen.required_hash == current.required_hash)
        {
            return false;
        }
        self.world_ready = false;
        self.deadline = None;
        self.mutation_cohort = None;
        self.world_ready_settler = WorldReadySettler::default();
        self.mutation = self.mutation_coordinate().map(MutationTracker::new);
        true
    }
}

#[must_use]
pub fn authoritative_received_radius(received_radius_chunks: Option<i32>) -> Option<i32> {
    let received = received_radius_chunks?;
    (received > 0 && received <= EVIDENCE_REQUESTED_RADIUS_CHUNKS).then_some(received)
}

#[must_use]
pub fn mutation_look_target(coordinate: Option<[i32; 3]>) -> Option<Vec3> {
    coordinate.map(|coordinate| {
        Vec3::new(
            coordinate[0] as f32 + 0.5,
            coordinate[1] as f32 + 0.5,
            coordinate[2] as f32 + 0.5,
        )
    })
}

pub fn orient_mutation_camera(transform: &mut Transform, coordinate: Option<[i32; 3]>) -> bool {
    let Some(target) = mutation_look_target(coordinate) else {
        return false;
    };
    transform.rotation = camera::look_at_target(transform.translation, target);
    true
}
pub fn orient_acceptance_camera(
    auto_fly: &mut camera::AutoFly,
    transform: &mut Transform,
    coordinate: Option<[i32; 3]>,
) -> bool {
    if !auto_fly.controls_acceptance_camera() {
        return false;
    }
    if let Some(target) = mutation_look_target(coordinate) {
        auto_fly.set_look_target(target);
    }
    orient_mutation_camera(transform, coordinate)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WorldReadyWork {
    pub network_events: usize,
    pub readiness_events: usize,
    pub network_commands: usize,
    pub admitted_world_events: usize,
    pub queued_decode_jobs: usize,
    pub in_flight_decode_jobs: usize,
    pub completed_decode_results: usize,
    pub pending_light_jobs: usize,
    pub in_flight_light_jobs: usize,
    pub terminal_light_failures: usize,
    pub pending_mesh_jobs: usize,
    pub in_flight_mesh_jobs: usize,
    pub pending_mesh_changes: usize,
    pub outbound_requests: usize,
    pub outstanding_sub_chunks: usize,
    pub pending_retry_requests: usize,
    pub render_queue_items: usize,
    pub pending_gpu_acknowledgements: usize,
    pub unacknowledged_meshes: usize,
}

impl WorldReadyWork {
    fn without_transport_depth(self) -> Self {
        Self {
            network_events: 0,
            ..self
        }
    }

    fn without_ingress_depth(self) -> Self {
        Self {
            readiness_events: 0,
            ..self.without_transport_depth()
        }
    }

    pub fn is_empty_after_ingress_fence(self) -> bool {
        self.without_ingress_depth() == Self::default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorldReadySnapshot {
    pub mutation_coordinate: Option<[i32; 3]>,
    pub received_radius_chunks: Option<i32>,
    pub publisher_radius_chunks: Option<i32>,
    pub cohort: Option<ViewCohortStatus>,
    pub rendered_sub_chunks: usize,
    pub resident_sub_chunks: usize,
    pub visible_sub_chunks: usize,
    pub mutation_target_rendered: bool,
    pub mutation_target_visible: bool,
    pub mutation_target_clean: bool,
    pub work: WorldReadyWork,
    pub readiness_produced: u64,
    pub readiness_consumed: u64,
}

impl WorldReadySnapshot {
    fn same_readiness_state(self, other: Self) -> bool {
        Self {
            readiness_produced: 0,
            readiness_consumed: 0,
            work: self.work.without_ingress_depth(),
            ..self
        } == Self {
            readiness_produced: 0,
            readiness_consumed: 0,
            work: other.work.without_ingress_depth(),
            ..other
        }
    }
}

#[derive(Debug, Default)]
pub struct WorldReadySettler {
    pub candidate: Option<(WorldReadySnapshot, Instant)>,
    pub ingress_fence: Option<u64>,
    pub presentation: Option<WorldReadyPresentationCandidate>,
    pub next_view_generation: u64,
    pub last_diagnostic_at: Option<Instant>,
}

#[derive(Debug, Clone)]
pub struct WorldReadyPresentationCandidate {
    pub snapshot: WorldReadySnapshot,
    pub expectation: TargetRenderExpectation,
    pub first_frame: Option<PresentedFrameAck>,
    pub stable: bool,
}

impl WorldReadySettler {
    fn ingress_fence_satisfied(&mut self, snapshot: WorldReadySnapshot) -> bool {
        let fence = *self
            .ingress_fence
            .get_or_insert(snapshot.readiness_produced);
        snapshot.readiness_consumed >= fence
    }

    pub fn reconcile_presentation(
        &mut self,
        snapshot: WorldReadySnapshot,
        mut proposed: TargetRenderExpectation,
        now: Instant,
    ) -> Option<TargetRenderExpectation> {
        if world_ready_markers(snapshot).is_none() || proposed.manifest.is_empty() {
            self.ingress_fence = None;
            self.presentation = None;
            return None;
        }
        if !self.ingress_fence_satisfied(snapshot) {
            self.presentation = None;
            return None;
        }
        if let Some(candidate) = &self.presentation
            && candidate.snapshot.same_readiness_state(snapshot)
            && candidate.expectation.cohort == proposed.cohort
            && candidate.expectation.source_cohort == proposed.source_cohort
            && candidate.expectation.target_columns == proposed.target_columns
            && candidate.expectation.target_keys == proposed.target_keys
            && candidate.expectation.manifest == proposed.manifest
        {
            return Some(candidate.expectation.clone());
        }
        self.next_view_generation = self.next_view_generation.wrapping_add(1).max(1);
        proposed.view_generation = self.next_view_generation;
        proposed.render_ready_at = now;
        self.presentation = Some(WorldReadyPresentationCandidate {
            snapshot,
            expectation: proposed.clone(),
            first_frame: None,
            stable: false,
        });
        Some(proposed)
    }

    pub fn observe_presented_frame(&mut self, acknowledgement: PresentedFrameAck) -> bool {
        let Some(candidate) = &mut self.presentation else {
            return false;
        };
        if !presented_ack_matches(&candidate.expectation, &acknowledgement) {
            debug!(
                cohort_match = acknowledgement.cohort == candidate.expectation.cohort,
                expected_view_generation = candidate.expectation.view_generation,
                acknowledged_view_generation = acknowledgement.view_generation,
                render_ready_match =
                    acknowledgement.render_ready_at == candidate.expectation.render_ready_at,
                expected_manifest_len = candidate.expectation.manifest.len(),
                acknowledged_manifest_len = acknowledgement.allocation_manifest.len(),
                manifest_match =
                    acknowledgement.allocation_manifest == candidate.expectation.manifest,
                visible_manifest_len = acknowledgement.visible_allocation_manifest.len(),
                drawn_manifest_len = acknowledgement.drawn_manifest.len(),
                visible_drawn_match =
                    acknowledgement.visible_allocation_manifest == acknowledgement.drawn_manifest,
                exact = acknowledgement.is_exact(),
                frame_sequence = acknowledgement.frame_sequence,
                missing_target_instances = acknowledgement.missing_target_instances,
                unexpected_target_instances = acknowledgement.unexpected_target_instances,
                source_instances = acknowledgement.source_instances,
                foreign_instances = acknowledgement.foreign_instances,
                stale_generation_instances = acknowledgement.stale_generation_instances,
                orphan_allocations = acknowledgement.orphan_allocations,
                "world-ready presented frame rejected"
            );
            candidate.first_frame = None;
            candidate.stable = false;
            return false;
        }
        let first = candidate.first_frame.take();
        candidate.stable = first
            .as_ref()
            .is_some_and(|first| first.forms_stable_exact_pair_with(&acknowledgement));
        debug!(
            frame_sequence = acknowledgement.frame_sequence,
            previous_frame_sequence = first.as_ref().map(|frame| frame.frame_sequence),
            transparent_sort_generation = acknowledgement.transparent_sort_generation,
            stable = candidate.stable,
            "world-ready presented frame observed"
        );
        candidate.first_frame = Some(acknowledgement);
        candidate.stable
    }

    pub fn has_stable_presentation(&self, snapshot: WorldReadySnapshot) -> bool {
        self.presentation.as_ref().is_some_and(|candidate| {
            candidate.snapshot.same_readiness_state(snapshot) && candidate.stable
        })
    }

    pub fn pending_diagnostic_due(&mut self, now: Instant) -> bool {
        if self.last_diagnostic_at.is_some_and(|last| {
            now.saturating_duration_since(last) < WORLD_READY_DIAGNOSTIC_INTERVAL
        }) {
            return false;
        }
        self.last_diagnostic_at = Some(now);
        true
    }

    pub fn observe(&mut self, snapshot: WorldReadySnapshot, now: Instant) -> Option<[String; 2]> {
        let markers = world_ready_markers(snapshot);
        if markers.is_none() {
            self.ingress_fence = None;
            self.candidate = None;
            return None;
        }
        if !self.ingress_fence_satisfied(snapshot) {
            self.candidate = None;
            return None;
        }
        match self.candidate {
            Some((stable, since)) if stable.same_readiness_state(snapshot) => {
                (now.saturating_duration_since(since) >= WORLD_READY_QUIET_INTERVAL)
                    .then_some(markers.expect("settled snapshots have markers"))
            }
            _ => {
                self.candidate = Some((snapshot, now));
                None
            }
        }
    }
}

/// Requires a complete frame drawn from the expected manifest, with ordered timestamps.
fn presented_ack_matches(
    expectation: &TargetRenderExpectation,
    acknowledgement: &PresentedFrameAck,
) -> bool {
    acknowledgement.cohort == expectation.cohort
        && acknowledgement.view_generation == expectation.view_generation
        && acknowledgement.render_ready_at == expectation.render_ready_at
        && acknowledgement.allocation_manifest == expectation.manifest
        && acknowledgement.is_exact()
        && acknowledgement
            .present_returned_at
            .checked_duration_since(acknowledgement.render_ready_at)
            .is_some()
        && acknowledgement
            .gpu_completed_at
            .checked_duration_since(acknowledgement.present_returned_at)
            .is_some()
}

/// Advances evidence from one frame's observations, calling `begin_timed_session` once settled.
#[allow(clippy::too_many_arguments)]
pub fn observe_world_ready(
    observation: WorldReadyObservation,
    begin_timed_session: impl FnOnce(),
    diagnostic_quads: &DiagnosticQuadTracker,
    render_queue: &ChunkRenderQueue,
    presented_frames: &PresentedFrameGate,
    acceptance: &mut AcceptanceRun,
    auto_fly: &mut camera::AutoFly,
    metrics: &mut MetricsCollector,
    camera: Option<&mut Transform>,
) {
    let WorldReadyObservation {
        stats,
        missing_mapping_count,
        work,
        committed_cohort,
        required_columns,
        rendered_sub_chunks,
        visible_sub_chunks,
        mutation_target_rendered,
        mutation_target_visible,
        mutation_target_clean,
        readiness_produced,
        readiness_consumed,
    } = observation;
    if acceptance.revoke_world_ready_if_cohort_changed(committed_cohort) {
        presented_frames.clear();
        return;
    }
    if acceptance.world_ready {
        return;
    }
    let mutation_coordinate = acceptance.mutation_coordinate();
    if let Some(transform) = camera {
        orient_acceptance_camera(auto_fly, transform, mutation_coordinate);
    }
    let snapshot = WorldReadySnapshot {
        mutation_coordinate,
        received_radius_chunks: stats.received_radius_chunks,
        publisher_radius_chunks: stats.publisher_radius_chunks,
        cohort: committed_cohort,
        rendered_sub_chunks,
        resident_sub_chunks: stats.resident_sub_chunks,
        visible_sub_chunks,
        mutation_target_rendered,
        mutation_target_visible,
        mutation_target_clean,
        work,
        readiness_produced,
        readiness_consumed,
    };
    let ready_at = Instant::now();
    if acceptance
        .world_ready_settler
        .pending_diagnostic_due(ready_at)
    {
        info!(?snapshot, "world-ready gate status");
    }
    let proposed = snapshot.cohort.and_then(|status| {
        render_queue.freeze_target_expectation_for_columns(
            RenderViewCohort::new(
                status.target.dimension,
                status.target.center,
                status.target.radius,
            ),
            None,
            required_columns.iter().copied(),
            0,
            ready_at,
        )
    });
    let expectation = proposed.and_then(|proposed| {
        acceptance
            .world_ready_settler
            .reconcile_presentation(snapshot, proposed, ready_at)
    });
    if expectation.is_some() {
        auto_fly.pause_for_stable_presentation();
    }
    if let Some(expectation) = expectation {
        presented_frames.set_expectation(expectation);
    } else {
        presented_frames.clear();
    }
    for acknowledgement in presented_frames.drain() {
        let _ = acceptance
            .world_ready_settler
            .observe_presented_frame(acknowledgement);
    }
    let Some(markers) = acceptance.world_ready_settler.observe(snapshot, ready_at) else {
        return;
    };
    if !acceptance
        .world_ready_settler
        .has_stable_presentation(snapshot)
    {
        return;
    }
    presented_frames.clear();
    metrics.record_asset_counters(missing_mapping_count, diagnostic_quads.total());
    metrics.record_diagnostic_attribution(diagnostic_quads.snapshot());
    let asset_marker = metrics
        .asset_metrics()
        .world_ready_marker(snapshot.resident_sub_chunks, snapshot.visible_sub_chunks);
    let mut stdout = diagnostics::console::stdout();
    for marker in markers {
        let _ = writeln!(stdout, "{marker}");
    }
    let _ = writeln!(stdout, "{asset_marker}");
    let _ = stdout.flush();
    begin_timed_session();
    metrics.begin_timed_session(ready_at);
    let Some(cohort) = snapshot.cohort else {
        error!("world-ready markers emitted without an exact raw publisher cohort");
        return;
    };
    if !acceptance.bind_mutation_cohort(cohort) {
        error!("world-ready markers emitted with an inexact raw publisher cohort");
        return;
    }
    acceptance.begin_world_ready(ready_at);
    auto_fly.resume_after_stable_presentation();
}

use crate::chunk::*;
use render_scene::{
    PresentedFrameGate, TargetRenderExpectation, TransparentSortMetrics, VisibilityDiagnostics,
};
use std::sync::{
    MutexGuard,
    atomic::{AtomicBool, Ordering},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::chunk) struct FrameInstanceIdentity {
    pub(in crate::chunk) entity: Entity,
    pub(in crate::chunk) key: SubChunkKey,
    pub(in crate::chunk) generation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::chunk) struct FrameAllocationIdentity {
    pub(in crate::chunk) entity: Entity,
    pub(in crate::chunk) key: SubChunkKey,
    pub(in crate::chunk) generation: u64,
}

pub(in crate::chunk) trait IntoFrameAllocationEvidence {
    fn into_evidence(self) -> (FrameAllocationIdentity, ChunkStreamMask);
}

impl IntoFrameAllocationEvidence for FrameAllocationIdentity {
    fn into_evidence(self) -> (FrameAllocationIdentity, ChunkStreamMask) {
        (self, ChunkStreamMask::CUBE)
    }
}

impl IntoFrameAllocationEvidence for (FrameAllocationIdentity, ChunkStreamMask) {
    fn into_evidence(self) -> (FrameAllocationIdentity, ChunkStreamMask) {
        self
    }
}

pub(in crate::chunk) struct FrameProbe {
    pub(in crate::chunk) expectation: TargetRenderExpectation,
    pub(in crate::chunk) frame_sequence: u64,
    pub(in crate::chunk) eligible: HashMap<Entity, (FrameAllocationIdentity, ChunkStreamMask)>,
    pub(in crate::chunk) expected_streams: BTreeMap<(SubChunkKey, u64), ChunkStreamMask>,
    pub(in crate::chunk) allocation_manifest: BTreeSet<(SubChunkKey, u64)>,
    pub(in crate::chunk) visible_allocation_manifest: Mutex<BTreeSet<(SubChunkKey, u64)>>,
    pub(in crate::chunk) target_allocation_count: usize,
    pub(in crate::chunk) duplicate_target_instances: usize,
    pub(in crate::chunk) drawn: Mutex<BTreeMap<(SubChunkKey, u64), ChunkStreamMask>>,
    pub(in crate::chunk) drawn_transparent_generation: Mutex<Option<ViewSortGeneration>>,
    pub(in crate::chunk) source_instances: usize,
    pub(in crate::chunk) foreign_instances: usize,
    pub(in crate::chunk) stale_generation_instances: usize,
    pub(in crate::chunk) orphan_allocations: usize,
}

impl FrameProbe {
    pub(in crate::chunk) fn begin(
        expectation: TargetRenderExpectation,
        instances: impl IntoIterator<Item = FrameInstanceIdentity>,
        allocations: impl IntoIterator<Item = impl IntoFrameAllocationEvidence>,
    ) -> Self {
        let target_columns = expectation
            .target_columns
            .as_ref()
            .map(|columns| columns.iter().copied().collect::<BTreeSet<_>>());
        let is_target = |key: SubChunkKey| {
            target_columns.as_ref().map_or_else(
                || expectation.cohort.contains(key),
                |target_columns| target_columns.contains(&key.chunk()),
            )
        };
        let expected = expectation
            .manifest
            .iter()
            .copied()
            .collect::<BTreeMap<_, _>>();
        let instances = instances
            .into_iter()
            .map(|instance| (instance.entity, instance))
            .collect::<HashMap<_, _>>();
        let source_instances = instances
            .values()
            .filter(|instance| {
                expectation
                    .source_cohort
                    .is_some_and(|source| source.contains(instance.key))
            })
            .count();
        let foreign_instances = instances
            .values()
            .filter(|instance| {
                !is_target(instance.key)
                    && expectation
                        .source_cohort
                        .is_none_or(|source| !source.contains(instance.key))
            })
            .count();
        let target_instance_count = instances
            .values()
            .filter(|instance| is_target(instance.key))
            .count();
        let unique_target_instance_keys = instances
            .values()
            .filter(|instance| is_target(instance.key))
            .map(|instance| instance.key)
            .collect::<BTreeSet<_>>()
            .len();
        let duplicate_target_instances =
            target_instance_count.saturating_sub(unique_target_instance_keys);
        let mut stale_entities = instances
            .values()
            .filter_map(|instance| {
                expected
                    .get(&instance.key)
                    .is_some_and(|generation| *generation != instance.generation)
                    .then_some(instance.entity)
            })
            .collect::<BTreeSet<_>>();
        let mut eligible = HashMap::new();
        let mut expected_streams_by_identity = BTreeMap::new();
        let mut allocation_manifest = BTreeSet::new();
        let mut target_allocation_count = 0;
        let mut orphan_allocations = 0;
        for allocation in allocations {
            let (allocation, expected_streams) = allocation.into_evidence();
            let Some(instance) = instances.get(&allocation.entity) else {
                orphan_allocations += 1;
                continue;
            };
            if instance.key != allocation.key || instance.generation != allocation.generation {
                stale_entities.insert(allocation.entity);
                continue;
            }
            if is_target(allocation.key) {
                target_allocation_count += 1;
                allocation_manifest.insert((allocation.key, allocation.generation));
            }
            let identity = (allocation.key, allocation.generation);
            let mask = expected_streams_by_identity.entry(identity).or_default();
            *mask = *mask | expected_streams;
            eligible.insert(allocation.entity, (allocation, expected_streams));
        }
        Self {
            expectation,
            frame_sequence: 0,
            eligible,
            expected_streams: expected_streams_by_identity,
            allocation_manifest,
            visible_allocation_manifest: Mutex::new(BTreeSet::new()),
            target_allocation_count,
            duplicate_target_instances,
            drawn: Mutex::new(BTreeMap::new()),
            drawn_transparent_generation: Mutex::new(None),
            source_instances,
            foreign_instances,
            stale_generation_instances: stale_entities.len(),
            orphan_allocations,
        }
    }

    pub(in crate::chunk) fn record_direct_draw(
        &self,
        entity: Entity,
        allocation: FrameAllocationIdentity,
    ) -> bool {
        self.record_direct_streams(entity, allocation, ChunkStreamMask::CUBE)
    }

    pub(in crate::chunk) fn record_visible(
        &self,
        entity: Entity,
        allocation: FrameAllocationIdentity,
    ) -> bool {
        let Some(&(eligible, _)) = self.eligible.get(&entity) else {
            return false;
        };
        if eligible != allocation {
            return false;
        }
        let identity = (allocation.key, allocation.generation);
        if self.allocation_manifest.contains(&identity) {
            self.visible_allocation_manifest
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .insert(identity);
        }
        true
    }

    pub(in crate::chunk) fn record_direct_streams(
        &self,
        entity: Entity,
        allocation: FrameAllocationIdentity,
        streams: ChunkStreamMask,
    ) -> bool {
        let Some(&(eligible, _expected_streams)) = self.eligible.get(&entity) else {
            return false;
        };
        if eligible != allocation {
            return false;
        }
        let identity = (allocation.key, allocation.generation);
        if self.allocation_manifest.contains(&identity) {
            let mut drawn = self
                .drawn
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let mask = drawn.entry(identity).or_default();
            *mask = *mask | streams;
        }
        true
    }

    pub(in crate::chunk) fn record_mdi_draws(
        &self,
        draws: impl IntoIterator<Item = (Entity, FrameAllocationIdentity)>,
    ) -> usize {
        draws
            .into_iter()
            .filter(|(entity, allocation)| self.record_direct_draw(*entity, *allocation))
            .count()
    }

    pub(in crate::chunk) fn record_mdi_streams(
        &self,
        draws: impl IntoIterator<Item = (Entity, FrameAllocationIdentity)>,
        streams: ChunkStreamMask,
    ) -> usize {
        draws
            .into_iter()
            .filter(|(entity, allocation)| {
                self.record_direct_streams(*entity, *allocation, streams)
            })
            .count()
    }

    pub(in crate::chunk) fn record_transparent_draw(
        &self,
        generation: ViewSortGeneration,
        draws: impl IntoIterator<Item = (Entity, FrameAllocationIdentity)>,
    ) -> usize {
        let draws = draws.into_iter().collect::<Vec<_>>();
        let encoded = !draws.is_empty();
        let count = draws
            .into_iter()
            .filter(|(entity, allocation)| {
                self.record_direct_streams(*entity, *allocation, ChunkStreamMask::LIQUID)
            })
            .count();
        if encoded {
            *self
                .drawn_transparent_generation
                .lock()
                .unwrap_or_else(|poison| poison.into_inner()) = Some(generation);
        }
        count
    }

    pub(in crate::chunk) fn complete(self) -> CompletedFrameProbe {
        let transparent_sort_generation = self
            .drawn_transparent_generation
            .into_inner()
            .unwrap_or_else(|poison| poison.into_inner())
            .map_or(0, ViewSortGeneration::get);
        let expected = self
            .expectation
            .manifest
            .iter()
            .copied()
            .collect::<BTreeSet<_>>();
        let visible_allocation_manifest = self
            .visible_allocation_manifest
            .into_inner()
            .unwrap_or_else(|poison| poison.into_inner());
        let drawn_streams = self
            .drawn
            .into_inner()
            .unwrap_or_else(|poison| poison.into_inner());
        let drawn = drawn_streams
            .into_iter()
            .filter_map(|(identity, drawn)| {
                let expected = self.expected_streams.get(&identity).copied()?;
                drawn.contains(expected).then_some(identity)
            })
            .collect::<BTreeSet<_>>();
        let matched_target_instances = expected.intersection(&self.allocation_manifest).count();
        let missing_target_instances = expected.len().saturating_sub(matched_target_instances);
        let unexpected_target_instances = self
            .target_allocation_count
            .saturating_sub(matched_target_instances)
            .max(self.duplicate_target_instances);
        CompletedFrameProbe {
            expectation: self.expectation,
            frame_sequence: self.frame_sequence,
            allocation_manifest: Arc::from(
                self.allocation_manifest.into_iter().collect::<Vec<_>>(),
            ),
            visible_allocation_manifest: Arc::from(
                visible_allocation_manifest.into_iter().collect::<Vec<_>>(),
            ),
            drawn_manifest: Arc::from(drawn.into_iter().collect::<Vec<_>>()),
            missing_target_instances,
            unexpected_target_instances,
            source_instances: self.source_instances,
            foreign_instances: self.foreign_instances,
            stale_generation_instances: self.stale_generation_instances,
            orphan_allocations: self.orphan_allocations,
            transparent_sort_generation,
        }
    }
}

#[derive(Default)]
pub(in crate::chunk) struct ActiveFrameProbeState {
    pub(in crate::chunk) current: Option<FrameProbe>,
    pub(in crate::chunk) next_frame_sequence: u64,
}

#[derive(Resource, Default)]
pub(in crate::chunk) struct ActiveFrameProbe {
    state: Mutex<ActiveFrameProbeState>,
    /// Mirrors `state.current.is_some()` so inactive passes never take the lock.
    active: AtomicBool,
}

/// One lock held across a pass; inactive probes are never locked and accept everything.
pub(in crate::chunk) struct FrameProbeScope<'a>(Option<MutexGuard<'a, ActiveFrameProbeState>>);

impl FrameProbeScope<'_> {
    fn current(&self) -> Option<&FrameProbe> {
        self.0.as_ref().and_then(|state| state.current.as_ref())
    }

    pub(in crate::chunk) fn accepts(
        &self,
        entity: Entity,
        allocation: FrameAllocationIdentity,
    ) -> bool {
        self.current().is_none_or(|probe| {
            probe
                .eligible
                .get(&entity)
                .is_some_and(|(eligible, _)| *eligible == allocation)
        })
    }

    pub(in crate::chunk) fn record_visible(
        &self,
        entity: Entity,
        allocation: FrameAllocationIdentity,
    ) -> bool {
        self.current()
            .is_none_or(|probe| probe.record_visible(entity, allocation))
    }
}

impl ActiveFrameProbe {
    fn lock(&self) -> MutexGuard<'_, ActiveFrameProbeState> {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    pub(in crate::chunk) fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    /// Callers must not call other probe methods on this thread while the scope lives.
    pub(in crate::chunk) fn scope(&self) -> FrameProbeScope<'_> {
        FrameProbeScope(self.is_active().then(|| self.lock()))
    }

    pub(in crate::chunk) fn begin(&self, mut probe: FrameProbe) {
        let mut state = self.lock();
        state.next_frame_sequence = state.next_frame_sequence.wrapping_add(1).max(1);
        probe.frame_sequence = state.next_frame_sequence;
        state.current = Some(probe);
        self.active.store(true, Ordering::Release);
    }

    pub(in crate::chunk) fn clear(&self) {
        let mut state = self.lock();
        state.current = None;
        self.active.store(false, Ordering::Release);
    }

    pub(in crate::chunk) fn accepts(
        &self,
        entity: Entity,
        allocation: FrameAllocationIdentity,
    ) -> bool {
        self.scope().accepts(entity, allocation)
    }

    #[cfg(test)]
    pub(in crate::chunk) fn record_visible(
        &self,
        entity: Entity,
        allocation: FrameAllocationIdentity,
    ) -> bool {
        self.scope().record_visible(entity, allocation)
    }

    pub(in crate::chunk) fn record_direct_draw(
        &self,
        entity: Entity,
        allocation: FrameAllocationIdentity,
    ) -> bool {
        self.scope()
            .current()
            .is_none_or(|probe| probe.record_direct_draw(entity, allocation))
    }

    pub(in crate::chunk) fn record_direct_streams(
        &self,
        entity: Entity,
        allocation: FrameAllocationIdentity,
        streams: ChunkStreamMask,
    ) -> bool {
        self.scope()
            .current()
            .is_none_or(|probe| probe.record_direct_streams(entity, allocation, streams))
    }

    pub(in crate::chunk) fn record_mdi_draws(
        &self,
        draws: impl IntoIterator<Item = (Entity, FrameAllocationIdentity)>,
    ) -> usize {
        let scope = self.scope();
        match scope.current() {
            Some(probe) => probe.record_mdi_draws(draws),
            None => draws.into_iter().count(),
        }
    }

    pub(in crate::chunk) fn record_mdi_streams(
        &self,
        draws: impl IntoIterator<Item = (Entity, FrameAllocationIdentity)>,
        streams: ChunkStreamMask,
    ) -> usize {
        let scope = self.scope();
        match scope.current() {
            Some(probe) => probe.record_mdi_streams(draws, streams),
            None => draws.into_iter().count(),
        }
    }

    /// Builds draw evidence only while a probe is active; ordinary drawing pays no scan.
    pub(in crate::chunk) fn record_transparent_draw<I>(
        &self,
        generation: ViewSortGeneration,
        draws: impl FnOnce() -> I,
    ) -> usize
    where
        I: IntoIterator<Item = (Entity, FrameAllocationIdentity)>,
    {
        let scope = self.scope();
        match scope.current() {
            Some(probe) => probe.record_transparent_draw(generation, draws()),
            None => 0,
        }
    }

    pub(in crate::chunk) fn take_completed(&self) -> Option<CompletedFrameProbe> {
        let mut state = self.lock();
        self.active.store(false, Ordering::Release);
        state.current.take().map(FrameProbe::complete)
    }
}

#[allow(clippy::too_many_arguments)]
pub(in crate::chunk) fn submit_presented_frame_probe(
    completion: crate::device_poll::FrameCompletion,
    frame_probe: Res<ActiveFrameProbe>,
    presented_frame_gate: Res<PresentedFrameGate>,
    transparent_metrics: Res<TransparentSortMetrics>,
    transparent_fence: Res<TransparentPresentationFence>,
    transparent_runtime: Res<TransparentSortRuntime>,
    mut arena: ResMut<ChunkGpuArena>,
    retirement_fence: Res<TransparentRetirementFence>,
    visibility_probe: Res<ActiveVisibilityFrameProbe>,
    visibility_completion_fence: Res<VisibilityCompletionFence>,
    visibility_diagnostics: Res<VisibilityDiagnostics>,
) {
    let visibility_snapshot = visibility_probe.take_completed().and_then(|snapshot| {
        visibility_completion_fence
            .try_reserve()
            .then_some(snapshot)
    });
    let completed_probe = frame_probe.take_completed().and_then(|probe| {
        presented_frame_gate
            .try_reserve_callback(&probe.expectation)
            .then_some(probe)
    });
    let transparent_snapshot = transparent_metrics.snapshot();
    let transparent_generation = (transparent_snapshot.encoded_generation != 0
        && transparent_snapshot.encoded_generation == transparent_snapshot.committed_generation
        && transparent_snapshot.encoded_generation != transparent_snapshot.presented_generation
        && transparent_fence.try_reserve(transparent_snapshot.encoded_generation))
    .then_some(transparent_snapshot.encoded_generation);
    let retirement_epoch =
        arm_transparent_retirements(&mut arena, &transparent_runtime.state, &retirement_fence);
    if completed_probe.is_none()
        && transparent_generation.is_none()
        && retirement_epoch.is_none()
        && visibility_snapshot.is_none()
    {
        return;
    }
    let present_returned_at = Instant::now();
    let callback_gate = presented_frame_gate.clone();
    let callback_metrics = transparent_metrics.clone();
    let callback_transparent_fence = transparent_fence.clone();
    let callback_retirement_fence = retirement_fence.clone();
    let callback_visibility_diagnostics = visibility_diagnostics.clone();
    let callback_visibility_completion_fence = visibility_completion_fence.clone();
    completion.on_frame_complete(move || {
        #[cfg(feature = "tracy")]
        let _span = bevy::log::info_span!(
            "terrain.completion_callback",
            transparent_generation,
            retirement_epoch,
        )
        .entered();
        if let Some(snapshot) = visibility_snapshot {
            callback_visibility_diagnostics.publish(snapshot.gpu_completed());
            callback_visibility_completion_fence.complete();
        }
        if let Some(completed_probe) = completed_probe {
            callback_gate.publish_reserved_probe(
                completed_probe,
                present_returned_at,
                Instant::now(),
            );
        }
        if let Some(generation) = transparent_generation
            && callback_transparent_fence.complete(generation)
        {
            record_gpu_completed_transparent_generation(&callback_metrics, generation);
        }
        if let Some(epoch) = retirement_epoch {
            callback_retirement_fence.complete(epoch);
        }
    });
}

#[cfg(test)]
#[path = "frame_probe_wrapper_tests.rs"]
mod wrapper_tests;

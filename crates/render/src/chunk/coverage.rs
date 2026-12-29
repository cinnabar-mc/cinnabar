//! Publishes near admission and the far mask before any terrain draw lists are built.

use super::*;
use bevy::platform::{collections::HashSet as FastHashSet, hash::FixedHasher};
use far_terrain::{ColumnPos, NearMask, TerrainHandoffs, TerrainPublication};
use render_scene::FarTerrainScene;
use world::ChunkKey;

#[cfg(test)]
mod tests;

#[derive(Resource, Default)]
pub(crate) struct TerrainCoverage {
    pub(crate) state: TerrainPublication,
    handoffs: TerrainHandoffs,
    world: Option<render_scene::FarTerrainResidency>,
    source: Option<render_scene::terrain_publication::TerrainPublications>,
    source_revision: Option<u64>,
    enabled: bool,
    mask: Option<Arc<NearMask>>,
    applied_target: Option<Arc<far_terrain::TerrainTarget>>,
    far_revision: u64,
    /// Every column must be decided again, not only the `changed` ones.
    dirty: bool,
    /// Columns whose allocations or empty receipts changed since the last publication.
    changed: FastHashSet<ChunkKey>,
    /// The last publication decided every column for `applied_target`.
    decided: bool,
    /// Set by a publication against a far target, which may hide allocations; cleared by
    /// the first walk without one, which admits them all again.
    hiding: bool,
}

impl TerrainCoverage {
    /// Decides every column again, as when the whole arena is replaced.
    pub(crate) fn invalidate(&mut self) {
        self.dirty = true;
    }

    /// Decides one column again after an allocation it draws was added, replaced or withdrawn.
    pub(crate) fn invalidate_column(&mut self, column: ChunkKey) {
        self.changed.insert(column);
    }

    /// Invalidates empty proofs only after full geometry has actually published on the GPU.
    pub(crate) fn publish_full(&mut self, key: SubChunkKey, generation: u64) {
        if let Some(source) = &self.source {
            source.record(key, generation, false);
        }
        self.invalidate_column(key.chunk());
    }

    /// Adds the columns `target` or a far change can decide differently from the last publication:
    /// every known one after a reset, else only those the change reaches.
    fn extend_undecided(
        &self,
        columns: &mut FastHashSet<ChunkKey>,
        arena: &ChunkGpuArena,
        target: &far_terrain::TerrainTarget,
        far_revision: u64,
    ) {
        match self.applied_target.as_deref() {
            Some(applied) if self.decided && !self.dirty => {
                columns.extend(self.state.retargeted(applied, target));
                if self.far_revision != far_revision {
                    columns.extend(self.state.far_decided());
                }
            }
            _ => {
                columns.extend(arena.allocations.columns());
                columns.extend(target.near.keys().copied());
                columns.extend(self.state.near_columns());
                columns.extend(self.state.far_columns());
            }
        }
    }

    /// The mask uploaded by the same publication that admitted allocation components.
    #[cfg(feature = "publication-test-support")]
    pub(crate) fn mask(&self) -> Option<&NearMask> {
        self.mask.as_deref()
    }
}

/// Starts a separate publication epoch before this world's GPU completions are accepted.
pub(super) fn begin_terrain_coverage(
    scene: Option<Res<FarTerrainScene>>,
    mut coverage: ResMut<TerrainCoverage>,
    arena: Res<ChunkGpuArena>,
    gpu: Option<ResMut<crate::far_terrain::FarTerrainGpu>>,
) {
    let enabled = scene.as_ref().filter(|scene| scene.target.is_some());
    let source = scene.as_ref().and_then(|scene| scene.publications.as_ref());
    let same_world = match (source, coverage.source.as_ref()) {
        (Some(source), Some(previous)) => source.same_source(previous),
        (None, None) => match (enabled, coverage.world.as_ref()) {
            (Some(scene), Some(world)) => world.same_world(&scene.residency),
            (None, None) => true,
            _ => false,
        },
        _ => false,
    };
    if !same_world {
        coverage.state = TerrainPublication::default();
        coverage.source = source.cloned();
        coverage.source_revision = None;
    }
    if !same_world || coverage.enabled != enabled.is_some() {
        coverage.state.reset_draws();
        coverage.handoffs.clear();
        coverage.mask = None;
        coverage.applied_target = None;
        coverage.dirty = true;
    }
    coverage.enabled = enabled.is_some();
    coverage.world = enabled.map(|scene| scene.residency.clone());
    if let Some(mut gpu) = gpu {
        let protecting = coverage.state.far_columns().next().is_some();
        gpu.protect_coverage(
            arena
                .allocations
                .columns()
                .take(if protecting { usize::MAX } else { 0 })
                .filter(|column| {
                    enabled.is_some_and(|scene| {
                        scene
                            .target
                            .as_ref()
                            .is_some_and(|target| target.contains(*column))
                    }) && (!coverage.state.draws_near(*column)
                        || coverage.handoffs.contains(*column))
                })
                .chain(coverage.state.far_columns().filter(|column| {
                    enabled.is_some_and(|scene| {
                        scene.target.as_ref().is_some_and(|target| {
                            target.contains(*column) && target.near.contains_key(column)
                        })
                    })
                }))
                .chain(coverage.handoffs.columns())
                .map(|column| ColumnPos::new(column.x, column.z)),
        );
    }
}

/// Admits every section of a column, its far mask and any near/far fade together. Without a
/// frame clock drawer changes are instant.
pub(super) fn publish_terrain_coverage(
    mut commands: Commands,
    scene: Option<Res<FarTerrainScene>>,
    mut coverage: ResMut<TerrainCoverage>,
    arena: Res<ChunkGpuArena>,
    allocations: Query<(), With<GpuChunkAllocation>>,
    mut gpu: Option<ResMut<crate::far_terrain::FarTerrainGpu>>,
    (device, queue, time): (Res<RenderDevice>, Res<RenderQueue>, Option<Res<Time>>),
) {
    let coverage = &mut *coverage;
    // The extracted frame clock, shared with far preparation, so both read one instant.
    let clock = time.map(|time| time.elapsed());
    let target = scene.as_ref().and_then(|scene| scene.target.as_deref());
    let same_target = match (
        scene.as_ref().and_then(|scene| scene.target.as_ref()),
        coverage.applied_target.as_ref(),
    ) {
        (Some(target), Some(applied)) => Arc::ptr_eq(target, applied),
        (None, None) => true,
        _ => false,
    };
    // Only a far target reads empty proofs, so without one no receipt copies them.
    if target.is_some()
        && let Some((revision, receipts)) = coverage
            .source
            .as_ref()
            .and_then(|source| source.changed_empty(coverage.source_revision))
    {
        let changed = coverage.state.apply_empty(receipts);
        coverage.changed.extend(changed);
        coverage.source_revision = Some(revision);
    }
    let far_revision = gpu.as_ref().map_or(0, |gpu| gpu.publication_revision());
    let mut ended: Vec<_> = coverage.handoffs.columns().collect();
    match clock {
        Some(now) => {
            coverage.handoffs.advance(now, |column| {
                target.is_some_and(|target| target.contains(column))
            });
        }
        None => coverage.handoffs.clear(),
    }
    ended.retain(|column| !coverage.handoffs.contains(*column));
    let now = clock.unwrap_or_default();
    if !coverage.dirty
        && coverage.changed.is_empty()
        && same_target
        && coverage.far_revision == far_revision
        && ended.is_empty()
    {
        if let Some(gpu) = gpu.as_mut() {
            gpu.publish_handoffs(&device, &queue, handoff_codes(&coverage.handoffs, now), now);
        }
        return;
    }
    let mut columns = std::mem::take(&mut coverage.changed);
    if let (Some(scene), Some(target), Some(gpu)) = (scene.as_ref(), target, gpu.as_mut()) {
        let far_available =
            |column: ChunkKey| gpu.covers_column(ColumnPos::new(column.x, column.z));
        let view_changed = coverage.applied_target.as_deref().is_none_or(|applied| {
            (applied.centre, applied.horizon) != (target.centre, target.horizon)
        });
        coverage.extend_undecided(&mut columns, &arena, target, far_revision);
        let live = live_sections(&arena, columns.iter().copied());
        // Whether each column was near, and near with every section the old target required.
        let before: Vec<_> = columns
            .iter()
            .map(|&column| {
                let near = coverage.state.owns_near(column);
                let complete = near
                    && coverage
                        .applied_target
                        .as_deref()
                        .is_some_and(|old| coverage.state.near_ready(column, old, &live));
                (column, near, complete)
            })
            .collect();
        #[cfg(any(test, debug_assertions))]
        let mut rebuilt = coverage.state.clone();
        let changed =
            coverage
                .state
                .publish_columns(target, &live, columns.iter().copied(), far_available);
        // Debug and test builds check the changed columns against every column.
        #[cfg(any(test, debug_assertions))]
        {
            let live = live_sections(&arena, arena.allocations.columns());
            rebuilt.publish(target, &live.into_iter().collect(), far_available);
            assert!(
                rebuilt.same_drawers(&coverage.state),
                "terrain coverage missed a changed column"
            );
        }
        for (column, predecessor_near, complete) in before {
            if clock.is_none()
                || predecessor_near == coverage.state.owns_near(column)
                || !target.contains(column)
            {
                continue;
            }
            if (complete
                || (!predecessor_near
                    && coverage
                        .applied_target
                        .as_deref()
                        .is_some_and(|old| old.contains(column))))
                && far_available(column)
            {
                coverage.handoffs.retarget(column, predecessor_near, now);
            }
        }
        gpu.publish_handoffs(&device, &queue, handoff_codes(&coverage.handoffs, now), now);
        if changed || !ended.is_empty() || view_changed || coverage.mask.is_none() {
            let mask = NearMask::from_columns(
                [target.centre.x, target.centre.z],
                target.horizon,
                coverage
                    .state
                    .near_columns()
                    .filter(|column| !coverage.handoffs.contains(*column))
                    .filter(|column| column.dimension == target.centre.dimension)
                    .map(|column| ColumnPos::new(column.x, column.z)),
            );
            if coverage.mask.as_deref() != Some(&mask) {
                let mask = Arc::new(mask);
                let _ = gpu.publish_mask(&device, &queue, Arc::clone(&mask));
                coverage.mask = Some(mask);
            }
            scene.residency.publish_near(
                coverage
                    .state
                    .near_columns()
                    .chain(coverage.handoffs.codes(now).map(|(column, _)| column))
                    .filter(|column| column.dimension == target.centre.dimension)
                    .map(|column| ColumnPos::new(column.x, column.z)),
            );
        }
    }
    if target.is_none()
        && let Some(gpu) = gpu.as_mut()
    {
        gpu.publish_handoffs(&device, &queue, std::iter::empty(), now);
    }
    // Allocation components are the common input of opaque, unit, indirect, GPU-cull and
    // transparent queues. Physical arena ownership and retirement remain unchanged. Upload
    // gives every new allocation its component, so only columns decided again can differ, and
    // without a far target nothing does once a walk has admitted whatever an earlier one hid.
    if target.is_some() || coverage.hiding {
        if target.is_none() || gpu.is_none() {
            columns.extend(arena.allocations.columns());
        }
        columns.extend(ended);
        for &column in &columns {
            let admitted = target.is_none()
                || coverage.state.draws_near(column)
                || coverage.handoffs.contains(column);
            for &entity in arena.allocations.in_column(column) {
                if !arena.pending_removals.contains(&entity)
                    && admitted != allocations.contains(entity)
                    && let Ok(mut commands) = commands.get_entity(entity)
                {
                    if admitted {
                        commands.insert(arena.allocations[&entity].gpu.clone());
                    } else {
                        commands.remove::<GpuChunkAllocation>();
                    }
                }
            }
        }
    }
    columns.clear();
    coverage.changed = columns;
    coverage.hiding = target.is_some();
    coverage.dirty = false;
    coverage.decided = target.is_some() && gpu.is_some();
    coverage.far_revision = far_revision;
    coverage.applied_target = scene.as_ref().and_then(|scene| scene.target.clone());
}

/// The generations drawn in `columns`; an allocation awaiting removal no longer draws.
fn live_sections(
    arena: &ChunkGpuArena,
    columns: impl Iterator<Item = ChunkKey>,
) -> HashMap<SubChunkKey, u64, FixedHasher> {
    columns
        .flat_map(|column| arena.allocations.in_column(column))
        .filter(|entity| !arena.pending_removals.contains(entity))
        .map(|entity| {
            let gpu = &arena.allocations[entity].gpu;
            (gpu.key, gpu.generation)
        })
        .collect()
}

/// Far-shader presentation codes of active near/far drawer changes.
fn handoff_codes(
    handoffs: &TerrainHandoffs,
    now: std::time::Duration,
) -> impl Iterator<Item = (ColumnPos, u32)> + '_ {
    handoffs
        .codes(now)
        .map(|(column, code)| (ColumnPos::new(column.x, column.z), code))
}

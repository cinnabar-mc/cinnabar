//! Opaque terrain draw lists and CPU-planned indirect commands kept across frames. A view's
//! lists rebuild only when its visible set, a visible allocation, the tint table or a probe
//! changes them; each pass's commands rebuild only when its list or face selection changes.

use bevy::ecs::entity::EntityHashMap;
use bevy::render::view::RenderVisibleEntitiesClass;
use render_scene::RuntimeStageProfiler;

use crate::chunk::*;

/// Past this many changed sub-chunks between queues, every view rebuilds instead of testing each.
const MAX_TRACKED_CHANGES: usize = 1024;

/// Allocation changes the opaque queue has not consumed yet.
#[derive(Default)]
pub(in crate::chunk) struct TerrainBatchChanges {
    /// Changed render entities with their main entities, or `None` when every view rebuilds
    /// because a despawned entity no longer tells which ones showed it. Empty once `all` is set.
    changed: EntityHashMap<Option<MainEntity>>,
    /// Every view rebuilds from scratch: the tint table changed or too many entities did.
    all: bool,
}

impl TerrainBatchChanges {
    pub(in crate::chunk) fn record(&mut self, entity: Entity, main: Option<MainEntity>) {
        if self.changed.len() >= MAX_TRACKED_CHANGES {
            self.invalidate_all();
        }
        if !self.all {
            self.changed
                .entry(entity)
                .and_modify(|known| *known = known.filter(|known| Some(*known) == main))
                .or_insert(main);
        }
    }

    /// Whether the entity's allocation is the one the preceding queue saw.
    pub(in crate::chunk) fn unchanged(&self, entity: Entity) -> bool {
        !self.all && !self.changed.contains_key(&entity)
    }

    fn invalidate_all(&mut self) {
        self.all = true;
        self.changed.clear();
    }
}

/// Cumulative work counters of retained terrain draw preparation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::chunk) struct TerrainBatchStats {
    /// View lists rebuilt from Bevy's visible set and the allocations.
    pub(in crate::chunk) lists_rebuilt: u64,
    pub(in crate::chunk) lists_retained: u64,
    /// Front-to-back cube orders sorted again for a moved indirect view.
    pub(in crate::chunk) cube_sorts: u64,
    /// Per-pass indirect command batches rebuilt from their lists.
    pub(in crate::chunk) batches_rebuilt: u64,
    pub(in crate::chunk) batches_retained: u64,
}

/// Per-view terrain lists, the changes that stale them, and the indirect buffer's layout state.
#[derive(Resource, Default)]
pub(in crate::chunk) struct RetainedTerrainBatches {
    views: HashMap<Entity, ViewTerrainLists>,
    changes: TerrainBatchChanges,
    tint: Option<ChunkBiomeTintIdentity>,
    models: ModelWorkloads,
    indirect: IndirectInputs,
    /// Queue runs so far; a view not refreshed in the latest run is forgotten.
    frame: u64,
    /// The queue dropped a view's indirect batches, so the remaining offsets must be laid out again.
    pub(in crate::chunk) layout_changed: bool,
    /// The indirect buffer the current layout was written to.
    uploaded_buffer: Option<BufferId>,
    /// Scratch for the concatenated indirect commands.
    commands: Vec<DrawIndexedIndirectArgs>,
    pub(in crate::chunk) stats: TerrainBatchStats,
}

impl RetainedTerrainBatches {
    /// Takes the changes recorded since the last queue and forgets views it did not refresh.
    pub(in crate::chunk) fn begin_frame(&mut self) -> TerrainBatchChanges {
        let frame = self.frame;
        self.views.retain(|_, lists| lists.frame == frame);
        self.frame = frame.wrapping_add(1);
        std::mem::take(&mut self.changes)
    }

    /// Includes all resident models, even those outside the current view or tint table.
    pub(in crate::chunk) fn resident_models(&self) -> ModelWorkloadCount {
        self.models.total
    }

    /// The view's lists, stale when its visible set, a visible allocation or the tint table
    /// changed, or when they were or will be built for a probe (`reusable` false).
    pub(in crate::chunk) fn refresh_view(
        &mut self,
        view: Entity,
        visible: Option<&RenderVisibleEntitiesClass>,
        changes: &TerrainBatchChanges,
        reusable: bool,
    ) -> (&mut ViewTerrainLists, &ModelWorkloads) {
        let current = || {
            visible
                .into_iter()
                .flat_map(|class| class.iter_visible())
                .map(|(entity, main)| (*entity, *main))
        };
        let lists = self.views.entry(view).or_default();
        lists.frame = self.frame;
        let same_source = lists.source.iter().copied().eq(current());
        let reuse = reusable && lists.reusable && !changes.all;
        let stale = !reuse
            || !same_source
            || changes.changed.iter().any(|(&entity, &main)| {
                main.is_none_or(|main| {
                    visible.is_some_and(|class| class.entity_pair_is_visible(entity, main))
                })
            });
        // Changes are seen once, so units left unbuilt since they last staled may miss some.
        if !reuse || lists.units_stale {
            lists.units = None;
            lists.contacts = default();
        }
        if !same_source {
            lists.source.clear();
            lists.source.extend(current());
        }
        // A GPU-only frame may have consumed changes without rebuilding the CPU list.
        lists.retained_drawable.clear();
        if !reuse || !lists.drawable_built {
            lists.cube_cell = None;
        }
        if stale {
            if reuse && lists.drawable_built {
                std::mem::swap(&mut lists.drawable, &mut lists.retained_drawable);
            }
            lists.invalidate();
            self.stats.lists_rebuilt += 1;
        } else {
            self.stats.lists_retained += 1;
        }
        lists.reusable = reusable;
        (lists, &self.models)
    }
}

/// A visible sub-chunk whose allocation draws under the active tint table.
#[derive(Clone, Copy, Debug)]
pub(in crate::chunk) struct DrawableTerrain {
    pub(in crate::chunk) entity: Entity,
    pub(in crate::chunk) main: MainEntity,
    pub(in crate::chunk) key: SubChunkKey,
    /// The cube stream is valid, so a solid draw is queued even when no run faces the camera.
    pub(in crate::chunk) solid: bool,
    pub(in crate::chunk) cutout: bool,
    pub(in crate::chunk) model: bool,
    pub(in crate::chunk) depth_liquid: bool,
}

impl DrawableTerrain {
    /// `streams` evaluates the direct-draw stream checks; indirect passes filter when prepared.
    pub(in crate::chunk) fn new(
        entity: Entity,
        main: MainEntity,
        allocation: &GpuChunkAllocation,
        streams: bool,
    ) -> Self {
        Self {
            entity,
            main,
            key: allocation.key,
            solid: streams && cube_stream_drawable(allocation),
            cutout: streams && cutout_indirect_command(allocation).is_some(),
            model: streams && model_direct_draw_command(allocation).is_some(),
            depth_liquid: streams && depth_liquid_direct_draw_command(allocation).is_some(),
        }
    }
}

/// Indirect lists to queue for a view this frame; `None` where the queued batch still holds.
pub(in crate::chunk) struct IndirectListUpdate {
    /// Drawable entities by entity order, for the model and depth-liquid passes.
    pub(in crate::chunk) visible: Option<Arc<[Entity]>>,
    /// Drawable entities front to back, for the solid and cutout passes.
    pub(in crate::chunk) cubes: Option<Arc<[Entity]>>,
    /// Whether the cube order was sorted again.
    pub(in crate::chunk) sorted: bool,
}

/// One view's visible terrain, kept while its inputs hold.
#[derive(Default)]
pub(in crate::chunk) struct ViewTerrainLists {
    /// Bevy's visible chunk entities the lists were built from, in its order.
    source: Vec<(Entity, MainEntity)>,
    frame: u64,
    /// Built without a probe, so a later frame may reuse them.
    reusable: bool,
    visible_models: Option<ModelWorkloadCount>,
    drawable: Vec<DrawableTerrain>,
    drawable_built: bool,
    /// Previous drawable order, for the next merge against the visible set.
    retained_drawable: Vec<DrawableTerrain>,
    /// Indirect views: drawable entities and keys by entity, and the queued cube order.
    by_entity: Vec<(Entity, SubChunkKey)>,
    cubes: Arc<[Entity]>,
    other_order: Arc<[Entity]>,
    indirect_built: bool,
    cube_cell: Option<[i32; 3]>,
    units: Option<Arc<super::units::sources::UnitSources>>,
    units_stale: bool,
    contacts: super::units::contacts::ModelContacts,
}

impl ViewTerrainLists {
    fn invalidate(&mut self) {
        self.units_stale = true;
        self.visible_models = None;
        self.drawable_built = false;
        self.indirect_built = false;
    }

    /// Shares allocation descriptors until the same tracker that owns the drawable lists stales.
    /// `changes` must be those this queue refreshed the view with.
    pub(in crate::chunk) fn units(
        &mut self,
        allocations: &Query<&GpuChunkAllocation>,
        changes: &TerrainBatchChanges,
    ) -> Arc<super::units::sources::UnitSources> {
        if self.units_stale || self.units.is_none() {
            self.units = Some(Arc::new(super::units::sources::UnitSources::build(
                &self.drawable,
                allocations,
                self.units.as_deref(),
                changes,
                &mut self.contacts,
            )));
            self.units_stale = false;
        }
        Arc::clone(self.units.as_ref().unwrap())
    }

    /// Recounts only when the visible set or its allocation eligibility changes.
    pub(in crate::chunk) fn visible_models(
        &mut self,
        models: &ModelWorkloads,
        probe: &FrameProbeScope<'_>,
        tint: ChunkBiomeTintIdentity,
    ) -> ModelWorkloadCount {
        *self
            .visible_models
            .get_or_insert_with(|| models.visible(&self.source, probe, tint))
    }

    /// The drawable visible terrain in Bevy's order. After the lists staled, only terrain that
    /// entered the view or changed is admitted again.
    pub(in crate::chunk) fn drawable(
        &mut self,
        changes: &TerrainBatchChanges,
        mut admit: impl FnMut(Entity, MainEntity) -> Option<DrawableTerrain>,
    ) -> &[DrawableTerrain] {
        if !self.drawable_built {
            #[cfg(feature = "tracy")]
            let _span =
                bevy::log::info_span!("terrain.batch_lists", visible = self.source.len()).entered();
            let Self {
                source,
                drawable,
                retained_drawable,
                ..
            } = self;
            let mut retained = retained_drawable.iter().peekable();
            drawable.clear();
            drawable.extend(source.iter().filter_map(|&(entity, main)| {
                while retained.next_if(|terrain| terrain.main < main).is_some() {}
                retained
                    .next_if(|terrain| (terrain.entity, terrain.main) == (entity, main))
                    .filter(|_| changes.unchanged(entity))
                    .copied()
                    .or_else(|| admit(entity, main))
            }));
            // Replacing geometry need not reorder either stream, but it still changes commands.
            let key = |terrain: &DrawableTerrain| (terrain.entity, terrain.key);
            if self.cube_cell.is_some()
                && !drawable
                    .iter()
                    .map(key)
                    .eq(retained_drawable.iter().map(key))
            {
                self.cube_cell = None;
            }
            self.drawable_built = true;
        }
        &self.drawable
    }

    /// Current cube/cutout order and model/liquid order after indirect-list refresh.
    pub(in crate::chunk) fn cull_orders(&self) -> [&[Entity]; 2] {
        [&self.cubes, &self.other_order]
    }

    /// Requeue retained orders on demand. Only a new cell or drawable set needs a sort.
    pub(in crate::chunk) fn indirect_lists(
        &mut self,
        eye: Vec3,
        requeue: bool,
    ) -> IndirectListUpdate {
        let cell = gpu_cull::order::eye_sub_chunk(eye);
        let rebuilt = !self.indirect_built;
        if self.cube_cell.is_none() {
            self.by_entity = sorted_visible_entities(
                self.drawable
                    .iter()
                    .map(|terrain| (terrain.entity, terrain.key)),
            );
            self.other_order = self.by_entity.iter().map(|(entity, _)| *entity).collect();
        }
        self.indirect_built = true;
        let sorted = self.cube_cell != Some(cell);
        let mut changed = rebuilt || requeue;
        if sorted {
            #[cfg(feature = "tracy")]
            let _span =
                bevy::log::info_span!("terrain.cube_order", cubes = self.by_entity.len()).entered();
            self.cube_cell = Some(cell);
            let order = front_to_back_cube_entities(self.by_entity.iter().copied(), cell);
            if order.as_slice() != self.cubes.as_ref() {
                self.cubes = order.into();
                changed = true;
            }
        }
        IndirectListUpdate {
            visible: (rebuilt || requeue).then(|| Arc::clone(&self.other_order)),
            cubes: changed.then(|| Arc::clone(&self.cubes)),
            sorted,
        }
    }
}

/// Only model-bearing sections contribute to diagnostics.
#[derive(Default)]
pub(in crate::chunk) struct ModelWorkloads {
    sections: EntityHashMap<ModelSection>,
    total: ModelWorkloadCount,
}

struct ModelSection {
    identity: FrameAllocationIdentity,
    tint: ChunkBiomeTintIdentity,
    count: ModelWorkloadCount,
}

impl ModelWorkloads {
    /// Subtracts the previous contribution before a replacement or removal.
    fn remove(&mut self, entity: Entity) {
        if let Some(previous) = self.sections.remove(&entity) {
            self.total.model_ref_count -= previous.count.model_ref_count;
            self.total.model_draw_ref_count -= previous.count.model_draw_ref_count;
        }
    }

    /// Counts both opaque and transparent model references using the same stream validation.
    fn update(&mut self, entity: Entity, allocation: &GpuChunkAllocation) {
        self.remove(entity);
        let count = summarize_model_workload([allocation]);
        if count != ModelWorkloadCount::default() {
            self.total.model_ref_count += count.model_ref_count;
            self.total.model_draw_ref_count += count.model_draw_ref_count;
            self.sections.insert(
                entity,
                ModelSection {
                    identity: allocation.frame_identity(entity),
                    tint: allocation.tint_identity,
                    count,
                },
            );
        }
    }

    /// An active frame probe may exclude an otherwise current allocation.
    fn visible(
        &self,
        source: &[(Entity, MainEntity)],
        probe: &FrameProbeScope<'_>,
        tint: ChunkBiomeTintIdentity,
    ) -> ModelWorkloadCount {
        let mut total = ModelWorkloadCount::default();
        if !self.sections.is_empty() {
            for (entity, _) in source {
                if let Some(section) = self.sections.get(entity)
                    && chunk_tint_identity_is_active(section.tint, tint)
                    && probe.accepts(*entity, section.identity)
                {
                    total.model_ref_count += section.count.model_ref_count;
                    total.model_draw_ref_count += section.count.model_draw_ref_count;
                }
            }
        }
        total
    }
}

/// Validated addresses are independent of the view, its probe and the current tint table.
struct IndirectSection {
    identity: FrameAllocationIdentity,
    tint: ChunkBiomeTintIdentity,
    cubes: Option<gpu::types::CubeDraws>,
    model: Option<DrawIndexedIndirectArgs>,
    liquid: Option<DrawIndexedIndirectArgs>,
}

/// Populated only by CPU-planned views. Changes evict individual entries even on a full list rebuild.
#[derive(Default)]
struct IndirectInputs {
    sections: EntityHashMap<IndirectSection>,
}

impl IndirectInputs {
    /// Validates a section once per allocation, even when several views or streams draw it.
    fn section<'a>(
        &mut self,
        entity: Entity,
        allocation: impl FnOnce() -> Option<&'a GpuChunkAllocation>,
    ) -> Option<&IndirectSection> {
        use bevy::platform::collections::hash_map::Entry;
        Some(match self.sections.entry(entity) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let allocation = allocation()?;
                entry.insert(IndirectSection {
                    identity: allocation.frame_identity(entity),
                    tint: allocation.tint_identity,
                    cubes: gpu::types::CubeDraws::new(allocation),
                    model: model_mdi_draw_command(allocation),
                    liquid: depth_liquid_mdi_draw_command(allocation),
                })
            }
        })
    }
}

/// Records allocation and tint-table changes for the next opaque queue, which may not run
/// every frame.
pub(in crate::chunk) fn track_terrain_batch_changes(
    mut retained: ResMut<RetainedTerrainBatches>,
    changed: Query<(Entity, Option<&MainEntity>, &GpuChunkAllocation), Changed<GpuChunkAllocation>>,
    mut removed: RemovedComponents<GpuChunkAllocation>,
    mains: Query<&MainEntity>,
    biome_tints: Res<ChunkBiomeTints>,
) {
    let retained = &mut *retained;
    let tint = biome_tints.table_identity();
    if retained.tint.replace(tint).is_some_and(|old| old != tint) {
        retained.changes.invalidate_all();
    }
    // A removal and reinsertion can arrive together. The current component wins.
    for entity in removed.read() {
        retained.indirect.sections.remove(&entity);
        retained.models.remove(entity);
        retained
            .changes
            .record(entity, mains.get(entity).ok().copied());
    }
    for (entity, main, allocation) in &changed {
        retained.indirect.sections.remove(&entity);
        retained.models.update(entity, allocation);
        retained.changes.record(entity, main.copied());
    }
}

/// Drops CPU command batches whose views are no longer active on either draw path.
/// Returns whether any were dropped.
pub(in crate::chunk) fn retain_indirect_views<T>(
    batches: &mut HashMap<Entity, T>,
    views: &[Entity],
) -> bool {
    let before = batches.len();
    batches.retain(|view, _| views.contains(view));
    batches.len() != before
}

/// Builds the stale passes' indirect commands and lays every batch into the shared buffer.
/// With nothing stale, the uploaded commands and offsets stand as they are.
#[allow(clippy::too_many_arguments)]
pub(in crate::chunk) fn prepare_chunk_indirect_batches(
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
    staging: Option<Res<crate::upload_staging::BufferUploadStaging>>,
    allocations: Query<&GpuChunkAllocation>,
    biome_tints: Res<ChunkBiomeTints>,
    frame_probe: Res<ActiveFrameProbe>,
    mut solid_batches: ResMut<super::solid::ChunkSolidIndirectBatches>,
    mut batches: ResMut<ChunkIndirectBatches>,
    mut model_batches: ResMut<ChunkModelIndirectBatches>,
    mut depth_liquid_batches: ResMut<ChunkDepthLiquidIndirectBatches>,
    mut arena: ResMut<ChunkGpuArena>,
    mut retained: ResMut<RetainedTerrainBatches>,
    profiler: Option<Res<RuntimeStageProfiler>>,
) {
    let _timer = profiler
        .as_deref()
        .map(|profiler| profiler.time(RuntimeStage::IndirectPreparation));
    // A probe admits allocations by its own manifest; such commands are never reused.
    let probing = frame_probe.is_active();
    for batch in solid_batches.0.values_mut() {
        let facing = batch.camera.and_then(meshing::facing_cell);
        batch.cubes.stale |= probing || batch.facing != facing;
        batch.facing = facing;
    }
    for batch in batches
        .0
        .values_mut()
        .chain(model_batches.0.values_mut())
        .chain(depth_liquid_batches.0.values_mut())
    {
        batch.stale |= probing;
    }
    let total = solid_batches.0.len()
        + batches.0.len()
        + model_batches.0.len()
        + depth_liquid_batches.0.len();
    let stale = solid_batches
        .0
        .values()
        .filter(|batch| batch.cubes.stale)
        .count()
        + batches
            .0
            .values()
            .chain(model_batches.0.values())
            .chain(depth_liquid_batches.0.values())
            .filter(|batch| batch.stale)
            .count();
    let retained = &mut *retained;
    retained.stats.batches_rebuilt += stale as u64;
    retained.stats.batches_retained += (total - stale) as u64;
    let buffer = arena.indirect_buffer.id();
    if stale == 0 && !retained.layout_changed && retained.uploaded_buffer == Some(buffer) {
        return;
    }
    #[cfg(feature = "tracy")]
    let _span = bevy::log::info_span!(
        "terrain.indirect_batches",
        rebuilt = stale,
        retained = total - stale
    )
    .entered();

    let frame_probe = frame_probe.scope();
    let tint = biome_tints.table_identity();
    let mut inputs = BatchInputs {
        cache: &mut retained.indirect,
        allocation: |entity| allocations.get(entity).ok(),
        probe: &frame_probe,
        tint,
        probing,
    };
    for (view, solid) in &mut solid_batches.0 {
        let cutout = batches.0.get_mut(view).expect("paired cube batches");
        inputs.cubes(&mut solid.cubes, cutout, solid.camera);
    }
    for (view, model) in &mut model_batches.0 {
        let liquid = depth_liquid_batches
            .0
            .get_mut(view)
            .expect("paired entity batches");
        inputs.models_and_liquids(model, liquid);
    }

    // Solid runs go first so the alpha-tested cutout draws meet a filled depth buffer.
    let mut all_commands = std::mem::take(&mut retained.commands);
    all_commands.clear();
    for batch in solid_batches
        .0
        .values_mut()
        .map(|batch| &mut batch.cubes)
        .chain(batches.0.values_mut())
        .chain(model_batches.0.values_mut())
        .chain(depth_liquid_batches.0.values_mut())
    {
        append_indirect_batch(batch, &mut all_commands);
    }
    if !all_commands.is_empty()
        && upload_indirect_commands_if_changed(
            &mut arena,
            &render_device,
            &render_queue,
            staging.as_deref(),
            &all_commands,
        )
        .is_err()
    {
        retained.commands = all_commands;
        return;
    }
    retained.uploaded_buffer = Some(arena.indirect_buffer.id());
    retained.layout_changed = false;
    retained.commands = all_commands;
}

/// Each pair shares one order, so a stale pair visits each section only once.
struct BatchInputs<'a, 'p, F> {
    cache: &'a mut IndirectInputs,
    allocation: F,
    probe: &'a FrameProbeScope<'p>,
    tint: ChunkBiomeTintIdentity,
    probing: bool,
}

impl<'a, F: FnMut(Entity) -> Option<&'a GpuChunkAllocation>> BatchInputs<'_, '_, F> {
    /// Probe and tint eligibility must be checked again even on cache hits.
    fn admitted(&mut self, entity: Entity) -> Option<&IndirectSection> {
        let section = self.cache.section(entity, || (self.allocation)(entity))?;
        (chunk_tint_identity_is_active(section.tint, self.tint)
            && self.probe.accepts(entity, section.identity))
        .then_some(section)
    }

    /// A face-plane crossing rebuilds only solid runs, keeping the cutout suffixes.
    fn cubes(
        &mut self,
        solid: &mut ChunkIndirectBatch,
        cutout: &mut ChunkIndirectBatch,
        camera: Option<[f64; 3]>,
    ) {
        if !solid.stale && !cutout.stale {
            return;
        }
        let order = Arc::clone(&solid.visible_entities);
        debug_assert!(Arc::ptr_eq(&order, &cutout.visible_entities));
        solid.clear_stale();
        cutout.clear_stale();
        for &entity in &*order {
            let Some(section) = self.admitted(entity) else {
                continue;
            };
            let Some(cubes) = &section.cubes else {
                continue;
            };
            if solid.stale {
                solid
                    .commands
                    .extend(cubes.solid(section.identity.key, camera));
                solid.drawn_allocations.push((entity, section.identity));
            }
            if cutout.stale
                && let Some(command) = cubes.cutout()
            {
                cutout.push(section.identity, command);
            }
        }
        solid.stale = self.probing;
        cutout.stale = self.probing;
    }

    /// Models and depth liquids both draw in render entity order.
    fn models_and_liquids(
        &mut self,
        models: &mut ChunkIndirectBatch,
        liquids: &mut ChunkIndirectBatch,
    ) {
        if !models.stale && !liquids.stale {
            return;
        }
        let order = Arc::clone(&models.visible_entities);
        debug_assert!(Arc::ptr_eq(&order, &liquids.visible_entities));
        models.clear_stale();
        liquids.clear_stale();
        for &entity in &*order {
            let Some(section) = self.admitted(entity) else {
                continue;
            };
            if models.stale
                && let Some(command) = section.model
            {
                models.push(section.identity, command);
            }
            if liquids.stale
                && let Some(command) = section.liquid
            {
                liquids.push(section.identity, command);
            }
        }
        models.stale = self.probing;
        liquids.stale = self.probing;
    }
}

fn append_indirect_batch(
    batch: &mut ChunkIndirectBatch,
    all_commands: &mut Vec<DrawIndexedIndirectArgs>,
) {
    batch.indirect_offset = all_commands.len() as u64 * INDEXED_INDIRECT_BYTES;
    let Ok(command_count) = u32::try_from(batch.commands.len()) else {
        batch.command_count = 0;
        return;
    };
    batch.command_count = command_count;
    all_commands.extend_from_slice(&batch.commands);
}

#[cfg(test)]
mod tests;

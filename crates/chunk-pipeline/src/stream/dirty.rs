use super::*;

/// One halo bit above and below the source heights.
const COLUMN_HEIGHTS: i32 = u64::BITS as i32 - 2;

/// Dependency facts stay valid while the section's blocks and asset registry stay the same.
pub(super) struct RegisteredMeshDependencies {
    #[cfg(test)]
    generation: u64,
    mask: MeshDependencyMask,
    source: Option<std::sync::Weak<SubChunk>>,
    assets: std::sync::Weak<RuntimeAssets>,
}

/// How far a source change propagates: its scheduling priority, light and neighbour reach.
#[derive(Clone, Copy)]
struct ChangeScope<'a> {
    urgent: bool,
    relight: bool,
    reach: NeighbourReach,
    cells: Option<&'a [BlockPos]>, // Known changed cells; `None` revisits the whole source.
    same_blocks: bool,             // Published air stays valid.
}

impl WorldStream {
    pub(super) fn mark_changed(&mut self, key: SubChunkKey, now: Instant) {
        self.mark_changed_sources(std::iter::once(key), now);
    }
    pub(super) fn mark_live_mutation_changed(
        &mut self,
        key: SubChunkKey,
        now: Instant,
        relight: bool,
    ) {
        self.mark_block_mutation_changed(key, now, relight, NeighbourReach::ALL, &[]);
    }
    /// Marks a block change urgent, remeshing only the neighbours its changed cells `reach`;
    /// neighbours whose light it changes are remeshed when the relight lands. Known changed
    /// `cells` let the relight revisit only what they affect.
    pub(super) fn mark_block_mutation_changed(
        &mut self,
        key: SubChunkKey,
        now: Instant,
        relight: bool,
        reach: NeighbourReach,
        cells: &[BlockPos],
    ) {
        self.mark_changed_sources_with_mesh_dirty_priority(
            std::iter::once(key),
            std::iter::empty(),
            now,
            ChangeScope {
                urgent: true,
                relight,
                reach,
                cells: (!cells.is_empty()).then_some(cells),
                same_blocks: false,
            },
        );
        self.budget.urgent_work_due = true;
    }
    /// Keys of `prepared` whose committed replacement leaves every mesh unchanged: the key is
    /// resident with blocks, needs no relight, changes no overlay host's cell (whose overlays show
    /// only on their host state), and [`meshing::block_changes_preserve_meshes`] proves its
    /// resident section and replacement feed the mesher identically. A batch whose keys are not
    /// strictly ascending, and so may repeat, proves nothing. Call before commit.
    pub(super) fn mesh_neutral_mutations(
        &self,
        prepared: &[PreparedSubChunkMutation],
        relight: &BTreeSet<SubChunkKey>,
    ) -> BTreeSet<SubChunkKey> {
        if !prepared
            .windows(2)
            .all(|pair| pair[0].key() < pair[1].key())
        {
            return BTreeSet::new();
        }
        let terrain = self.authority.terrain();
        let groups: Vec<&[u32]> = self
            .mesh_inputs
            .java_meshing
            .as_deref()
            .into_iter()
            .chain(
                self.mesh_inputs
                    .surface_rules
                    .iter()
                    .map(|rule| rule.states.as_slice()),
            )
            .collect();
        prepared
            .iter()
            .filter(|mutation| {
                let key = mutation.key();
                // A resident non-air key keeps its residency through the commit.
                mutation.changed()
                    && !relight.contains(&key)
                    && self.residency.resident.contains(&key)
                    && !self.residency.known_air.contains(&key)
            })
            .filter(|mutation| {
                let dimension = mutation.key().dimension;
                !mutation.changed_positions().any(|position| {
                    terrain
                        .block_entity(BlockEntityKey::new(
                            dimension, position.x, position.y, position.z,
                        ))
                        .is_some_and(|nbt| nbt.cell_overlays().is_some())
                })
            })
            .filter(|mutation| {
                let (Some(previous), Some(replacement)) = (
                    terrain.sub_chunk_ref(mutation.key()),
                    mutation.replacement(),
                ) else {
                    return false;
                };
                ::meshing::block_changes_preserve_meshes(
                    self.mesh_inputs.classifier,
                    self.authority.runtime_assets(),
                    self.authority.network_id_mode(),
                    previous,
                    replacement,
                    mutation.changed_positions().map(|position| {
                        [position.x, position.y, position.z]
                            .map(|axis| axis.rem_euclid(world::SUB_CHUNK_SIDE as i32) as u8)
                    }),
                    &groups,
                )
            })
            .map(PreparedSubChunkMutation::key)
            .collect()
    }
    /// Records a committed block change that [`Self::mesh_neutral_mutations`] proved leaves
    /// every mesh unchanged: its far summary still refreshes and urgent work still runs, but no
    /// mesh is invalidated.
    pub(super) fn mark_mesh_neutral_block_change(&mut self, key: SubChunkKey) {
        if self.far_terrain_enabled() {
            self.note_far_change(key.chunk());
        }
        self.budget.urgent_work_due = true;
    }
    pub(super) fn mark_changed_sources(
        &mut self,
        sources: impl IntoIterator<Item = SubChunkKey>,
        now: Instant,
    ) {
        self.mark_changed_sources_with_mesh_dirty(sources, std::iter::empty(), now);
    }
    /// Relights and remeshes sources whose blocks did not change, keeping acknowledged air
    /// published: the renderer already holds its receipt.
    pub(super) fn mark_unchanged_sources(
        &mut self,
        sources: impl IntoIterator<Item = SubChunkKey>,
        now: Instant,
    ) {
        self.mark_changed_sources_with_mesh_dirty_priority(
            sources,
            std::iter::empty(),
            now,
            ChangeScope {
                urgent: false,
                relight: true,
                reach: NeighbourReach::ALL,
                cells: None,
                same_blocks: true,
            },
        );
    }
    /// Invalidates combined block/biome meshes while relighting only block and residency changes.
    pub(super) fn mark_inline_changed_sources(
        &mut self,
        sources: BTreeSet<SubChunkKey>,
        preexpanded_dirty: impl IntoIterator<Item = SubChunkKey>,
        relight_sources: &BTreeSet<SubChunkKey>,
        now: Instant,
    ) {
        self.mark_light_changed_sources_reaching(
            relight_sources.iter().copied(),
            false,
            NeighbourReach::ALL,
            None,
        );
        let mut dirty = preexpanded_dirty.into_iter().collect::<BTreeSet<_>>();
        let mut columns = BTreeMap::<_, Vec<_>>::new();
        for key in &sources {
            columns.entry(key.chunk()).or_default().push(key.y);
        }
        for (column, heights) in columns {
            if self.far_terrain_enabled() {
                self.note_far_change(column);
            }
            let highest = *heights.last().expect("source column");
            if let Some(chunk) = self.authority.terrain().chunk(column) {
                for (y, _) in chunk.sub_chunks().take_while(|(y, _)| *y < highest) {
                    let key = SubChunkKey::from_chunk(column, y);
                    if self.residency.resident.contains(&key)
                        && self
                            .current_mesh_dependency_mask(key)
                            .is_none_or(|mask| mask.seasonal_foliage)
                    {
                        dirty.insert(key);
                    }
                }
            }
            let mut remaining = heights.as_slice();
            while let Some(&base) = remaining.first() {
                let count = remaining.partition_point(|y| y.abs_diff(base) < COLUMN_HEIGHTS as u32);
                let bits = remaining[..count]
                    .iter()
                    .fold(0_u64, |bits, y| bits | (2 << (y - base)));
                remaining = &remaining[count..];
                self.expand_column_dirty(SubChunkKey::from_chunk(column, base), bits, &mut dirty);
            }
        }
        self.invalidate_changed_meshes(sources, dirty, now, false);
    }

    /// Combines vertically adjacent sources before consulting any resident dependency.
    fn expand_column_dirty(&self, base: SubChunkKey, bits: u64, dirty: &mut BTreeSet<SubChunkKey>) {
        let origin = SubChunkKey::new(0, 0, 0, 0);
        let mut liquids = [0_u64; 9];
        for offset in origin.liquid_mesh_dependents() {
            let column = ((offset.x + 1) * 3 + offset.z + 1) as usize;
            liquids[column] |= match offset.y {
                -1 => bits >> 1,
                0 => bits,
                _ => bits << 1,
            };
        }
        let halo = bits | bits >> 1 | bits << 1;
        for (column, liquid) in liquids.into_iter().enumerate() {
            let dx = column as i32 / 3 - 1;
            let dz = column as i32 % 3 - 1;
            let faces = match dx.abs() + dz.abs() {
                0 => halo,
                1 => bits,
                _ => 0,
            };
            let mut remaining = halo;
            while remaining != 0 {
                let y = remaining.trailing_zeros();
                remaining &= remaining - 1;
                let Some(key) = offset_sub_chunk_key(base, [dx, y as i32 - 1, dz]) else {
                    continue;
                };
                if faces & (1 << y) != 0
                    || (self.residency.resident.contains(&key)
                        && self.current_mesh_dependency_mask(key).is_none_or(|mask| {
                            mask.diagonal_ao || (mask.liquid && liquid & (1 << y) != 0)
                        }))
                {
                    dirty.insert(key);
                }
            }
        }
    }
    pub(super) fn mark_changed_sources_with_mesh_dirty(
        &mut self,
        sources: impl IntoIterator<Item = SubChunkKey>,
        preexpanded_dirty: impl IntoIterator<Item = SubChunkKey>,
        now: Instant,
    ) {
        self.mark_changed_sources_with_mesh_dirty_priority(
            sources,
            preexpanded_dirty,
            now,
            ChangeScope {
                urgent: false,
                relight: true,
                reach: NeighbourReach::ALL,
                cells: None,
                same_blocks: false,
            },
        );
    }
    fn mark_changed_sources_with_mesh_dirty_priority(
        &mut self,
        sources: impl IntoIterator<Item = SubChunkKey>,
        preexpanded_dirty: impl IntoIterator<Item = SubChunkKey>,
        now: Instant,
        scope: ChangeScope<'_>,
    ) {
        let ChangeScope {
            urgent,
            relight,
            reach,
            cells,
            same_blocks,
        } = scope;
        let sources = sources.into_iter().collect::<BTreeSet<_>>();
        // A far summary reads only its own column's blocks, so only sources refresh one.
        if self.far_terrain_enabled() {
            for column in sources
                .iter()
                .map(|key| key.chunk())
                .collect::<BTreeSet<_>>()
            {
                self.note_far_change(column);
            }
        }
        if relight {
            self.mark_light_changed_sources_reaching(sources.iter().copied(), urgent, reach, cells);
        }
        let mut dirty = preexpanded_dirty.into_iter().collect::<BTreeSet<_>>();
        for &key in &sources {
            let reached = |dependent: &SubChunkKey| {
                reach.mesh_reaches([
                    i64::from(dependent.x) - i64::from(key.x),
                    i64::from(dependent.y) - i64::from(key.y),
                    i64::from(dependent.z) - i64::from(key.z),
                ])
            };
            dirty.extend(key.mesh_dependents().filter(reached));
            // A roof/log several sub-chunks above a seasonal leaf can change
            // its tint. Restrict the extra dependency to the same X/Z column,
            // resident lower chunks, and meshes whose palette actually has leaves.
            if let Some(column) = self.authority.terrain().chunk(key.chunk()) {
                for (y, _) in column.sub_chunks() {
                    if y >= key.y {
                        continue;
                    }
                    let dependent = SubChunkKey::from_chunk(key.chunk(), y);
                    if self.residency.resident.contains(&dependent)
                        && self
                            .current_mesh_dependency_mask(dependent)
                            .is_none_or(|mask| mask.seasonal_foliage)
                    {
                        dirty.insert(dependent);
                    }
                }
            }
            for dependent in key.mesh_neighbourhood_dependents().filter(reached) {
                let ao_needed = self.residency.resident.contains(&dependent)
                    && self
                        .current_mesh_dependency_mask(dependent)
                        .is_none_or(|mask| mask.diagonal_ao);
                if ao_needed {
                    dirty.insert(dependent);
                }
            }
            for dependent in key.liquid_mesh_dependents().filter(reached) {
                let liquid_needed = self.residency.resident.contains(&dependent)
                    && self
                        .current_mesh_dependency_mask(dependent)
                        .is_none_or(|mask| mask.liquid);
                if liquid_needed {
                    dirty.insert(dependent);
                }
            }
        }
        if same_blocks {
            dirty.retain(|key| !self.has_settled_air_publication(*key));
        }
        self.invalidate_changed_meshes(sources, dirty, now, urgent);
    }

    /// Own changes also retire sections that disappeared or became air.
    fn invalidate_changed_meshes(
        &mut self,
        sources: BTreeSet<SubChunkKey>,
        dirty: BTreeSet<SubChunkKey>,
        now: Instant,
        urgent: bool,
    ) {
        for dependent in dirty {
            // Only resident, non-empty neighbours sample this source; own changes still apply.
            if !sources.contains(&dependent)
                && (!self.residency.resident.contains(&dependent)
                    || self.residency.known_air.contains(&dependent))
            {
                continue;
            }
            self.invalidate_mesh_with_priority(dependent, now, urgent);
        }
    }
    /// Neighbour invalidations do not change dependency facts about unchanged source blocks.
    pub(super) fn current_mesh_dependency_mask(
        &self,
        key: SubChunkKey,
    ) -> Option<MeshDependencyMask> {
        let registered = self.mesh.sections.dependencies(key)?;
        if !std::ptr::eq(
            registered.assets.as_ptr(),
            Arc::as_ptr(self.authority.runtime_assets()),
        ) {
            return None;
        }
        let source = self.authority.terrain().sub_chunk(key);
        let same_blocks = match (&registered.source, &source) {
            (Some(previous), Some(current)) => {
                std::ptr::eq(previous.as_ptr(), Arc::as_ptr(current))
            }
            (None, None) => true,
            _ => false,
        };
        same_blocks.then_some(registered.mask)
    }
    pub(super) fn register_mesh_dependency_mask(
        &mut self,
        key: SubChunkKey,
        generation: u64,
        mask: MeshDependencyMask,
    ) -> bool {
        if !self.residency.resident.contains(&key)
            || !self.mesh.revisions.is_current(key, generation)
        {
            return false;
        }
        self.mesh.sections.register_dependencies(
            key,
            RegisteredMeshDependencies {
                #[cfg(test)]
                generation,
                mask,
                source: self
                    .authority
                    .terrain()
                    .sub_chunk(key)
                    .map(|source| Arc::downgrade(&source)),
                assets: Arc::downgrade(self.authority.runtime_assets()),
            },
        );
        true
    }
    #[cfg(test)]
    pub(super) fn mesh_dependency_mask(
        &self,
        key: SubChunkKey,
    ) -> Option<(u64, MeshDependencyMask)> {
        self.mesh
            .sections
            .dependencies(key)
            .map(|registered| (registered.generation, registered.mask))
    }
    pub(super) fn mark_dirty_exact(&mut self, key: SubChunkKey, now: Instant) -> u64 {
        self.mark_dirty_exact_with_priority(key, now, false)
    }
    pub(super) fn mark_dirty_exact_with_priority(
        &mut self,
        key: SubChunkKey,
        now: Instant,
        urgent: bool,
    ) -> u64 {
        // Geometry follows full detail; delivered air always publishes zero-byte evidence.
        if !self.wants_mesh(key.chunk())
            && self.terrain_removal_kind(key) != render_api::TerrainRemovalKind::Empty
        {
            return 0;
        }
        self.mark_dirty_exact_ungated(key, now, urgent)
    }
    /// Marks `key` for a mesh or removal whether or not its column is full detail.
    pub(super) fn mark_dirty_exact_ungated(
        &mut self,
        key: SubChunkKey,
        now: Instant,
        urgent: bool,
    ) -> u64 {
        if let Some(heights) = self.retention.edge_meshes.get_mut(&key.chunk()) {
            heights.remove(&key.y);
            if heights.is_empty() {
                self.retention.edge_meshes.remove(&key.chunk());
            }
        }
        let urgent = urgent
            || self
                .mesh
                .mesh_jobs
                .pending
                .get(&key)
                .is_some_and(|pending| pending.urgent)
            || self.urgent_mesh_is_in_flight(key);
        self.cancel_mesh_job(key);
        let revision = self.mesh.revisions.mark_dirty(key, now);
        self.near_drawn.requirement_changes.note(key.chunk());
        let since = self
            .mesh
            .revisions
            .dirty(key)
            .map_or(now, |dirty| dirty.since);
        let startup = self.is_startup_dependency(key);
        let pending = PendingMesh {
            revision,
            since,
            queued_at: now,
            urgent,
        };
        self.enqueue_mesh_revision(key, pending, startup);
        revision
    }
    /// Routes geometry to the worker scheduler and air directly to bounded removal service.
    pub(super) fn enqueue_mesh_revision(
        &mut self,
        key: SubChunkKey,
        pending: PendingMesh,
        startup: bool,
    ) {
        let geometry = self.mesh_requires_geometry(key);
        self.start_mesh_wait(key, pending.queued_at, geometry);
        if geometry {
            self.mesh.air_removals.remove(key);
            self.mesh
                .mesh_jobs
                .enqueue_prioritized(key, pending, startup);
        } else {
            self.mesh.mesh_jobs.enqueue_unrouted(key, pending);
            self.queue_air_removal(key, pending.revision);
            if pending.urgent || startup {
                let candidate = PendingSchedulerCandidate::new(
                    key,
                    pending.revision,
                    self.scheduler_view(self.priority.last_camera_position),
                    pending.urgent,
                );
                self.mesh.mesh_jobs.lanes[MESH_REMOVAL_LANE]
                    .ready
                    .push(candidate);
            }
        }
    }
    #[cfg(test)]
    pub(super) fn mark_light_mesh_dependents(&mut self, source: SubChunkKey, now: Instant) {
        for dependent in source.mesh_neighbourhood_dependents() {
            if self.residency.resident.contains(&dependent)
                && self.authority.terrain().sub_chunk(dependent).is_some()
            {
                self.mark_dirty_exact(dependent, now);
            }
        }
    }
    #[cfg(test)]
    pub(super) fn mark_changed_light_mesh_dependents(
        &mut self,
        source: SubChunkKey,
        changed_faces: [bool; 6],
        now: Instant,
        urgent: bool,
    ) {
        let mut batch = LightFanout::default();
        batch.add(self, source, synthetic_face_mask(changed_faces), urgent);
        batch.flush(self, now, false);
    }

    /// Urgent changes also reach retained edge meshes.
    fn apply_light_target(&mut self, key: SubChunkKey, now: Instant, urgent: bool) {
        if (urgent
            || self
                .retention
                .edge_meshes
                .get(&key.chunk())
                .is_none_or(|heights| !heights.contains(&key.y)))
            && self.residency.resident.contains(&key)
            && self.authority.terrain().contains_sub_chunk(key)
            && !self.has_settled_air_publication(key)
        {
            self.invalidate_mesh_with_priority(key, now, urgent);
        }
    }

    /// Pending work takes its snapshot at dispatch, so repeated invalidations need one record.
    pub(super) fn invalidate_mesh_with_priority(
        &mut self,
        key: SubChunkKey,
        now: Instant,
        urgent: bool,
    ) {
        if let Some(pending) = self.mesh.mesh_jobs.pending.get_mut(&key) {
            // No new scan record follows, so a deferred nearby record is offered directly.
            self.mesh.mesh_jobs.refresh.wake_near(key);
            let promoted = urgent && !pending.urgent;
            pending.urgent |= urgent;
            let pending = *pending;
            // A coalesced change that leaves only air queues its removal now, so no state of the
            // geometry lane can hold the old mesh on screen.
            if !self.mesh_requires_geometry(key) {
                self.enqueue_mesh_revision(key, pending, self.is_startup_dependency(key));
            } else {
                self.observe_mesh_arrival(key, now, None);
                if promoted {
                    self.mesh.mesh_jobs.scan.push_front((key, pending.revision));
                }
            }
            return;
        }
        self.mark_dirty_exact_with_priority(key, now, urgent);
    }
    pub(super) fn mark_mesh_neighbourhood_dirty(&mut self, source: SubChunkKey, now: Instant) {
        for dependent in source.mesh_neighbourhood_dependents() {
            self.mark_dirty_exact(dependent, now);
        }
    }
    pub(super) fn mark_forced_dirty_exact(&mut self, key: SubChunkKey, now: Instant) -> u64 {
        let urgent = self
            .mesh
            .mesh_jobs
            .pending
            .get(&key)
            .is_some_and(|pending| pending.urgent)
            || self.urgent_mesh_is_in_flight(key)
            || self.mesh.mesh_changes.iter().any(|change| {
                matches!(
                    change,
                    WorldMeshChange::Upsert {
                        key: changed_key,
                        urgent: true,
                        ..
                    } if *changed_key == key
                )
            });
        self.cancel_mesh_job(key);
        let revision = self.mesh.revisions.force_dirty_since(key, now);
        self.near_drawn.requirement_changes.note(key.chunk());
        self.enqueue_mesh_revision(
            key,
            PendingMesh {
                revision,
                since: now,
                queued_at: now,
                urgent,
            },
            false,
        );
        revision
    }
    /// Revises resident and unfinished geometry so queued old-quality results cannot publish.
    pub(super) fn invalidate_meshes(&mut self, now: Instant) {
        let renderable = self
            .residency
            .resident
            .iter()
            .chain(self.mesh.mesh_jobs.pending.keys())
            .chain(self.mesh.mesh_jobs.in_flight.keys())
            .chain(
                self.mesh
                    .staged_mesh_completions
                    .iter()
                    .map(|completion| &completion.key),
            )
            .copied()
            .filter(|key| self.authority.terrain().sub_chunk(*key).is_some())
            .collect::<HashSet<_>>();
        for key in renderable {
            self.mark_forced_dirty_exact(key, now);
            self.mesh.mesh_jobs.in_flight.remove(&key);
        }
        self.retain_mesh_changes(|change| !matches!(change, WorldMeshChange::Upsert { .. }));
    }
}

/// One column of solved sections, with a spare bit above and below for the halo.
#[derive(Default)]
pub(super) struct LightFanout {
    top: Option<SubChunkKey>,
    settled: u64,
    changed: [u64; 9],
    urgent: [u64; 9],
}

impl LightFanout {
    /// Coalesces a descending column batch, flushing first if a different column arrives.
    pub(super) fn add(
        &mut self,
        stream: &mut WorldStream,
        key: SubChunkKey,
        mut mask: u32,
        urgent: bool,
    ) {
        if self.top.is_some_and(|top| {
            top.chunk() != key.chunk()
                || !(0..i64::from(COLUMN_HEIGHTS)).contains(&(i64::from(top.y) - i64::from(key.y)))
        }) {
            self.flush(stream, Instant::now(), true);
        }
        let top = *self.top.get_or_insert(key);
        let y = COLUMN_HEIGHTS - (top.y - key.y);
        self.settled |= 1 << y;
        while mask != 0 {
            let i = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            let column = i / 9 * 3 + i % 3;
            let bit = 1 << (y - 1 + (i / 3 % 3) as i32);
            self.changed[column] |= bit;
            if urgent {
                self.urgent[column] |= bit;
            }
        }
    }

    /// Visits each overlapping halo once, in the first source's X/Y/Z order.
    fn visit_targets(&self, mut visit: impl FnMut(i32, i32, i32)) {
        let mut remaining = self.settled;
        let mut visited = 0_u64;
        while remaining != 0 {
            let center = remaining.ilog2();
            remaining ^= 1 << center;
            let band = 7_u64 << (center - 1);
            let fresh = band & !visited;
            visited |= band;
            for dx in -1..=1 {
                let mut heights = fresh;
                while heights != 0 {
                    let y = heights.trailing_zeros() as i32;
                    heights &= heights - 1;
                    for dz in -1..=1 {
                        visit(dx, y, dz);
                    }
                }
            }
        }
    }

    /// Each target sees the union of changed cells and the highest contributing priority.
    pub(super) fn flush(&mut self, stream: &mut WorldStream, now: Instant, notify: bool) {
        let Some(top) = self.top else { return };
        self.visit_targets(|dx, y, dz| {
            let Some(key) = offset_sub_chunk_key(top, [dx, y - COLUMN_HEIGHTS, dz]) else {
                return;
            };
            let column = ((dx + 1) * 3 + dz + 1) as usize;
            let bit = 1_u64 << y;
            if self.changed[column] & bit != 0 {
                stream.apply_light_target(key, now, self.urgent[column] & bit != 0);
            }
            if !notify || !stream.mesh.mesh_jobs.pending.contains_key(&key) {
                return;
            }
            stream
                .mesh
                .mesh_jobs
                .notify_deferred(RESIDENT_MESH_LANE, key);
            stream.mesh.mesh_jobs.refresh.wake_near(key);
            if stream.mesh.wait_profile.is_some() {
                for dy in -1..=1 {
                    if (1..=COLUMN_HEIGHTS).contains(&(y + dy))
                        && self.settled & (1 << (y + dy)) != 0
                        && let Some(source) =
                            offset_sub_chunk_key(top, [0, y - COLUMN_HEIGHTS + dy, 0])
                    {
                        stream.observe_mesh_arrival(key, now, Some(source));
                    }
                }
            }
        });
        *self = Self::default();
    }
}

/// Legacy synthetic completions specify only faces, including every intersection.
#[cfg(test)]
pub(super) fn synthetic_face_mask(faces: [bool; 6]) -> u32 {
    let mut mask = 0;
    for i in 0..27 {
        if [i / 9, i / 3 % 3, i % 3]
            .into_iter()
            .enumerate()
            .all(|(axis, step)| step == 1 || faces[2 * axis + step / 2])
        {
            mask |= 1 << i;
        }
    }
    mask
}

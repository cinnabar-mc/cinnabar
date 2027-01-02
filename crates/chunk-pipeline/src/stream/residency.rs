use {super::*, render_api::MAX_VIEW_RADIUS_CHUNKS};

impl WorldStream {
    pub(super) fn provisionally_rebase_for_local_teleport(&mut self, position: [f32; 3]) {
        let center = position.map(floor_to_i32);
        let destination = ChunkKey::new(
            self.authority.current_dimension(),
            center[0].div_euclid(16),
            center[2].div_euclid(16),
        );
        if self.column_is_active(destination) {
            return;
        }

        // Vanilla keeps chunk data across a teleport and drops only what the moved view no
        // longer covers, so overlap stays presented.
        let required = std::mem::take(&mut self.publisher.required_columns);
        self.publisher.center = Some(center);
        // The same resumable scan retires the old view before the next ordered commit.
        self.retention.retention_due = true;
        self.retention.retention_cursor = None;
        self.publisher.begin_local_rebase();
        // A column announced for the destination before this deferred rebase still belongs
        // to the provisional view.
        self.publisher.required_columns = required
            .into_iter()
            .filter(|key| self.column_is_data_interesting(*key))
            .collect();
        self.reset_light_column_waits();
    }

    /// Applies a committed local teleport's terrain scope and landing once.
    pub(super) fn apply_local_teleport_scope(&mut self, sequence: u64, position: [f32; 3]) {
        self.retention.local_player_chunk = None;
        self.provisionally_rebase_for_local_teleport(position);
        self.accept_landing_columns(sequence);
        self.reevaluate_chunk_retention();
    }

    /// Settles a local teleport deferred by the current ready pass before a later scope change.
    pub(super) fn apply_pending_local_teleport(&mut self) {
        if let Some((sequence, position)) = self.publisher.pending_local_teleport.take() {
            self.apply_local_teleport_scope(sequence, position);
        }
    }

    /// Stages a same-dimension snapshot without granting it terrain or request authority.
    pub(super) fn stage_early_column(
        &mut self,
        key: ChunkKey,
        snapshot: cohort::EarlyColumnSnapshot,
        sequence: Option<u64>,
    ) -> bool {
        if let Some(sequence) = sequence
            && key.dimension == self.current_dimension()
        {
            self.publisher.early_columns.insert(sequence, key, snapshot);
            return true;
        }
        false
    }

    /// Claims the current view, while leaving its unconfirmed edges eligible for a wider grant.
    pub(super) fn accept_landing_columns(&mut self, sequence: u64) {
        let mut early = std::mem::take(&mut self.publisher.early_columns);
        let mut claimed = std::mem::take(&mut self.retention.landing_columns);
        early.begin_landing(sequence);
        claimed.extend(early.take_matching(|key| self.column_is_data_interesting(key)));
        self.retention.landing_columns = claimed;
        self.publisher.early_columns = early;
        self.retention.retention_due |= !self.retention.landing_columns.is_empty();
    }

    /// Claims the publisher's current scope. A changed publisher also retains candidates
    /// near its new center for a player move that can arrive after the publisher update.
    pub(super) fn accept_publisher_columns(&mut self, cohort: ViewCohort, changed: bool) {
        let mut early = std::mem::take(&mut self.publisher.early_columns);
        early.scope_expanded = false;
        let view = ViewCohort {
            radius: self.active_radius_chunks(),
            ..cohort
        };
        self.retention
            .landing_columns
            .extend(early.take_matching(|key| view.contains_column(key.dimension, [key.x, key.z])));
        if changed {
            let radius = self
                .retained_radius()
                .map(|radius| radius.clamp(0, MAX_VIEW_RADIUS_CHUNKS));
            early
                .take_matching(|key| {
                    key.dimension != cohort.dimension
                        || !radius.is_some_and(|radius| {
                            chunk_in_view(radius, [key.x, key.z], cohort.center)
                        })
                })
                .for_each(drop);
        }
        self.publisher.early_columns = early;
        self.retention.retention_due |= !self.retention.landing_columns.is_empty();
    }

    /// Applies a claimed snapshot and its live changes in terrain order.
    fn apply_early_column(&mut self, column: cohort::EarlyColumn) {
        let key = column.key;
        if !self.column_is_data_interesting(key) {
            return;
        }
        match column.snapshot {
            cohort::EarlyColumnSnapshot::Request(event, decoded) => {
                self.apply_request_level_chunk(event, decoded, None);
                self.requests.fence_unsent_column(key);
            }
            cohort::EarlyColumnSnapshot::Inline(event, decoded) => {
                self.commit_inline_level_chunk(event, decoded, Vec::new(), key);
            }
            cohort::EarlyColumnSnapshot::Recovery(count) => {
                self.record_required_level_chunk(key);
                self.recover_full_column(key, count, None);
                self.requests.fence_unsent_column(key);
            }
        }
        self.apply_early_block_updates(column.blocks);
        self.queue_actor_block_syncs(column.actor_syncs);
        for (key, nbt) in column.entities {
            self.commit_live_block_entity(key, nbt);
        }
    }

    /// Applies the older snapshot before a live mutation or terrain read in an interesting column.
    pub(super) fn claim_early_column_for_mutation(&mut self, key: ChunkKey) {
        if let Some(column) = self.publisher.early_columns.remove(key) {
            self.apply_early_column(column);
        }
    }

    pub(super) fn sync_resident(&mut self, key: SubChunkKey) {
        if self.authority.terrain().sub_chunk(key).is_some() {
            self.residency.resident.insert(key);
            self.residency.known_air.remove(&key);
        } else {
            self.record_known_air(key);
        }
    }
    pub(super) fn record_known_air(&mut self, key: SubChunkKey) -> bool {
        let became_resident = self.residency.resident.insert(key);
        let became_known_air = self.residency.known_air.insert(key);
        if became_known_air {
            self.mesh.sections.forget_dependencies(key);
        }
        self.set_connectivity(key, Some(FaceConnectivity::all()));
        became_resident || became_known_air
    }
    /// Retires sections written before the active dimension had known bounds.
    pub(super) fn discard_outside_height(&mut self, range: DimensionRange) {
        let dimension = self.current_dimension();
        let mut stale = self
            .residency
            .resident
            .iter()
            .copied()
            .filter(|key| key.dimension == dimension && !range.contains_sub_chunk_y(key.y))
            .collect::<Vec<_>>();
        let now = Instant::now();
        stale.retain(|&key| {
            if self.authority.apply_all_air(key).is_err() {
                self.record_normalization_error(NormalizationErrorReason::BlockMutationFailure);
                return false;
            }
            self.actor_block_syncs.remove_section(key);
            self.reconcile_block_crack_column(key.chunk());
            self.residency.resident.remove(&key);
            self.residency.known_air.remove(&key);
            self.mesh.sections.retire(key);
            self.set_connectivity(key, None);
            // Removing the last section can drop full-detail membership before the scan finishes.
            self.mark_dirty_exact_ungated(key, now, false);
            true
        });
        if !stale.is_empty() {
            self.mark_changed_sources(stale, now);
        }
    }

    pub(super) fn evict_column(&mut self, key: ChunkKey) {
        self.evict_columns(BTreeSet::from([key]));
    }

    /// Retires authority in one pass, then releases packed columns through the host executor.
    /// Work scales with the retired columns and their neighbours, not with the whole view.
    pub(super) fn evict_columns(&mut self, columns: BTreeSet<ChunkKey>) {
        if columns.is_empty() {
            return;
        }
        #[cfg(feature = "tracy")]
        let _zone = tracing::info_span!("stream.evict_columns", columns = columns.len()).entered();
        self.retire_far_columns(&columns);
        self.actor_block_syncs.remove_columns(&columns);
        self.forget_near_drawn(&columns);
        let near = self.forget_full_detail_columns(&columns);
        self.note_far_unloaded(&columns);
        for &column in &columns {
            self.light_diagnostics.remove_column(column);
            self.lighting.waiters.remove_column(column);
            self.evict_block_crack_column(column);
            self.residency.loaded_columns.remove(&column);
            self.requests.collision_failures.remove(&column);
            self.retention.unmarked_neighbours.remove(&column);
            self.retention.edge_meshes.remove(&column);
        }
        self.requests.purge_columns(&columns);
        // A sorted, deduplicated Vec visits keys in the same ascending order a BTreeSet
        // would, without a node allocation per key on a full-view teleport.
        let mut changed = self.resident_keys_in_columns(&columns);
        // Capture acknowledged absence before detaching sources and pruning applied state.
        let mut skip_removals = changed
            .iter()
            .copied()
            .filter(|&key| self.has_settled_air_publication(key))
            .collect::<HashSet<_>>();
        let removing_all = changed.len() == self.residency.resident.len();
        for &column in &columns {
            if let Some(range) = self.authority.dimension_range(column.dimension) {
                for offset in 0..range.sub_chunk_count {
                    let key =
                        SubChunkKey::from_chunk(column, range.base_sub_chunk_y + offset as i32);
                    if self.authority.terrain().biome_storage(key).is_some() {
                        if !self.has_mesh_retirement_work(key) {
                            skip_removals.insert(key);
                        }
                        changed.push(key);
                    }
                }
            }
        }
        let (removed, retired) = {
            #[cfg(feature = "tracy")]
            let _zone = tracing::info_span!("stream.retire_authority").entered();
            self.authority.detach_chunks(&columns)
        };
        changed.extend(removed);
        changed.sort_unstable();
        changed.dedup();
        let old_connectivity_len = self.residency.connectivity.len();
        let retired_indexes = removing_all.then(|| {
            (
                self.residency.resident.retire(),
                self.residency.known_air.retire(),
                std::mem::take(&mut self.mesh.sections),
                std::mem::take(&mut self.residency.connectivity),
            )
        });
        // Taking every index above already retired each record; the sweep would visit
        // only empty maps.
        if !removing_all && !changed.is_empty() {
            // Records exist only for resident or known-air keys; keys that left residency
            // earlier retire their own records when their removal publishes.
            let retiring = columns
                .iter()
                .flat_map(|&column| self.residency.known_air.column(column).copied())
                .chain(changed.iter().copied())
                .collect::<Vec<_>>();
            for key in &retiring {
                self.residency.resident.remove(key);
                self.residency.known_air.remove(key);
                self.mesh.sections.retire(*key);
                if columns.len() == 1 {
                    self.residency.connectivity.remove(key);
                }
            }
            // Bulk retirement sweeps once; a resumable column avoids a whole-grid sweep.
            if columns.len() != 1 {
                self.residency
                    .connectivity
                    .retain(|key| !columns.contains(&key.chunk()));
            }
        }
        if self.residency.connectivity.len() != old_connectivity_len {
            self.bump_connectivity_generation();
        }
        if removing_all {
            self.reserve_connectivity_for_view();
        }
        let (light_dirty, mesh_dirty) = if removing_all {
            self.lighting.retire_all();
            Default::default()
        } else {
            self.surviving_neighbours_of(&changed)
        };
        let now = Instant::now();
        for key in changed {
            if !removing_all {
                self.lighting.remove_key(key);
            }
            // Removals publish whatever detail the column had, so no mesh outlives it.
            if !skip_removals.contains(&key) {
                self.mark_dirty_exact_ungated(key, now, false);
            }
        }
        for key in light_dirty {
            self.mark_light_dirty_exact_with_priority(key, false);
        }
        for key in mesh_dirty {
            self.invalidate_retirement_neighbour(key, now);
        }
        for column in near {
            self.release_connectivity(column);
        }
        // Settled air publishes no removal, so a column of it has none left to wait for.
        for &column in &columns {
            self.settle_leaving_column(column);
        }
        if !retired.is_empty() || retired_indexes.is_some() {
            #[cfg(feature = "tracy")]
            let _zone = tracing::info_span!("stream.retire_drop_dispatch").entered();
            workers::detach(move || {
                #[cfg(feature = "tracy")]
                let _zone = tracing::info_span!("stream.retired_drop").entered();
                drop((retired, retired_indexes));
            });
        }
    }

    /// Proves current air was acknowledged with no newer or unfinished mesh work.
    pub(super) fn has_settled_air_publication(&self, key: SubChunkKey) -> bool {
        self.is_mesh_clean(key)
            && self.mesh.sections.applied_generation(key).is_some()
            && !self.mesh.mesh_jobs.pending.contains_key(&key)
            && !self.mesh.mesh_jobs.in_flight.contains_key(&key)
            && self.terrain_removal_kind(key) == render_api::TerrainRemovalKind::Empty
    }

    /// Whether current air has published its removal, or its dirty revision still will. A
    /// neighbour's retirement cannot change that removal, so marking it again only repeats it.
    fn owns_air_publication(&self, key: SubChunkKey) -> bool {
        (self.mesh.revisions.dirty(key).is_some()
            || self.mesh.sections.applied_generation(key).is_some())
            && self.terrain_removal_kind(key) == render_api::TerrainRemovalKind::Empty
    }

    /// Checks section and publication ownership before eviction prunes it. Dirty revisions
    /// cover pending jobs and staged, queued or extracted output until acknowledgement;
    /// an in-flight predecessor can survive a newer acknowledgement.
    fn has_mesh_retirement_work(&self, key: SubChunkKey) -> bool {
        self.residency.resident.contains(&key)
            || self.authority.terrain().contains_sub_chunk(key)
            || self.mesh.revisions.dirty(key).is_some()
            || self.mesh.sections.applied_generation(key).is_some()
            || self.mesh.mesh_jobs.in_flight.contains_key(&key)
    }

    /// Even the closest points in the two columns are farther apart than draw distance.
    fn beyond_draw_distance(&self, column: ChunkKey) -> bool {
        let player = self.player_chunk();
        let dx = column.x.abs_diff(player.x).saturating_sub(1);
        let dz = column.z.abs_diff(player.z).saturating_sub(1);
        let radius = self
            .retention
            .requested_radius
            .or(self.retention.chunk_radius);
        radius.is_some_and(|radius| {
            let r = radius.unsigned_abs();
            dx > r || dz > r || dx * dx + dz * dz > r * r
        })
    }

    /// Leave published geometry in the retention margin alone until it can be drawn again.
    fn invalidate_retirement_neighbour(&mut self, key: SubChunkKey, now: Instant) {
        if self.retention.retention_due
            && self.retention.chunk_radius.is_some()
            && self.beyond_draw_distance(key.chunk())
            && self.mesh.sections.is_presented(key)
            && self.is_mesh_clean(key)
            && self.mesh_requires_geometry(key)
        {
            self.retention
                .edge_meshes
                .entry(key.chunk())
                .or_default()
                .insert(key.y);
        } else {
            self.invalidate_mesh_with_priority(key, now, false);
        }
    }

    /// Recheck one deferred column after retirements, including on a reversed crossing.
    fn revisit_edge_meshes(&mut self, now: Instant) -> bool {
        let Some((&column, _)) = self
            .retention
            .edge_meshes
            .range(column_scan::after(self.retention.edge_cursor))
            .next()
        else {
            self.retention.edge_cursor = None;
            return false;
        };
        self.retention.edge_cursor = Some(column);
        if !self.beyond_draw_distance(column)
            && let Some(heights) = self.retention.edge_meshes.remove(&column)
        {
            for y in heights {
                let key = SubChunkKey::from_chunk(column, y);
                if self.residency.resident.contains(&key) && self.mesh_requires_geometry(key) {
                    self.invalidate_mesh_with_priority(key, now, false);
                }
            }
        }
        true
    }

    /// Resident keys outside the removed columns that sample a removed key: face neighbours
    /// for light, and the full 3×3×3 neighbourhood for meshing. Every removed key belongs to
    /// a retired column, so only the eight surrounding columns can hold survivors. Air stays
    /// empty whatever surrounds it, and `unmarked_neighbours` wait for their pass.
    fn surviving_neighbours_of(
        &self,
        removed: &[SubChunkKey],
    ) -> (BTreeSet<SubChunkKey>, BTreeSet<SubChunkKey>) {
        let mut heights = BTreeMap::<ChunkKey, BTreeSet<i32>>::new();
        for key in removed {
            heights.entry(key.chunk()).or_default().insert(key.y);
        }
        let (mut light, mut mesh) = (BTreeSet::new(), BTreeSet::new());
        for (column, removed_heights) in &heights {
            for dx in -1_i32..=1 {
                for dz in -1_i32..=1 {
                    let (Some(x), Some(z)) = (column.x.checked_add(dx), column.z.checked_add(dz))
                    else {
                        continue;
                    };
                    if dx == 0 && dz == 0 {
                        continue;
                    }
                    let neighbour = ChunkKey::new(column.dimension, x, z);
                    if self.retention.unmarked_neighbours.contains(&neighbour) {
                        continue;
                    }
                    let face = dx == 0 || dz == 0;
                    for &key in self.residency.resident.column(neighbour) {
                        if face
                            && removed_heights.contains(&key.y)
                            && self.removal_can_change_light(
                                SubChunkKey::from_chunk(*column, key.y),
                                key,
                            )
                        {
                            light.insert(key);
                        }
                        let below = key.y.saturating_sub(1);
                        let above = key.y.saturating_add(1);
                        if removed_heights.range(below..=above).next().is_some()
                            && !self.owns_air_publication(key)
                        {
                            mesh.insert(key);
                        }
                    }
                }
            }
        }
        (light, mesh)
    }

    /// Relights and remeshes one column that retention left unmarked but ended up keeping.
    fn mark_kept_neighbour(&mut self, column: ChunkKey, now: Instant) {
        let keys = self
            .residency
            .resident
            .column(column)
            .copied()
            .collect::<Vec<_>>();
        for key in keys {
            self.mark_light_dirty_exact_with_priority(key, false);
            if !self.owns_air_publication(key) {
                self.invalidate_mesh_with_priority(key, now, false);
            }
        }
    }

    /// Marks a column incomplete, so its sections stop being required of near terrain.
    pub(super) fn unload_column(&mut self, column: ChunkKey) {
        self.residency.loaded_columns.remove(&column);
        self.near_drawn.requirement_changes.note(column);
    }

    /// Collects only the sections belonging to the columns being retired, each once.
    fn resident_keys_in_columns(&self, columns: &BTreeSet<ChunkKey>) -> Vec<SubChunkKey> {
        columns
            .iter()
            .flat_map(|column| self.residency.resident.column(*column).copied())
            .collect()
    }
    pub(super) fn evict_all_resident(&mut self) {
        self.light_diagnostics.columns.clear();
        self.retention.unsent_column_deadlines.clear();
        let mut columns = self.tracked_columns();
        columns.extend(self.requests.collision_failures.iter().copied());
        self.evict_columns(columns);
    }
    pub(super) fn tracked_columns(&self) -> BTreeSet<ChunkKey> {
        let mut columns = self.residency.loaded_columns.clone();
        columns.extend(self.requests.requested.keys().copied());
        columns.extend(self.residency.resident.columns());
        columns.extend(self.residency.known_air.columns());
        columns
    }
    /// Records the view radius the player asked the server for, in chunks. The render distance
    /// follows it whatever radius the server grants, and retention keeps at least that radius.
    pub fn set_requested_radius(&mut self, chunks: i32) {
        let chunks = chunks.clamp(0, MAX_VIEW_RADIUS_CHUNKS);
        if self.retention.requested_radius != Some(chunks) {
            self.retention.requested_radius = Some(chunks);
            if self.retention.chunk_radius.is_some() && !self.retention.edge_meshes.is_empty() {
                self.retention.edge_cursor = None;
                self.retention.retention_due = true;
            }
            self.reserve_connectivity_for_view();
            self.request_chunk_retention();
        }
    }

    /// The view radius the player last asked for, in chunks.
    #[must_use]
    pub const fn requested_radius(&self) -> Option<i32> {
        self.retention.requested_radius
    }

    /// Keep the requested grid while a grant is pending and either side's wider view afterward.
    pub(super) fn retained_radius(&self) -> Option<i32> {
        self.retention
            .chunk_radius
            .max(self.retention.requested_radius)
    }

    /// Bound early ingress by the device maximum until settings, a publisher or a teleport arrives.
    fn data_grid_radius(&self) -> Option<i32> {
        self.retained_radius().or_else(|| {
            (self.publisher.radius_chunks.is_none() && !self.publisher.provisional_rebase)
                .then_some(i32::from(render_api::MAX_DEVICE_VIEW_DISTANCE_CHUNKS))
        })
    }

    /// Reports whether the retention grid keeps `column`: the local
    /// player's view plus the server's published scope. The server does not
    /// resend a column it still publishes, so dropping one here leaves a
    /// permanent hole until the server's own view leaves and returns.
    fn retention_keeps_column(&self, column: ChunkKey, center: ChunkKey, radius: i32) -> bool {
        column.dimension == center.dimension
            && (chunk_in_view(radius, [column.x, column.z], [center.x, center.z])
                || (self.publisher.center.is_some()
                    && self.publisher.radius_chunks.is_some()
                    && self.column_is_active(column)))
    }

    /// Retires columns outside the player grid and the server's published scope,
    /// skipping each retained row interior, then marks each kept column still left unmarked.
    /// Polls resume between columns; no later ordered commit passes unfinished retention.
    pub(super) fn reevaluate_chunk_retention(&mut self) -> bool {
        let grid_radius = self.data_grid_radius();
        if grid_radius.is_none() && !self.retention.retention_due {
            return false;
        }
        let radius = grid_radius.unwrap_or_else(|| self.active_radius_chunks());
        let center = if grid_radius.is_some() {
            self.player_chunk()
        } else {
            let center = self
                .publisher
                .center
                .expect("an unconfirmed rebase has a publisher centre");
            ChunkKey::new(
                self.current_dimension(),
                center[0].div_euclid(16),
                center[2].div_euclid(16),
            )
        };
        let changed = self.retention.last_retention_center != Some(center)
            || self.retention.last_retention_radius != grid_radius;
        if !changed && !self.retention.retention_due {
            return false;
        }
        #[cfg(feature = "tracy")]
        let _zone = tracing::info_span!("stream.retention").entered();
        if changed {
            self.retention.edge_cursor = None;
            self.retention.last_retention_center = Some(center);
            self.retention.last_retention_radius = grid_radius;
            self.retention.retention_cursor = None;
            self.retention.retention_due = true;
            if let Some(radius) = grid_radius {
                self.retention.landing_columns.extend(
                    self.publisher
                        .early_columns
                        .take_player_grid(center, radius),
                );
            }
        }
        let mut items = 0;
        while !self.maintenance_should_yield(items) {
            let started = Instant::now();
            #[cfg(feature = "tracy")]
            let _item =
                tracing::info_span!("stream.service_item_max", kind = "retention").entered();
            let Some(column) = self.next_retention_column() else {
                if let Some(kept) = self.retention.unmarked_neighbours.pop_first() {
                    self.mark_kept_neighbour(kept, started);
                    self.finish_maintenance_item(started);
                    items += 1;
                    continue;
                }
                if self.revisit_edge_meshes(started) {
                    self.finish_maintenance_item(started);
                    items += 1;
                    continue;
                }
                if let Some(column) = self.retention.landing_columns.pop_front() {
                    self.apply_early_column(column);
                    self.finish_maintenance_item(started);
                    items += 1;
                    continue;
                }
                self.retention.retention_due = false;
                self.retention.retention_cursor = None;
                break;
            };
            let player_retains = |column: ChunkKey| {
                column.dimension == center.dimension
                    && chunk_in_view(radius, [column.x, column.z], [center.x, center.z])
            };
            let retained = |column: ChunkKey| {
                if grid_radius.is_some() {
                    self.retention_keeps_column(column, center, radius)
                } else {
                    self.column_is_data_interesting(column)
                }
            };
            if retained(column) {
                let last = if grid_radius.is_none() {
                    column_scan::row_span(
                        center,
                        radius + world::CHUNK_VIEW_SLACK,
                        column.x,
                        retained,
                    )
                    .expect("a retained column has a retained row")
                    .1
                } else if player_retains(column) {
                    column_scan::row_span(
                        center,
                        radius + world::CHUNK_VIEW_SLACK,
                        column.x,
                        player_retains,
                    )
                    .expect("a retained column has a retained row")
                    .1
                } else {
                    // Retained only by the publisher scope. The two grids can be
                    // disjoint, so visit each such column instead of skipping a row.
                    column.z
                };
                self.retention.retention_cursor =
                    Some(ChunkKey::new(column.dimension, column.x, last));
            } else {
                let unvisited = [(0, 1), (1, -1), (1, 0), (1, 1)]
                    .into_iter()
                    .filter_map(|(dx, dz)| {
                        Some(ChunkKey::new(
                            column.dimension,
                            column.x.checked_add(dx)?,
                            column.z.checked_add(dz)?,
                        ))
                    })
                    .filter(|&neighbour| {
                        !retained(neighbour)
                            && self.residency.resident.column(neighbour).next().is_some()
                    })
                    .collect::<Vec<_>>();
                self.retention.retention_cursor = Some(column);
                self.light_diagnostics.columns.remove(&column);
                if self.publisher.required_columns.remove(&column) {
                    self.settle_light_column(column);
                }
                self.retention.unsent_column_deadlines.remove(&column);
                self.requests.collision_failures.remove(&column);
                self.requests.unencodable.remove(&column);
                if self.residency.loaded_columns.contains(&column)
                    || self.requests.requested.contains_key(&column)
                    || self.residency.resident.column(column).next().is_some()
                    || self.residency.known_air.column(column).next().is_some()
                {
                    self.retention.unmarked_neighbours.extend(unvisited);
                    #[cfg(feature = "tracy")]
                    let _zone = tracing::info_span!("stream.retention_item", ?column).entered();
                    self.evict_column(column);
                }
            }
            self.finish_maintenance_item(started);
            items += 1;
        }
        changed
    }

    /// Merges live column indexes without allocating a union or visiting resident sections.
    fn next_retention_column(&self) -> Option<ChunkKey> {
        let bounds = column_scan::after(self.retention.retention_cursor);
        [
            self.residency.loaded_columns.range(bounds).next().copied(),
            self.publisher
                .required_columns
                .range(bounds)
                .next()
                .copied(),
            self.requests
                .requested
                .range(bounds)
                .next()
                .map(|(key, _)| *key),
            self.requests
                .collision_failures
                .range(bounds)
                .next()
                .copied(),
            self.retention
                .unsent_column_deadlines
                .range(bounds)
                .next()
                .map(|(key, _)| *key),
            self.light_diagnostics
                .columns
                .range(bounds)
                .next()
                .map(|(key, _)| *key),
            self.residency
                .resident
                .next_column(self.retention.retention_cursor),
            self.residency
                .known_air
                .next_column(self.retention.retention_cursor),
        ]
        .into_iter()
        .flatten()
        .min()
    }
    /// Retains terrain around completed local physics without changing the last server position.
    /// Rejects stale owners and any physics that has not yet applied a committed spatial control.
    pub fn retain_for_local_player(
        &mut self,
        actor_session_id: u64,
        dimension: i32,
        dimension_epoch: u64,
        position: [f32; 3],
    ) -> bool {
        if actor_session_id != self.authority.actor_session_id()
            || dimension != self.authority.current_dimension()
            || dimension_epoch != self.authority.form_dimension_epoch()
            || !position.into_iter().all(f32::is_finite)
            || self.authority.has_pending_spatial_control()
        {
            return false;
        }
        self.retention.local_player_chunk = Some(ChunkKey::new(
            dimension,
            floor_to_i32(position[0]).div_euclid(16),
            floor_to_i32(position[2]).div_euclid(16),
        ));
        self.request_chunk_retention()
    }

    /// Retains terrain around the committed server position while no local physics owns the player.
    pub fn retain_for_server_position(&mut self) -> bool {
        self.retention.local_player_chunk = None;
        self.request_chunk_retention()
    }

    /// Re-evaluates retention now, or, for a stream its between-frames service polls, marks it
    /// due so the terrain eviction runs before the next commit or poll, usually on the service.
    /// Returns whether the retained grid changed.
    fn request_chunk_retention(&mut self) -> bool {
        if !self.budget.between_frames_service {
            return self.reevaluate_chunk_retention();
        }
        let Some(radius) = self.data_grid_radius() else {
            return false;
        };
        let center = self.player_chunk();
        if self.retention.last_retention_center == Some(center)
            && self.retention.last_retention_radius == Some(radius)
        {
            return false;
        }
        self.retention.retention_due = true;
        self.retire_dropped_requests(center, radius);
        true
    }

    /// The frame flushes requests before a deferred eviction runs, so requests the new grid
    /// and published scope drop retire now. A column holding only requests evicts whole, as
    /// no terrain work is deferred for it; one holding terrain loses only its requests until
    /// the eviction.
    fn retire_dropped_requests(&mut self, center: ChunkKey, radius: i32) {
        let (request_only, with_terrain): (BTreeSet<_>, BTreeSet<_>) = self
            .requests
            .requested
            .keys()
            .copied()
            .filter(|key| !self.retention_keeps_column(*key, center, radius))
            .partition(|column| {
                !self.residency.loaded_columns.contains(column)
                    && self.residency.resident.column(*column).next().is_none()
                    && self.residency.known_air.column(*column).next().is_none()
            });
        self.evict_columns(request_only);
        self.requests.purge_columns(&with_terrain);
    }

    /// Runs a retention re-evaluation deferred by [`Self::request_chunk_retention`].
    pub(super) fn apply_due_chunk_retention(&mut self) {
        if self.retention.retention_due {
            self.reevaluate_chunk_retention();
        }
    }

    /// Local physics advances the player grid between server corrections.
    pub(super) fn player_chunk(&self) -> ChunkKey {
        if let Some(chunk) = self.retention.local_player_chunk {
            return chunk;
        }
        let position = self.authority.resolved_server_position().position;
        ChunkKey::new(
            self.authority.current_dimension(),
            floor_to_i32(position[0]).div_euclid(16),
            floor_to_i32(position[2]).div_euclid(16),
        )
    }
    pub(super) fn active_radius_chunks(&self) -> i32 {
        match (self.publisher.radius_chunks, self.retention.chunk_radius) {
            (Some(publisher), Some(chunk)) => publisher.min(chunk),
            (Some(radius), None) | (None, Some(radius)) => radius,
            (None, None) => render_api::UNGRANTED_VIEW_RADIUS_CHUNKS,
        }
        .clamp(0, MAX_VIEW_RADIUS_CHUNKS)
    }

    /// The publisher centre the current scope will have once a deferred teleport is applied.
    fn publisher_center_for_interest(&self) -> Option<[i32; 3]> {
        let center = self.publisher.center?;
        let Some((_, position)) = self.publisher.pending_local_teleport else {
            return Some(center);
        };
        let pending = position.map(floor_to_i32);
        let radius = u64::try_from(self.active_radius_chunks()).unwrap_or(0);
        let center_x = center[0].div_euclid(16);
        let center_z = center[2].div_euclid(16);
        let destination_active = i64::from(pending[0].div_euclid(16)).abs_diff(i64::from(center_x))
            <= radius
            && i64::from(pending[2].div_euclid(16)).abs_diff(i64::from(center_z)) <= radius;
        Some(if destination_active { center } else { pending })
    }

    pub(super) fn column_is_active(&self, key: ChunkKey) -> bool {
        if key.dimension != self.authority.current_dimension() {
            return false;
        }
        let Some(center) = self.publisher_center_for_interest() else {
            return true;
        };
        let radius = u64::try_from(self.active_radius_chunks()).unwrap_or(0);
        let center_x = center[0].div_euclid(16);
        let center_z = center[2].div_euclid(16);
        i64::from(key.x).abs_diff(i64::from(center_x)) <= radius
            && i64::from(key.z).abs_diff(i64::from(center_z)) <= radius
    }
    /// Inbound data can belong to the publisher scope or the player's moving grid.
    pub(super) fn column_is_data_interesting(&self, key: ChunkKey) -> bool {
        if key.dimension != self.authority.current_dimension() {
            return false;
        }
        self.column_is_active(key)
            || self.data_grid_radius().is_some_and(|radius| {
                let player = self.player_chunk();
                chunk_in_view(
                    radius.clamp(0, MAX_VIEW_RADIUS_CHUNKS),
                    [key.x, key.z],
                    [player.x, player.z],
                )
            })
    }
    /// Drops deadlines outside the current retained view and publisher scope.
    pub(super) fn prune_column_deadlines(&mut self) {
        self.retention.unsent_column_deadlines =
            std::mem::take(&mut self.retention.unsent_column_deadlines)
                .into_iter()
                .filter(|(key, _)| self.column_is_data_interesting(*key))
                .collect();
    }

    /// Starts or renews the wait for columns the server has not sent around `column`.
    /// Call before `column` is loaded or requested: only its first arrival renews, so re-sends
    /// and distant columns never prolong a wait.
    pub(super) fn record_column_arrival(&mut self, column: ChunkKey, now: Instant) {
        let first = !self.residency.loaded_columns.contains(&column)
            && !self.requests.requested.contains_key(&column);
        // A mesh waits on adjacent columns, so its other neighbours are up to two from the gap.
        let reach = if first { 2 } else { 1 };
        let deadline = now + UNSENT_COLUMN_GRACE;
        for dx in -reach..=reach {
            for dz in -reach..=reach {
                let Some((x, z)) = column.x.checked_add(dx).zip(column.z.checked_add(dz)) else {
                    continue;
                };
                let nearby = ChunkKey::new(column.dimension, x, z);
                if !self.column_is_data_interesting(nearby) {
                    continue;
                }
                let wait = self
                    .retention
                    .unsent_column_deadlines
                    .entry(nearby)
                    .or_insert(deadline);
                if first {
                    *wait = deadline;
                }
            }
        }
    }

    /// Whether the server still owes `key`: it is in range and unknown, and either requested or
    /// in an unsent column whose local deadline has not elapsed.
    /// This retained timeout fallback is provisional; vanilla requires eligible columns.
    #[cfg(test)]
    pub(super) fn sub_chunk_is_due(&self, key: SubChunkKey, now: Instant) -> bool {
        self.sub_chunk_is_due_in(key, || self.column_due(key.chunk(), now))
    }

    /// [`Self::sub_chunk_is_due`] with the column's facts supplied, so keys sharing a column
    /// read them once; `column` runs only when the key's own state does not decide.
    pub(super) fn sub_chunk_is_due_in(
        &self,
        key: SubChunkKey,
        column: impl FnOnce() -> ColumnDue,
    ) -> bool {
        if self.light_source_is_known(key) {
            return false;
        }
        let Some(range) = self.authority.dimension_range(key.dimension) else {
            return false;
        };
        let end = range
            .base_sub_chunk_y
            .saturating_add(i32::try_from(range.sub_chunk_count).unwrap_or(i32::MAX));
        if key.y < range.base_sub_chunk_y || key.y >= end {
            return false;
        }
        self.requests.is_expected(key) || column().unsent_owes
    }

    /// The column facts [`Self::sub_chunk_is_due`] reads once a key's own state is undecided.
    pub(super) fn column_due(&self, column: ChunkKey, now: Instant) -> ColumnDue {
        let loaded = self.residency.loaded_columns.contains(&column);
        let requested = self.requests.requested.contains_key(&column);
        let unsent_owes = !loaded
            && !requested
            && self
                .retention
                .unsent_column_deadlines
                .get(&column)
                .is_some_and(|deadline| now < *deadline)
            && self.column_is_data_interesting(column)
            && self.publisher.cohort.is_none_or(|cohort| {
                let dx = i64::from(column.x) - i64::from(cohort.center[0]);
                let dz = i64::from(column.z) - i64::from(cohort.center[1]);
                let radius = i64::from(cohort.radius);
                dx * dx + dz * dz <= radius * radius
            });
        ColumnDue {
            loaded,
            requested,
            unsent_owes,
        }
    }
}

/// One column's residency facts for deciding whether its sections are still owed.
#[derive(Debug, Clone, Copy)]
pub(super) struct ColumnDue {
    loaded: bool,
    requested: bool,
    /// Unloaded and unrequested, yet inside its unsent-column grace window.
    unsent_owes: bool,
}

impl ColumnDue {
    /// Loaded with nothing outstanding: none of its sections can be owed.
    pub(super) const fn settled(self) -> bool {
        self.loaded && !self.requested
    }
}

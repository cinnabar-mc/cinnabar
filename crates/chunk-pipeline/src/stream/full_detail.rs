//! Full-detail radius: only columns near the player are lit, meshed and uploaded; the rest
//! keep their block data and are drawn by far terrain from their summaries.
//!
//! A column with resident data is promoted when it comes within the radius and demoted once
//! it is more than [`FULL_DETAIL_HYSTERESIS_CHUNKS`] past it. Both hand-overs are two-phase:
//! promotion remeshes the column and near terrain takes it only when every mesh is published;
//! demotion re-summarises it and keeps its meshes until far terrain reports its tile built
//! ([`WorldStream::finish_far_handoff`]), and only then withdraws them.

use super::*;

/// Columns stay full-detail this many chunks past the radius before they are demoted, so
/// walking along the boundary does not remesh the same columns back and forth.
pub const FULL_DETAIL_HYSTERESIS_CHUNKS: i32 = 2;

#[derive(Default)]
pub(super) struct FullDetail {
    /// `None` meshes every column, as without far terrain.
    radius: Option<i32>,
    centre: Option<ChunkKey>,
    /// Columns within the radius, plus those not yet past the hysteresis band.
    columns: HashSet<ChunkKey>,
    /// Derived from membership by `insert_column` and `remove_column` only.
    ordered_columns: BTreeSet<ChunkKey>,
    /// Membership eligibility and unfinished refresh work during interrupted restoration.
    checkpoint: Option<DetailCheckpoint>,
    /// Near-drawn columns past the band, still meshed until far terrain covers them.
    handoffs: BTreeMap<ChunkKey, Handoff>,
    /// Every handoff, plus withdrawn columns until the renderer has given up their meshes, which
    /// it still draws while they fade, and returning ones until it has their new meshes.
    leaving: crate::culling::KeptColumns,
    /// The radius changed and its scan has not visited every column yet.
    limit_changing: bool,
    scan: Option<DetailScan>,
    /// The first limit must also visit columns that were drawn without one.
    scan_residents: bool,
    /// Columns drawn without a limit remain active until the scan reaches them.
    initial_generation: Option<u64>,
    /// Original unlimited members before this frontier have already been classified.
    initial_cursor: Option<ChunkKey>,
    demotion_cursor: Option<ChunkKey>,
}

/// Keeps recent residents eligible without forgetting their unfinished refresh.
#[derive(Clone, Copy)]
struct DetailCheckpoint {
    /// Residents present at the latest cancellation may keep cached membership.
    eligible_generation: u64,
    /// Residents newer than the first cancellation still need a full refresh.
    refresh_generation: u64,
}

struct DetailScan {
    demoting: bool,
    entering: Option<column_scan::EnteringColumns>,
}

#[derive(Clone, Copy)]
struct Handoff {
    /// Summaries issued after this generation saw the column's blocks since it left or last
    /// changed.
    after: u64,
    delivered: bool,
}

impl FullDetail {
    /// Starts over, keeping only what the renderer still draws. Returns the rest to be dropped.
    fn restart(&mut self) -> Self {
        let mut retired = std::mem::take(self);
        self.leaving = std::mem::take(&mut retired.leaving);
        retired
    }

    /// Adds membership and its resumable scan index together.
    fn insert_column(&mut self, column: ChunkKey) {
        if self.columns.insert(column) {
            self.ordered_columns.insert(column);
        }
    }

    /// Removes membership and its resumable scan index together.
    fn remove_column(&mut self, column: ChunkKey) {
        if self.columns.remove(&column) {
            self.ordered_columns.remove(&column);
        }
    }

    /// True when `column` is meshed and uploaded; every column is without a radius.
    pub(super) fn wants_mesh(&self, column: ChunkKey, resident: &ColumnSubChunkSet) -> bool {
        self.radius.is_none()
            || self.contains_column(column, resident)
            || self.handoffs.contains_key(&column)
    }

    /// Includes unvisited columns that were full detail when the first limit was requested.
    fn contains_column(&self, column: ChunkKey, resident: &ColumnSubChunkSet) -> bool {
        (self.columns.contains(&column)
            && self.checkpoint.is_none_or(|checkpoint| {
                resident.existed_at(column, checkpoint.eligible_generation)
            }))
            || (self.initial_cursor.is_none_or(|cursor| column > cursor)
                && self
                    .initial_generation
                    .is_some_and(|generation| resident.existed_at(column, generation)))
    }
}

impl WorldStream {
    /// Whether a changed limit still decides mesh eligibility by column age, which changes
    /// without any one column being visited.
    pub(super) fn detail_membership_settling(&self) -> bool {
        self.full_detail.initial_generation.is_some() || self.full_detail.checkpoint.is_some()
    }

    /// Reports maintenance that needs another slice even without worker completions.
    pub(super) fn has_pending_full_detail(&self) -> bool {
        self.full_detail.scan.is_some()
            || self.full_detail.scan_residents
            || (self.full_detail.radius.is_some()
                && self.full_detail.centre != Some(self.player_chunk()))
    }

    /// Limits lighting, meshing and uploads to columns within `radius` chunks of the player;
    /// `None` restores full detail everywhere.
    pub fn set_full_detail_radius(&mut self, radius: Option<i32>) {
        let radius = radius.map(|radius| radius.max(1));
        if self.full_detail.radius == radius {
            return;
        }
        if self.full_detail.radius.is_none()
            && !self.full_detail.scan_residents
            && self.full_detail.scan.is_none()
        {
            let retired = self.full_detail.restart();
            if !retired.columns.is_empty() || !retired.handoffs.is_empty() {
                workers::detach(move || drop(retired));
            }
            self.full_detail.initial_generation = Some(self.residency.resident.column_generation());
        } else if self.full_detail.radius.is_none() {
            let generation = self.residency.resident.column_generation();
            let checkpoint = self.full_detail.checkpoint.get_or_insert(DetailCheckpoint {
                eligible_generation: generation,
                refresh_generation: generation,
            });
            checkpoint.eligible_generation = generation;
        }
        // The radius decides mesh eligibility for every column at once.
        self.near_drawn.requirement_changes.reset();
        self.full_detail.demotion_cursor = None;
        self.full_detail.scan_residents |= radius.is_none() || self.full_detail.radius.is_none();
        self.full_detail.radius = radius;
        self.full_detail.limit_changing = true;
        self.bump_connectivity_generation();
        self.reserve_connectivity_for_view();
        self.full_detail.centre = None;
        self.full_detail.scan = None;
        if !self.budget.between_frames_service {
            self.reevaluate_full_detail();
        }
    }

    /// The full-detail radius in effect, if any.
    #[must_use]
    pub const fn full_detail_radius(&self) -> Option<i32> {
        self.full_detail.radius
    }

    /// Whether a changed radius is still being applied, so columns await promotion or withdrawal.
    pub(super) const fn full_detail_limit_changing(&self) -> bool {
        self.full_detail.limit_changing
    }

    /// Columns the renderer may still draw on their way out of near terrain.
    pub(super) const fn leaving_columns(&self) -> &crate::culling::KeptColumns {
        &self.full_detail.leaving
    }

    /// Every section height of a dimension, loaded or not.
    fn section_heights(&self, dimension: i32) -> std::ops::Range<i32> {
        self.dimension_range(dimension).map_or(0..0, |range| {
            let base = range.base_sub_chunk_y;
            base..base.saturating_add(i32::try_from(range.sub_chunk_count).unwrap_or(i32::MAX))
        })
    }

    /// Starts or ends the protection of a column on its way out of near terrain.
    fn set_leaving(&mut self, column: ChunkKey, leaving: bool) {
        let changed = if leaving {
            let heights = self.section_heights(column.dimension);
            self.full_detail.leaving.insert(column, heights)
        } else {
            self.full_detail.leaving.remove(column)
        };
        if changed {
            self.bump_connectivity_generation();
        }
    }

    /// Ends a column's protection once it is not handing over and the renderer has acknowledged
    /// all it was sent: removals, which it applies only after the meshes have faded, or the new
    /// meshes of a column that came back.
    pub(super) fn settle_leaving_column(&mut self, column: ChunkKey) {
        if self.full_detail.leaving.contains(column)
            && !self.full_detail.handoffs.contains_key(&column)
            && self
                .section_heights(column.dimension)
                .map(|y| SubChunkKey::from_chunk(column, y))
                .all(|key| self.mesh.revisions.dirty(key).is_none())
        {
            self.set_leaving(column, false);
        }
    }

    /// True when `column` is meshed and uploaded; every column is without a radius.
    pub(super) fn wants_mesh(&self, column: ChunkKey) -> bool {
        self.full_detail
            .wants_mesh(column, &self.residency.resident)
    }

    /// Light is solved one column past full detail, so edge meshes sample current light.
    pub(super) fn wants_light(&self, column: ChunkKey) -> bool {
        self.borders_full_detail(column)
    }

    /// True within or beside full detail, leaving out columns on their way out of it.
    pub(super) fn borders_full_detail(&self, column: ChunkKey) -> bool {
        self.full_detail.radius.is_none()
            || (-1..=1).any(|dx| {
                (-1..=1).any(|dz| {
                    self.full_detail.contains_column(
                        ChunkKey::new(
                            column.dimension,
                            column.x.saturating_add(dx),
                            column.z.saturating_add(dz),
                        ),
                        &self.residency.resident,
                    )
                })
            })
    }

    /// Promotes and demotes columns when the player's column or the radius changes.
    pub(super) fn reevaluate_full_detail(&mut self) {
        if self.full_detail.radius.is_none()
            && !self.full_detail.scan_residents
            && self.full_detail.scan.is_none()
        {
            return;
        }
        let centre = self.player_chunk();
        if self.full_detail.centre.is_none()
            || (self.full_detail.radius.is_some() && self.full_detail.centre != Some(centre))
        {
            let previous = self
                .full_detail
                .scan
                .is_none()
                .then(|| {
                    self.full_detail
                        .centre
                        .zip(self.full_detail.radius)
                        .map(|(centre, radius)| column_scan::Disk { centre, radius })
                })
                .flatten();
            self.full_detail.centre = Some(centre);
            self.full_detail.demotion_cursor = None;
            self.full_detail.scan = Some(DetailScan {
                demoting: true,
                entering: self.full_detail.radius.map(|radius| {
                    column_scan::EnteringColumns::new(
                        column_scan::Disk { centre, radius },
                        previous,
                    )
                }),
            });
        }
        let Some(mut scan) = self.full_detail.scan.take() else {
            return;
        };
        #[cfg(feature = "tracy")]
        let _zone = tracing::info_span!("stream.full_detail").entered();
        let mut items = 0;
        while !self.maintenance_should_yield(items) {
            let started = Instant::now();
            #[cfg(feature = "tracy")]
            let _item =
                tracing::info_span!("stream.service_item_max", kind = "full_detail").entered();
            if scan.demoting {
                let column = self.next_detail_column();
                let Some(column) = column else {
                    scan.demoting = false;
                    self.full_detail.scan_residents = false;
                    if self.detail_membership_settling() {
                        self.near_drawn.requirement_changes.reset();
                    }
                    self.full_detail.initial_generation = None;
                    self.full_detail.initial_cursor = None;
                    self.full_detail.demotion_cursor = None;
                    self.clear_detail_checkpoint();
                    continue;
                };
                let initial_member = self
                    .full_detail
                    .contains_column(column, &self.residency.resident);
                let needs_refresh = !initial_member
                    || self.full_detail.handoffs.contains_key(&column)
                    || self.full_detail.checkpoint.is_some_and(|checkpoint| {
                        !self
                            .residency
                            .resident
                            .existed_at(column, checkpoint.refresh_generation)
                    });
                self.full_detail.demotion_cursor = Some(column);
                if self.full_detail.initial_generation.is_some() {
                    self.full_detail.initial_cursor =
                        self.full_detail.initial_cursor.max(Some(column));
                }
                if let Some(radius) = self.full_detail.radius {
                    let disk = column_scan::Disk {
                        centre,
                        radius: radius.saturating_add(FULL_DETAIL_HYSTERESIS_CHUNKS),
                    };
                    let active = initial_member || self.column_has_published_mesh(column);
                    if !active {
                        self.full_detail.remove_column(column);
                        self.withdraw_full_detail_column(column);
                    }
                    if active && disk.contains(column) {
                        if self.full_detail.scan_residents
                            || self.full_detail.handoffs.contains_key(&column)
                        {
                            if needs_refresh {
                                self.promote_full_detail_column(column);
                            } else {
                                self.full_detail.insert_column(column);
                                self.connect_air_around(column);
                            }
                        } else {
                            let (_, last) = disk.row(column.x).expect("a kept column has a row");
                            let row_end = ChunkKey::new(column.dimension, column.x, last);
                            let next_handoff = self
                                .full_detail
                                .handoffs
                                .range((
                                    std::ops::Bound::Excluded(column),
                                    std::ops::Bound::Included(row_end),
                                ))
                                .next();
                            self.full_detail.demotion_cursor =
                                Some(next_handoff.map_or(row_end, |(next, _)| {
                                    ChunkKey::new(next.dimension, next.x, next.z - 1)
                                }));
                        }
                    } else if active {
                        self.full_detail.remove_column(column);
                        if !self.full_detail.handoffs.contains_key(&column) {
                            self.demote_full_detail_column(column);
                        }
                    }
                } else {
                    if needs_refresh {
                        self.refresh_full_detail_column(column);
                        self.full_detail.handoffs.remove(&column);
                        self.settle_leaving_column(column);
                    }
                    self.connect_air(column);
                    self.full_detail.insert_column(column);
                }
            } else if let Some(column) = scan.entering.as_mut().and_then(Iterator::next) {
                if !self.full_detail.columns.contains(&column) {
                    self.promote_full_detail_column(column);
                }
            } else {
                if std::mem::take(&mut self.full_detail.limit_changing) {
                    self.bump_connectivity_generation();
                }
                if self.full_detail.radius.is_none() {
                    let retired = self.full_detail.restart();
                    workers::detach(move || drop(retired));
                    self.full_detail.centre = Some(centre);
                }
                return;
            }
            self.finish_maintenance_item(started);
            items += 1;
        }
        self.full_detail.scan = Some(scan);
    }

    /// Ends membership by age. Members newer than the checkpoint count as near terrain only from
    /// now on, so their air joins the cave graph here.
    fn clear_detail_checkpoint(&mut self) {
        let Some(checkpoint) = self.full_detail.checkpoint.take() else {
            return;
        };
        let resident = &self.residency.resident;
        let joining: Vec<_> = self
            .full_detail
            .columns
            .iter()
            .filter(|column| !resident.existed_at(**column, checkpoint.eligible_generation))
            .copied()
            .collect();
        for column in joining {
            self.connect_air_around(column);
        }
    }

    /// Visits indexed detail and handoffs; initial limits also visit resident columns.
    fn next_detail_column(&self) -> Option<ChunkKey> {
        let cursor = self.full_detail.demotion_cursor;
        let resident = if self.full_detail.scan_residents || self.full_detail.radius.is_none() {
            self.residency.resident.next_column(cursor)
        } else {
            None
        };
        if self.full_detail.radius.is_none() {
            return resident;
        }
        self.full_detail
            .ordered_columns
            .range(column_scan::after(cursor))
            .next()
            .copied()
            .into_iter()
            .chain(
                self.full_detail
                    .handoffs
                    .range(column_scan::after(cursor))
                    .next()
                    .map(|(column, _)| *column),
            )
            .chain(resident)
            .min()
    }

    /// Restores ordinary detail and relights neighbours newly needed by its mesh halo.
    fn promote_full_detail_column(&mut self, column: ChunkKey) {
        let unlit: Vec<_> = neighbourhood(column)
            .filter(|neighbour| !self.wants_light(*neighbour))
            .collect();
        self.full_detail.insert_column(column);
        self.full_detail.handoffs.remove(&column);
        self.refresh_full_detail_column(column);
        self.settle_leaving_column(column);
        self.connect_air_around(column);
        for neighbour in unlit {
            if !self.wants_mesh(neighbour) {
                let keys: Vec<_> = self.residency.resident.column(neighbour).copied().collect();
                for key in keys {
                    self.mark_light_dirty_exact_with_priority(key, false);
                }
            }
        }
    }

    /// Relights every section a column already holds and remeshes those not yet published as air.
    fn refresh_full_detail_column(&mut self, column: ChunkKey) {
        let keys: Vec<SubChunkKey> = self
            .residency
            .resident
            .column(column)
            .chain(self.residency.known_air.column(column))
            .copied()
            .collect();
        self.mark_unchanged_sources(keys, Instant::now());
        // Removals queued while the column was far may still await credit.
        self.prioritize_air_column(column);
        self.note_near_drawn(column);
    }

    /// Starts handing a column to far terrain: one with any mesh on screen is re-summarised
    /// and keeps its meshes until [`WorldStream::finish_far_handoff`]; one with none is
    /// withdrawn now, as nothing near draws it.
    fn demote_full_detail_column(&mut self, column: ChunkKey) {
        if self.column_has_published_mesh(column) {
            let handoff = self.pending_handoff();
            self.full_detail.handoffs.insert(column, handoff);
            self.connect_air_around(column);
            self.set_leaving(column, true);
            self.note_far_column_complete(column);
        } else {
            self.withdraw_full_detail_column(column);
        }
    }

    /// Finds near geometry even if an interrupted restoration has not recorded membership.
    fn column_has_published_mesh(&self, column: ChunkKey) -> bool {
        self.near_drawn_contains(column)
            || self
                .residency
                .resident
                .column(column)
                .chain(self.residency.known_air.column(column))
                .any(|key| self.mesh.sections.is_presented(*key))
    }

    /// Queues removal of the column's near meshes after its far coverage is ready.
    fn withdraw_full_detail_column(&mut self, column: ChunkKey) {
        self.forget_near_drawn([&column]);
        let keys: Vec<SubChunkKey> = self
            .residency
            .resident
            .column(column)
            .chain(self.residency.known_air.column(column))
            .copied()
            .collect();
        let now = Instant::now();
        for key in keys {
            self.mark_dirty_exact_ungated(key, now, false);
        }
        self.release_connectivity(column);
        if self.residency.loaded_columns.contains(&column) {
            self.note_far_column_complete(column);
        }
    }

    /// Outgoing columns whose current summary has been delivered. Target changes take
    /// effect here even before maintenance reaches them.
    pub fn far_handoffs(&self) -> impl Iterator<Item = ChunkKey> + '_ {
        self.full_detail
            .handoffs
            .iter()
            .filter(|(column, handoff)| handoff.delivered && self.far_handoff_is_outgoing(**column))
            .map(|(column, _)| *column)
    }

    /// Withdraws a delivered column only if it still leaves the latest detail target.
    pub fn finish_far_handoff(&mut self, column: ChunkKey) {
        if self.far_handoff_is_outgoing(column)
            && self
                .full_detail
                .handoffs
                .get(&column)
                .is_some_and(|handoff| handoff.delivered)
        {
            self.full_detail.handoffs.remove(&column);
            self.withdraw_full_detail_column(column);
        }
    }

    /// Published handoffs inside the latest target's hysteresis band keep near coverage.
    fn far_handoff_is_outgoing(&self, column: ChunkKey) -> bool {
        self.full_detail.radius.is_some_and(|radius| {
            !column_scan::Disk {
                centre: self.player_chunk(),
                radius: radius.saturating_add(FULL_DETAIL_HYSTERESIS_CHUNKS),
            }
            .contains(column)
        })
    }

    /// True once every loaded column holding sections is drawn by near terrain.
    #[must_use]
    pub fn all_loaded_near_drawn(&self) -> bool {
        self.residency.loaded_columns.iter().all(|column| {
            self.near_drawn_contains(*column)
                || self
                    .residency
                    .resident
                    .column(*column)
                    .chain(self.residency.known_air.column(*column))
                    .next()
                    .is_none()
        })
    }

    /// A change in a column far terrain draws, or is about to, refreshes its summary.
    pub(super) fn note_far_change(&mut self, column: ChunkKey) {
        if !self.residency.loaded_columns.contains(&column) {
            return;
        }
        let pending = self.pending_handoff();
        if let Some(handoff) = self.full_detail.handoffs.get_mut(&column) {
            *handoff = pending;
        } else if self.wants_mesh(column) {
            return;
        }
        self.note_far_column_complete(column);
    }

    /// Marks handing-over columns whose summary was just delivered.
    pub(super) fn note_far_summaries_delivered(&mut self, delivered: &[FarColumnSummary]) {
        for summary in delivered {
            if let Some(handoff) = self.full_detail.handoffs.get_mut(&summary.column)
                && summary.generation > handoff.after
            {
                handoff.delivered = true;
            }
        }
    }

    /// A hand-over waiting for a summary issued from now on.
    fn pending_handoff(&self) -> Handoff {
        Handoff {
            after: self.far_terrain_issued_generation(),
            delivered: false,
        }
    }

    /// Drops handoffs and checkpoint membership that a replacement resident cannot inherit.
    /// Returns the columns that held near terrain, whose borders may leave the cave graph.
    pub(super) fn forget_full_detail_columns(
        &mut self,
        columns: &BTreeSet<ChunkKey>,
    ) -> Vec<ChunkKey> {
        let limited = self.full_detail.radius.is_some();
        let near = columns
            .iter()
            .filter(|column| limited && self.wants_mesh(**column))
            .copied()
            .collect();
        for column in columns {
            self.full_detail.handoffs.remove(column);
            if self.full_detail.checkpoint.is_some() {
                self.full_detail.remove_column(*column);
            }
        }
        near
    }
}

/// The column and its eight neighbours.
pub(super) fn neighbourhood(column: ChunkKey) -> impl Iterator<Item = ChunkKey> {
    (-1..=1).flat_map(move |dx| {
        (-1..=1).map(move |dz| {
            ChunkKey::new(
                column.dimension,
                column.x.saturating_add(dx),
                column.z.saturating_add(dz),
            )
        })
    })
}

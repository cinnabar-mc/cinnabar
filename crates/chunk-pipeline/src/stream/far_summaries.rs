//! Far-terrain summaries of complete and retiring columns, extracted on world workers.

#[cfg(not(target_arch = "wasm32"))]
use crossbeam_channel::Select;
use crossbeam_channel::unbounded;
use far_terrain::{
    ColumnSnapshot, EncodedSummary, FarTiles, SummaryBudget, SurfaceColours, SurfaceContext,
    SurfacePalette, TerrainForm, TileBuild,
};

use super::*;

mod admission;
mod preparation;
mod producer;
#[cfg(feature = "publication-test-support")]
mod test_support;
#[cfg(feature = "publication-test-support")]
pub use test_support::FarSummaryFixture;

use preparation::{PendingContext, PreparedAssets};
use producer::{Event, Producer, Progress};

/// How `dimension`'s terrain is summarised and drawn from afar; `None` where it never is. The
/// Nether's roof would hide everything below it, and custom dimensions are not supported.
#[must_use]
pub const fn far_terrain_form(dimension: i32) -> Option<TerrainForm> {
    match dimension {
        world::OVERWORLD_DIMENSION_ID => Some(TerrainForm::Ground),
        world::END_DIMENSION_ID => Some(TerrainForm::Islands),
        _ => None,
    }
}

/// Far tiles that build on the world pool's summary lane, behind all near-terrain work. Their
/// builds leave one background worker free, as light runs on no others and cannot interrupt one.
#[must_use]
pub fn far_tiles() -> FarTiles {
    FarTiles::new(workers::pool_size().background - 1, |build| {
        spawn_tile_build(&workers::WORKERS, build);
    })
    .with_near_work(|| workers::WORKERS.near_work_pending())
}

/// Queues a far tile's mesh on `pool`.
pub(super) fn spawn_tile_build(pool: &workers::WorldPool, build: TileBuild) {
    pool.spawn(workers::Lane::Summary, move || {
        let (results, tile) = build.run();
        workers::send_result(&results, tile);
    });
}

/// The encoded surface summary of one column, keyed with its dimension; workers encode it
/// so the owner thread only compares hashes.
#[derive(Debug)]
pub struct FarColumnSummary {
    pub column: ChunkKey,
    pub summary: EncodedSummary,
    /// Issue order of the job that took it; later issues saw later blocks.
    pub generation: u64,
    /// The column held blocks when its summary was delivered; far terrain keeps such
    /// summaries whatever its memory budget, as nothing else may draw the column.
    pub resident: bool,
}

/// One summary job's result, tagged with the generation it was issued under.
#[cfg(test)]
struct Finished {
    column: ChunkKey,
    generation: u64,
    summary: EncodedSummary,
}

#[derive(Clone, Copy)]
struct Issued {
    latest: u64,
    in_flight: u32,
}

enum Capture {
    Live,
    Eviction,
    Disconnect,
}

/// Receives finished summaries and drops any older than the newest issued for its column,
/// since workers may finish a column's jobs out of order.
pub struct FarSummaryInbox {
    tx: Sender<Event>,
    rx: Receiver<Event>,
    issued: HashMap<ChunkKey, Issued>,
    next_generation: u64,
    deferred: Option<Event>,
    producer: Producer,
    wake: Arc<admission::Wake>,
}

impl Default for FarSummaryInbox {
    fn default() -> Self {
        Self::new(Producer::default())
    }
}

impl FarSummaryInbox {
    /// Owns source progress and delivery independently of the originating WorldStream.
    fn new(producer: Producer) -> Self {
        let (tx, rx) = unbounded();
        let wake = producer.admission.subscribe(tx.clone());
        Self {
            tx,
            rx,
            issued: HashMap::new(),
            next_generation: 0,
            deferred: None,
            producer,
            wake,
        }
    }

    /// Injects a live snapshot into the fixture inbox.
    #[cfg(any(test, feature = "publication-test-support"))]
    fn enqueue(&mut self, column: ChunkKey, snapshot: ColumnSnapshot, context: PendingContext) {
        self.capture(column, snapshot, context, Capture::Live);
    }

    /// Final edits supersede pending live snapshots in the same generation sequence.
    fn capture(
        &mut self,
        column: ChunkKey,
        snapshot: ColumnSnapshot,
        context: PendingContext,
        capture: Capture,
    ) {
        let generation = self.issue(column);
        if self.producer.supersede(column) {
            self.acknowledge(column);
        }
        let retention = match capture {
            Capture::Live => None,
            Capture::Disconnect => Some(admission::Retention::Disconnect),
            Capture::Eviction => {
                let Some(charge) = self
                    .producer
                    .admission
                    .retain(snapshot.retained_payload_bytes())
                else {
                    // Invalidate earlier work even if the off-screen refresh cannot be retained.
                    self.acknowledge(column);
                    return;
                };
                Some(charge)
            }
        };
        self.producer
            .push(column, generation, snapshot, context, retention, &self.tx);
    }

    /// Allows one denied retirement before filling the remaining window with live work.
    fn pump(&mut self) {
        self.producer
            .pump(&self.tx, self.producer.admission.policy().jobs + 1);
    }

    /// Disconnects cancelled delivery without releasing work still owned by a worker.
    /// Dropping the old receiver discards queued/deferred results; later sends discard their
    /// results at the worker. Neither path depends on the disabled stream being polled.
    fn cancel_pending(&mut self) {
        let mut replacement = Self::new(self.producer.empty());
        replacement.next_generation = self.next_generation;
        *self = replacement;
    }

    /// Issues one generation even if its source cannot yet enter the worker queue.
    fn issue(&mut self, column: ChunkKey) -> u64 {
        self.next_generation += 1;
        let issued = self.issued.entry(column).or_insert(Issued {
            latest: 0,
            in_flight: 0,
        });
        issued.latest = self.next_generation;
        issued.in_flight += 1;
        self.next_generation
    }

    /// The generation of the latest job issued; any issued later saw later blocks.
    pub(super) const fn issued_generation(&self) -> u64 {
        self.next_generation
    }

    /// Appends completed summaries and advances any deferred source work without waiting.
    pub fn drain(&mut self, out: &mut Vec<FarColumnSummary>) {
        self.drain_budgeted(out, &mut SummaryBudget::new(usize::MAX, usize::MAX));
    }

    /// Appends finished summaries within both limits, counting stale and continuation work too.
    pub fn drain_budgeted(&mut self, out: &mut Vec<FarColumnSummary>, budget: &mut SummaryBudget) {
        self.pump();
        while let Some(event) = self.deferred.take().or_else(|| self.rx.try_recv().ok()) {
            let bytes = match &event {
                Event::Prepared => {
                    self.wake.acknowledge();
                    continue;
                }
                Event::Retry { .. } => 0,
                Event::Step(step) => match &step.progress {
                    Progress::Complete(summary) => summary.bytes.len(),
                    Progress::Continue { .. } => 0,
                },
                #[cfg(test)]
                Event::Finished(finished) => finished.summary.bytes.len(),
            };
            if !budget.take(bytes) {
                self.deferred = Some(event);
                break;
            }
            self.accept(event, out);
        }
        self.pump();
    }

    /// Advances the producer, waiting for dependency, capacity or result publication until
    /// `deadline`. The application retains its existing bounded shutdown wait.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn drain_waiting(&mut self, out: &mut Vec<FarColumnSummary>, deadline: Instant) {
        self.drain(out);
        while !self.is_idle() && Instant::now() < deadline {
            let Ok(event) = self.rx.recv_deadline(deadline) else {
                break;
            };
            self.accept(event, out);
            self.drain(out);
        }
    }

    /// Waits for any non-idle inbox after the caller has given every inbox a drain turn.
    /// Deferred results are already ready. Waiting does not consume output or transfer its
    /// session ownership, and the caller supplies one shared deadline for the whole group.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn wait_for_any<'a>(
        inboxes: impl IntoIterator<Item = &'a Self>,
        deadline: Instant,
    ) -> bool {
        let mut ready = Select::new();
        let mut waiting = false;
        for inbox in inboxes {
            if inbox.is_idle() {
                continue;
            }
            if inbox.deferred.is_some() {
                return true;
            }
            ready.recv(&inbox.rx);
            waiting = true;
        }
        waiting && ready.ready_deadline(deadline).is_ok()
    }

    /// Releases one issue only when it is delivered, discarded as stale, or cancelled.
    fn acknowledge(&mut self, column: ChunkKey) {
        if let Some(issued) = self.issued.get_mut(&column) {
            issued.in_flight -= 1;
            if issued.in_flight == 0 {
                self.issued.remove(&column);
            }
        }
    }

    /// Transfers output to the delivery owner before releasing its admission reservation.
    fn accept(&mut self, event: Event, out: &mut Vec<FarColumnSummary>) {
        let (column, generation, summary, _permit) = match event {
            Event::Prepared => {
                self.wake.acknowledge();
                return;
            }
            Event::Retry { column, generation } => {
                if self.producer.sources.contains_key(&generation)
                    && self
                        .issued
                        .get(&column)
                        .is_some_and(|issued| issued.latest == generation)
                {
                    self.producer.retry(generation);
                } else {
                    self.producer.complete(generation);
                    self.acknowledge(column);
                }
                return;
            }
            Event::Step(step) => {
                let producer = &mut self.producer;
                match step.progress {
                    Progress::Continue { before, scan } => {
                        let current = self
                            .issued
                            .get(&step.column)
                            .is_some_and(|issued| issued.latest == step.generation);
                        if current && producer.sources.contains_key(&step.generation) {
                            producer.resume(step.generation, before, scan, step._permit);
                        } else {
                            producer.complete(step.generation);
                            self.acknowledge(step.column);
                        }
                        return;
                    }
                    Progress::Complete(summary) => {
                        producer.complete(step.generation);
                        (step.column, step.generation, summary, Some(step._permit))
                    }
                }
            }
            #[cfg(test)]
            Event::Finished(finished) => {
                (finished.column, finished.generation, finished.summary, None)
            }
        };
        let current = self
            .issued
            .get(&column)
            .is_some_and(|issued| issued.latest == generation);
        self.acknowledge(column);
        if current {
            out.push(FarColumnSummary {
                column,
                summary,
                generation,
                resident: false,
            });
        }
    }

    /// True when finished summaries wait to be drained.
    #[must_use]
    pub fn has_finished(&self) -> bool {
        !self.issued.is_empty() && (self.deferred.is_some() || !self.rx.is_empty())
    }

    /// True once every issued summary has been drained.
    #[must_use]
    pub fn is_idle(&self) -> bool {
        self.issued.is_empty()
    }
}

#[derive(Default)]
pub(super) struct FarTerrainFeed {
    enabled: bool,
    prepared: Option<Arc<PreparedAssets>>,
    /// Tints far terrain draws with, kept until their identity changes or resources reload.
    tints: Option<(ChunkBiomeTintIdentity, Arc<ResolvedBiomeTints>)>,
    pub(super) pending: ColumnQueue<ChunkKey>,
    /// Columns that left residency since the last drain, whatever became of their summaries.
    unloaded: Vec<ChunkKey>,
    inbox: FarSummaryInbox,
}

impl WorldStream {
    /// Ends delivery from the previous dimension, including eviction snapshots and late workers.
    pub(super) fn reset_far_terrain_dimension(&mut self) {
        let feed = &mut self.far_terrain;
        feed.pending = ColumnQueue::default();
        feed.unloaded.clear();
        feed.inbox.cancel_pending();
    }

    /// Discards old resource or namespace generations and resummarizes complete resident columns.
    pub fn reload_far_terrain_resources(&mut self) {
        let feed = &mut self.far_terrain;
        feed.prepared = None;
        feed.tints = None;
        feed.inbox.cancel_pending();
        feed.pending = ColumnQueue::default();
        if feed.enabled {
            for &column in &self.residency.loaded_columns {
                feed.pending.push_back(column);
            }
        }
    }

    /// Colours stored summaries have under the current assets and biomes, or `None` while the
    /// assets' colours are being prepared. Seasonal snow does not change it, as every far tile
    /// would rebuild at each palette refresh of a storm.
    pub fn far_surface_palette(&mut self) -> Option<SurfacePalette> {
        let assets = Arc::clone(self.authority.runtime_assets());
        let prepared = self.prepared_far_assets(&assets);
        let Some(colours) = prepared.colours() else {
            self.far_terrain.inbox.producer.prepare(&prepared);
            return None;
        };
        let identity = self.biome_tint_identity();
        let tints = match &self.far_terrain.tints {
            Some((known, tints)) if *known == identity => Arc::clone(tints),
            _ => {
                let tints = Arc::clone(self.authority.resolved_biome_tints());
                self.far_terrain.tints = Some((identity, Arc::clone(&tints)));
                tints
            }
        };
        Some(SurfacePalette::new(colours, tints))
    }

    /// The preparation shared by every use of `assets`, retained until they are replaced.
    fn prepared_far_assets(&mut self, assets: &Arc<RuntimeAssets>) -> Arc<PreparedAssets> {
        match &self.far_terrain.prepared {
            Some(prepared) if prepared.matches(assets) => Arc::clone(prepared),
            _ => {
                let prepared = PreparedAssets::shared(Arc::clone(assets));
                self.far_terrain.prepared = Some(Arc::clone(&prepared));
                prepared
            }
        }
    }

    /// Starts or stops summarising columns for far terrain; off drops queued work.
    pub fn set_far_terrain_enabled(&mut self, enabled: bool) {
        let was_enabled = self.far_terrain.enabled;
        let feed = &mut self.far_terrain;
        feed.enabled = enabled;
        if !enabled {
            feed.pending = ColumnQueue::default();
            feed.unloaded.clear();
            feed.inbox.cancel_pending();
            feed.prepared = None;
            feed.tints = None;
            self.clear_near_drawn();
        } else if !was_enabled {
            // Columns already resident were never summarised or tracked as drawn while off.
            let columns: Vec<ChunkKey> = self.residency.loaded_columns.iter().copied().collect();
            for column in columns {
                self.note_far_column_complete(column);
            }
        }
    }

    #[must_use]
    pub const fn far_terrain_enabled(&self) -> bool {
        self.far_terrain.enabled
    }

    /// The radius the server last said it sends, in chunks.
    #[must_use]
    pub const fn server_view_radius(&self) -> Option<i32> {
        self.retention.chunk_radius
    }

    /// The retained grid radius, including the player's request while a grant is pending.
    #[must_use]
    pub fn retained_view_radius(&self) -> Option<i32> {
        self.retained_radius()
    }

    /// The local player's column, which centres retention and far terrain.
    #[must_use]
    pub fn far_terrain_centre(&self) -> ChunkKey {
        self.player_chunk()
    }

    /// True when finished summaries are waiting, so callers can borrow mutably only then.
    #[must_use]
    pub fn has_far_summaries(&self) -> bool {
        self.far_terrain.inbox.has_finished()
    }

    /// The generation of the latest summary job issued.
    pub(super) const fn far_terrain_issued_generation(&self) -> u64 {
        self.far_terrain.inbox.issued_generation()
    }

    /// Appends columns that left residency since the last call and are still gone, so far
    /// terrain stops keeping their summaries whatever their summaries' fate.
    pub fn drain_far_unloaded(&mut self, out: &mut Vec<ChunkKey>) {
        let unloaded = std::mem::take(&mut self.far_terrain.unloaded);
        out.extend(
            unloaded
                .into_iter()
                .filter(|column| !self.far_column_resident(*column)),
        );
    }

    /// True once no far summary waits, runs or awaits draining, so a settled view has paid
    /// for every summary it caused.
    #[must_use]
    pub fn far_summaries_idle(&self) -> bool {
        let feed = &self.far_terrain;
        feed.pending.is_empty() && feed.inbox.is_idle()
    }

    /// True when columns left residency since the last drain.
    #[must_use]
    pub fn has_far_unloaded(&self) -> bool {
        !self.far_terrain.unloaded.is_empty()
    }

    /// Records columns leaving residency for [`WorldStream::drain_far_unloaded`].
    pub(super) fn note_far_unloaded(&mut self, columns: &BTreeSet<ChunkKey>) {
        if self.far_terrain.enabled {
            self.far_terrain.unloaded.extend(columns.iter().copied());
        }
    }

    /// True while the column holds blocks, including during a resend.
    fn far_column_resident(&self, column: ChunkKey) -> bool {
        self.residency.loaded_columns.contains(&column)
            || self.residency.resident.column(column).next().is_some()
    }

    /// Appends the newest summary of each column finished since the last call.
    pub fn drain_far_summaries(&mut self, out: &mut Vec<FarColumnSummary>) {
        let start = out.len();
        self.far_terrain.inbox.drain(out);
        for summary in &mut out[start..] {
            summary.resident = self.far_column_resident(summary.column);
        }
        self.note_far_summaries_delivered(&out[start..]);
    }

    /// Delivers a bounded share of summaries, acknowledging only those delivered now.
    pub fn drain_far_summaries_budgeted(
        &mut self,
        out: &mut Vec<FarColumnSummary>,
        budget: &mut SummaryBudget,
    ) {
        let start = out.len();
        self.far_terrain.inbox.drain_budgeted(out, budget);
        for summary in &mut out[start..] {
            summary.resident = self.far_column_resident(summary.column);
        }
        self.note_far_summaries_delivered(&out[start..]);
    }

    /// Near edits may only reach the cache here, so keep every complete resident column.
    pub fn retire_far_terrain(&mut self) -> FarSummaryInbox {
        if self.far_terrain.enabled {
            let columns: Vec<_> = self.residency.loaded_columns.iter().copied().collect();
            for column in columns {
                self.capture_far_column(column, Capture::Disconnect);
            }
            self.far_terrain.inbox.pump();
        }
        self.far_terrain.enabled = false;
        self.far_terrain.pending = ColumnQueue::default();
        std::mem::take(&mut self.far_terrain.inbox)
    }

    /// Queues a column whose every section has arrived, including a resend.
    pub(super) fn note_far_column_complete(&mut self, column: ChunkKey) {
        self.note_near_drawn(column);
        let feed = &mut self.far_terrain;
        if feed.enabled && feed.pending.column(column).next().is_none() {
            feed.pending.push_back(column);
        }
    }

    /// Only one window of live sources pins terrain. Later entries remain column keys.
    pub(super) fn dispatch_far_summaries(&mut self) {
        let producer = &self.far_terrain.inbox.producer;
        let available = producer
            .admission
            .policy()
            .jobs
            .saturating_sub(producer.live);
        for _ in 0..available {
            let Some(column) = self.far_terrain.pending.pop_front() else {
                break;
            };
            if self.residency.loaded_columns.contains(&column) {
                self.capture_far_column(column, Capture::Live);
            }
        }
        self.far_terrain.inbox.pump();
    }

    /// Capture before detaching blocks. Under pressure only off-screen cache refreshes may
    /// wait for another visit. Never hold up retention, which also gates near terrain.
    pub(super) fn retire_far_columns(&mut self, columns: &BTreeSet<ChunkKey>) {
        if !self.far_terrain.enabled {
            return;
        }
        for &column in columns {
            self.far_terrain.pending.retain_column(column, |_| false);
            if self.residency.loaded_columns.contains(&column) {
                self.capture_far_column(column, Capture::Eviction);
            }
        }
    }

    /// Pairs a complete column with the assets that interpret its block IDs.
    fn capture_far_column(&mut self, column: ChunkKey, capture: Capture) {
        if let Some(context) = self.far_context(column) {
            let snapshot = self.far_snapshot(column);
            self.far_terrain
                .inbox
                .capture(column, snapshot, context, capture);
        }
    }

    /// The column's sections with their solved light, or none for a complete column the
    /// server sent as all air.
    pub(super) fn far_snapshot(&self, column: ChunkKey) -> ColumnSnapshot {
        let Some(chunk) = self.authority.terrain().chunk(column) else {
            return ColumnSnapshot::new(Arc::default(), Vec::new());
        };
        // A section's top spans are lit from the section above, which may be known air.
        let sections: BTreeSet<i32> = chunk
            .shared_sub_chunks()
            .keys()
            .flat_map(|&y| [y, y + 1])
            .collect();
        let light = sections
            .into_iter()
            .filter_map(|y| {
                let key = SubChunkKey::new(column.dimension, column.x, y, column.z);
                Some((y, Arc::clone(self.solved_light(key)?)))
            })
            .collect();
        ColumnSnapshot::of(chunk).with_light(light)
    }

    /// The stored light of `key` unless a solve is queued or running, when it is stale or a
    /// placeholder.
    fn solved_light(&self, key: SubChunkKey) -> Option<&Arc<SubChunkLight>> {
        let jobs = &self.lighting.jobs;
        if jobs.pending.contains_key(&key) || jobs.in_flight.contains_key(&key) {
            return None;
        }
        self.lighting.store.light(key)
    }

    /// Resolves the registry and terrain form before a snapshot leaves the stream.
    fn far_context(&mut self, column: ChunkKey) -> Option<PendingContext> {
        let form = far_terrain_form(column.dimension)?;
        let ids = self.decode_ids(column.dimension);
        Some(PendingContext {
            prepared: self.prepared_far_assets(&ids.assets),
            air: ids.air,
            assets: ids.assets,
            mode: ids.mode,
            default_biome: ids.default_biome,
            form,
        })
    }

    /// Injects prebuilt snapshots through ordinary admission.
    #[cfg(test)]
    pub(super) fn spawn_far_summaries(&mut self, columns: Vec<(ChunkKey, ColumnSnapshot)>) {
        for (column, snapshot) in columns {
            if let Some(context) = self.far_context(column) {
                self.far_terrain.inbox.enqueue(column, snapshot, context);
            }
        }
    }
}

#[cfg(test)]
mod delivery_tests;

#[cfg(test)]
mod producer_tests;

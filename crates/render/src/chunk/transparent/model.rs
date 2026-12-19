use super::face_metric::{FaceOrderCamera, FaceOrderClass, TransparentFaceMetric};
use crate::chunk::*;
use render_scene::{
    ChunkRenderInstance, ChunkTextureAssetIdentity, ChunkTextureAssets, TransparentSortMetrics,
};

mod cache;
mod orders;
pub(in crate::chunk) use orders::{
    TransparentModelDrawOrders, TransparentModelResidentChanges, has_transparent_model_streams,
};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(in crate::chunk) struct TransparentModelAllocationIdentity {
    pub(in crate::chunk) entity: Entity,
    pub(in crate::chunk) key: SubChunkKey,
    pub(in crate::chunk) generation: u64,
    pub(in crate::chunk) model_range: Range<u32>,
    pub(in crate::chunk) draw_range: Range<u32>,
}

#[derive(Clone)]
pub(in crate::chunk) struct TransparentModelAddressIdentity {
    pub(in crate::chunk) asset_identity: ChunkTextureAssetIdentity,
    pub(in crate::chunk) allocations: Arc<[TransparentModelAllocationIdentity]>,
    pub(in crate::chunk) revision: u64,
    /// Keeps the pointer in `asset_identity` alive in queued work and completed results.
    pub(in crate::chunk) _retained_assets: Option<Arc<RuntimeAssets>>,
}

impl TransparentModelAddressIdentity {
    /// The preparation revision also distinguishes replaced meshes at unchanged GPU addresses.
    fn identity(
        &self,
    ) -> (
        ChunkTextureAssetIdentity,
        u64,
        &Arc<[TransparentModelAllocationIdentity]>,
    ) {
        (self.asset_identity, self.revision, &self.allocations)
    }
}

impl std::fmt::Debug for TransparentModelAddressIdentity {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&self.identity(), formatter)
    }
}

impl PartialEq for TransparentModelAddressIdentity {
    fn eq(&self, other: &Self) -> bool {
        self.identity() == other.identity()
    }
}

impl Eq for TransparentModelAddressIdentity {}

impl std::hash::Hash for TransparentModelAddressIdentity {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        std::hash::Hash::hash(&self.identity(), state);
    }
}

/// Omits camera rotation: each sub-chunk's order is a distance sort from the camera position.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(in crate::chunk) struct TransparentModelSortKey {
    pub(in crate::chunk) view_entity: Entity,
    pub(in crate::chunk) order_camera: FaceOrderCamera,
    pub(in crate::chunk) address: TransparentModelAddressIdentity,
}

#[derive(Debug, Clone)]
pub(in crate::chunk) struct TransparentModelSortCandidate {
    pub(in crate::chunk) entity: Entity,
    pub(in crate::chunk) key: SubChunkKey,
    pub(in crate::chunk) draw_range: Range<u32>,
    pub(in crate::chunk) stable_index: u32,
    pub(in crate::chunk) centroid: Vec3,
    pub(in crate::chunk) words: [u32; 2],
}

#[derive(Debug, Clone)]
pub(in crate::chunk) struct TransparentModelCandidateCache {
    pub(in crate::chunk) address: TransparentModelAddressIdentity,
    pub(in crate::chunk) candidates: Arc<[TransparentModelSortCandidate]>,
}

#[derive(Debug)]
pub(in crate::chunk) struct TransparentModelSortWork {
    pub(in crate::chunk) generation: ViewSortGeneration,
    pub(in crate::chunk) key: TransparentModelSortKey,
    pub(in crate::chunk) camera_position: Vec3,
    /// Every group of `key`; narrowed to the stale ones only when the job starts.
    pub(in crate::chunk) candidates: Arc<[TransparentModelSortCandidate]>,
}

#[derive(Debug, Clone)]
pub(in crate::chunk) struct TransparentModelSortBatch {
    pub(in crate::chunk) draw_range: Range<u32>,
    pub(in crate::chunk) class: FaceOrderClass,
    pub(in crate::chunk) words: Box<[[u32; 2]]>,
}

#[derive(Debug)]
pub(in crate::chunk) struct TransparentModelWorkerResult {
    pub(in crate::chunk) generation: ViewSortGeneration,
    pub(in crate::chunk) key: TransparentModelSortKey,
    pub(in crate::chunk) batches: Vec<TransparentModelSortBatch>,
}

#[derive(Debug)]
pub(in crate::chunk) struct TransparentModelStagedSort {
    pub(in crate::chunk) key: TransparentModelSortKey,
    pub(in crate::chunk) batches: VecDeque<TransparentModelSortBatch>,
}

#[derive(Resource)]
pub(in crate::chunk) struct TransparentModelSortRuntime {
    pub(in crate::chunk) next_generation: u64,
    pub(in crate::chunk) requested: Option<(ViewSortGeneration, TransparentModelSortKey)>,
    pub(in crate::chunk) committed: Option<TransparentModelSortKey>,
    pub(in crate::chunk) staged: Option<TransparentModelStagedSort>,
    pub(in crate::chunk) gate: TransparentSortJobGate<TransparentModelSortWork>,
    pub(in crate::chunk) result_sender: SyncSender<TransparentModelWorkerResult>,
    pub(in crate::chunk) result_receiver: Mutex<Receiver<TransparentModelWorkerResult>>,
    pub(in crate::chunk) candidate_cache: Option<TransparentModelCandidateCache>,
    preparation_cache: cache::TransparentModelPreparationCache,
    near_allocations: NearAllocations,
    pub(in crate::chunk) draw_orders: TransparentModelDrawOrders,
}

/// Whether an address has an allocation near the camera, kept while the address and the
/// camera's near box hold.
#[derive(Default)]
struct NearAllocations {
    cached: Option<NearAllocationsKey>,
}

struct NearAllocationsKey {
    allocations: Arc<[TransparentModelAllocationIdentity]>,
    bounds: ([i32; 3], [i32; 3]),
    near: bool,
}

impl NearAllocations {
    /// Whether `metric` finds any of `allocations` near, as [`TransparentFaceMetric::order_camera`]
    /// tests.
    fn any_near(
        &mut self,
        metric: TransparentFaceMetric,
        allocations: &Arc<[TransparentModelAllocationIdentity]>,
    ) -> bool {
        let bounds = metric.near_bounds();
        if let Some(cached) = &self.cached
            && cached.bounds == bounds
            && Arc::ptr_eq(&cached.allocations, allocations)
        {
            return cached.near;
        }
        let near = allocations
            .iter()
            .any(|identity| metric.is_near(identity.key));
        self.cached = Some(NearAllocationsKey {
            allocations: Arc::clone(allocations),
            bounds,
            near,
        });
        near
    }
}

#[derive(Debug, Resource)]
pub(in crate::chunk) struct TransparentUploadBudget {
    pub(in crate::chunk) remaining_refs: usize,
}

impl Default for TransparentUploadBudget {
    fn default() -> Self {
        Self {
            remaining_refs: DEFAULT_TRANSPARENT_UPLOAD_REFS_PER_FRAME,
        }
    }
}

impl TransparentUploadBudget {
    pub(in crate::chunk) fn reset(&mut self) {
        self.remaining_refs = DEFAULT_TRANSPARENT_UPLOAD_REFS_PER_FRAME;
    }

    pub(in crate::chunk) const fn remaining(&self) -> usize {
        self.remaining_refs
    }

    pub(in crate::chunk) fn consume(&mut self, refs: usize) -> bool {
        let Some(remaining) = self.remaining_refs.checked_sub(refs) else {
            return false;
        };
        self.remaining_refs = remaining;
        true
    }
}

impl Default for TransparentModelSortRuntime {
    fn default() -> Self {
        let (result_sender, result_receiver) = sync_channel(1);
        Self {
            next_generation: 0,
            requested: None,
            committed: None,
            staged: None,
            gate: TransparentSortJobGate::default(),
            result_sender,
            result_receiver: Mutex::new(result_receiver),
            candidate_cache: None,
            preparation_cache: default(),
            near_allocations: NearAllocations::default(),
            draw_orders: TransparentModelDrawOrders::default(),
        }
    }
}

impl TransparentModelSortRuntime {
    /// Whether no model order is being sorted or uploaded; preparing a stale view starts one.
    pub(in crate::chunk) fn is_settled(&self) -> bool {
        self.gate.in_flight_generation().is_none() && self.staged.is_none()
    }
}

impl Default for TransparentSortRuntime {
    fn default() -> Self {
        let (result_sender, result_receiver) = sync_channel(1);
        Self {
            view_entity: None,
            state: TransparentSortState::with_upload_cap(DEFAULT_TRANSPARENT_UPLOAD_REFS_PER_FRAME),
            gate: TransparentSortJobGate::default(),
            result_sender,
            result_receiver: Mutex::new(result_receiver),
            requested_at: HashMap::new(),
            staged_distinct_tint_counts: HashMap::new(),
            committed_distinct_tint_count: 0,
            last_indirect_identity: None,
            manifest: None,
            ref_ceiling: MAX_TRANSPARENT_DRAW_REFS,
            last_ceiling_log: None,
            direct_order_independent: false,
        }
    }
}

impl TransparentSortRuntime {
    pub(in crate::chunk) fn reset_for_view(&mut self, view_entity: Option<Entity>) {
        let (next_generation, ref_ceiling) = (self.state.next_generation, self.ref_ceiling);
        *self = Self::default();
        self.state.next_generation = next_generation;
        self.ref_ceiling = ref_ceiling;
        self.view_entity = view_entity;
    }

    pub(in crate::chunk) fn fail_closed_conflicting_manifest(
        &mut self,
        metrics: &TransparentSortMetrics,
    ) {
        let view_entity = self.view_entity;
        self.reset_for_view(view_entity);
        clear_active_transparent_metrics(metrics);
    }

    pub(in crate::chunk) fn prune_request_metadata(&mut self) {
        let in_flight = self.gate.in_flight_generation();
        let pending = self.gate.pending_generation();
        let staged = self.state.staged_generation();
        self.requested_at.retain(|generation, _| {
            Some(*generation) == in_flight
                || Some(*generation) == pending
                || Some(*generation) == staged
        });
        self.staged_distinct_tint_counts
            .retain(|generation, _| Some(*generation) == staged);
    }

    pub(in crate::chunk) fn generation_needs_sort_job(
        &self,
        generation: ViewSortGeneration,
    ) -> bool {
        self.state.staged_generation() != Some(generation)
            && !self.gate.contains_generation(generation)
    }
}

pub(in crate::chunk) fn transparent_request_to_commit_latency(
    requested_at: Instant,
    committed_at: Instant,
) -> Duration {
    committed_at.saturating_duration_since(requested_at)
}

pub(in crate::chunk) fn clear_active_transparent_metrics(metrics: &TransparentSortMetrics) {
    metrics.update(|snapshot| {
        snapshot.request_generation = 0;
        snapshot.result_generation = 0;
        snapshot.committed_generation = 0;
        snapshot.encoded_generation = 0;
        snapshot.presented_generation = 0;
        snapshot.ref_count = 0;
        snapshot.active_slot_age_frames = 0;
        snapshot.transparent_water_distinct_tint_count = 0;
    });
}

pub(in crate::chunk) fn fail_closed_transparent_sort_key_error(
    runtime: &mut TransparentSortRuntime,
    metrics: &TransparentSortMetrics,
    error: TransparentSortError,
) {
    match error {
        TransparentSortError::ConflictingAllocation { .. }
        | TransparentSortError::InvalidCameraTransform => {
            runtime.fail_closed_conflicting_manifest(metrics);
        }
        TransparentSortError::ReferenceCeiling { .. } => {}
    }
}

pub(in crate::chunk) fn transparent_model_subchunk_center(key: SubChunkKey) -> Vec3 {
    let origin = chunk_origin(key);
    Vec3::new(
        origin[0] as f32 + 8.0,
        origin[1] as f32 + 8.0,
        origin[2] as f32 + 8.0,
    )
}

pub(in crate::chunk) fn transparent_model_phase_distance(
    rangefinder: &ViewRangefinder3d,
    key: SubChunkKey,
) -> f32 {
    rangefinder.distance(&transparent_model_subchunk_center(key))
}

pub(in crate::chunk) fn transparent_model_draw_candidate(
    key: SubChunkKey,
    model_refs: &[PackedModelRef],
    model_lighting: &[meshing::PackedQuadLighting],
    draw_ref: PackedModelDrawRef,
    model_templates: &[ModelTemplate],
    model_quads: &[assets::ModelQuad],
    model_record_base: u32,
) -> Option<(Vec3, [u32; 2])> {
    let [chunk_x, chunk_y, chunk_z] = chunk_origin(key).map(|coordinate| coordinate as f32);
    let [local_model_ref, encoded_quad] = draw_ref.words();
    let quad_index = draw_ref.quad_index();
    let model_ref = model_refs.get(local_model_ref as usize)?.words();
    let template = model_templates.get(model_ref[1] as usize)?;
    if quad_index >= template.quad_count || model_ref[3] & (1_u32 << quad_index) == 0 {
        return None;
    }
    let quad = model_quads.get(template.quad_start.checked_add(quad_index)? as usize)?;
    let bamboo = template.flags & assets::MODEL_TEMPLATE_FLAG_BAMBOO != 0;
    let turn = if bamboo {
        0
    } else {
        (model_ref[0] >> 12) & (meshing::MODEL_TURN_X_MASK | meshing::MODEL_TURN_Y_MASK)
    };
    let mut centroid = quad.positions.iter().fold(Vec3::ZERO, |total, &position| {
        let [x, y, z] = meshing::turn_model_position(position, turn);
        total + Vec3::new(f32::from(x), f32::from(y), f32::from(z))
    }) / (4.0 * 256.0);
    if encoded_quad > meshing::surface::QUAD_INDEX_MASK {
        let tile = (encoded_quad >> meshing::surface::TILE_SHIFT) & meshing::surface::TILE_MASK;
        let border = (encoded_quad >> meshing::surface::BORDER_SHIFT) as f32 / 256.;
        let edges = [0., border, 1. - border, 1.];
        let u = (tile % 3) as usize;
        let v = (tile / 3) as usize;
        if u >= 3 || v >= 3 {
            return None;
        }
        let mid = [
            (edges[u] + edges[u + 1]) * 0.5,
            (edges[v] + edges[v + 1]) * 0.5,
        ];
        match quad.flags & assets::MODEL_QUAD_FLAG_FACE_MASK {
            1 | 2 => {
                centroid.x = mid[0];
                centroid.z = mid[1];
            }
            3 | 4 => {
                centroid.z = mid[0];
                centroid.y = mid[1];
            }
            5 | 6 => {
                centroid.x = mid[0];
                centroid.y = mid[1];
            }
            _ => return None,
        }
    }
    let has_offset = model_ref[0] & meshing::MODEL_REF_FLAG_RANDOM_OFFSET != 0;
    if bamboo {
        let transform = model_ref[0] >> 12;
        let mut offset = assets::bamboo::quad_offset(transform, quad_index);
        if has_offset {
            let default = block_transform::bamboo::offset_from_transform(transform);
            offset = std::array::from_fn(|axis| offset[axis] - default[axis]);
        }
        centroid += Vec3::from_array(offset);
    }
    if has_offset {
        let base = model_ref[2] as usize;
        let records = model_lighting.get(base.checked_sub(2)?..base)?;
        centroid += Vec3::from_array(meshing::PackedQuadLighting::offset_from_prefix([
            records[0], records[1],
        ]));
    }
    let block = Vec3::new(
        (model_ref[0] & 15) as f32,
        ((model_ref[0] >> 4) & 15) as f32,
        ((model_ref[0] >> 8) & 15) as f32,
    );
    Some((
        Vec3::new(chunk_x, chunk_y, chunk_z) + block + centroid,
        [
            local_model_ref.checked_add(model_record_base)?,
            encoded_quad,
        ],
    ))
}

pub(in crate::chunk) fn sort_transparent_model_candidates(
    camera_position: Vec3,
    candidates: Arc<[TransparentModelSortCandidate]>,
) -> Vec<TransparentModelSortBatch> {
    let metric = TransparentFaceMetric::new(camera_position);
    let mut groups =
        HashMap::<Entity, (SubChunkKey, Range<u32>, Vec<TransparentModelSortCandidate>)>::new();
    for candidate in candidates.iter().cloned() {
        let entry = groups
            .entry(candidate.entity)
            .or_insert_with(|| (candidate.key, candidate.draw_range.clone(), Vec::new()));
        entry.2.push(candidate);
    }
    let mut groups = groups.into_values().collect::<Vec<_>>();
    groups.sort_by_key(|(key, range, _)| (*key, range.start));
    groups
        .into_iter()
        .map(|(key, draw_range, mut candidates)| {
            let class = metric.class(key);
            let metric = metric.for_chunk(key);
            candidates.sort_by(|left, right| {
                metric
                    .distance(right.centroid)
                    .total_cmp(&metric.distance(left.centroid))
                    .then_with(|| left.stable_index.cmp(&right.stable_index))
            });
            TransparentModelSortBatch {
                draw_range,
                class,
                words: candidates
                    .into_iter()
                    .map(|candidate| candidate.words)
                    .collect::<Vec<_>>()
                    .into_boxed_slice(),
            }
        })
        .collect()
}

pub(in crate::chunk) fn take_transparent_model_upload_batches(
    batches: &mut VecDeque<TransparentModelSortBatch>,
    upload_cap: usize,
) -> Vec<TransparentModelSortBatch> {
    let mut upload_remaining = upload_cap;
    let mut selected = Vec::new();
    while let Some(batch) = batches.front() {
        if batch.words.len() > upload_remaining {
            break;
        }
        upload_remaining -= batch.words.len();
        selected.push(
            batches
                .pop_front()
                .expect("front batch remains available while selecting uploads"),
        );
    }
    selected
}

/// Model entities in `key` whose order, once `pending` batches land, is not sorted for it.
fn stale_model_entities<'a>(
    orders: &'a TransparentModelDrawOrders,
    pending: Option<&'a TransparentModelStagedSort>,
    key: &'a TransparentModelSortKey,
) -> impl Iterator<Item = Entity> + 'a {
    let pending = pending.filter(|staged| staged.key.address == key.address);
    key.address
        .allocations
        .iter()
        .filter(move |identity| {
            if identity.draw_range.is_empty() {
                return false;
            }
            let pending = pending.and_then(|staged| {
                staged
                    .batches
                    .iter()
                    .find(|batch| batch.draw_range == identity.draw_range)
            });
            let class = pending.map_or_else(|| orders.class(identity), |batch| Some(batch.class));
            class != Some(key.order_camera.class(identity.key))
        })
        .map(|identity| identity.entity)
}

/// Sorts only the groups that are stale against the latest uploaded and pending orders.
fn start_transparent_model_sort(
    runtime: &TransparentModelSortRuntime,
    mut work: TransparentModelSortWork,
) {
    let stale = stale_model_entities(&runtime.draw_orders, runtime.staged.as_ref(), &work.key)
        .collect::<HashSet<_>>();
    if work
        .candidates
        .iter()
        .any(|candidate| !stale.contains(&candidate.entity))
    {
        work.candidates = work
            .candidates
            .iter()
            .filter(|candidate| stale.contains(&candidate.entity))
            .cloned()
            .collect();
    }
    spawn_transparent_model_sort(runtime.result_sender.clone(), work);
}

/// Stages only results for the current view and retained inputs, then releases queued work.
fn stage_transparent_model_result(
    runtime: &mut TransparentModelSortRuntime,
    result: TransparentModelWorkerResult,
    key: &TransparentModelSortKey,
) -> Option<(ViewSortGeneration, TransparentModelSortWork)> {
    let next = runtime.gate.complete(result.generation);
    if result.key.view_entity == key.view_entity && result.key.address == key.address {
        // An unchanged order needs only its new class, never a GPU write or new revision.
        let mut batches = result.batches;
        batches.retain(|batch| {
            !runtime
                .draw_orders
                .reclassify_unchanged(&result.key.address, batch)
        });
        runtime.staged = Some(TransparentModelStagedSort {
            key: result.key,
            batches: batches.into(),
        });
    }
    next
}

pub(in crate::chunk) fn spawn_transparent_model_sort(
    sender: SyncSender<TransparentModelWorkerResult>,
    work: TransparentModelSortWork,
) {
    let work = move || {
        let batches = sort_transparent_model_candidates(work.camera_position, work.candidates);
        let _ = sender.try_send(TransparentModelWorkerResult {
            generation: work.generation,
            key: work.key,
            batches,
        });
    };
    #[cfg(not(target_arch = "wasm32"))]
    rayon::spawn(work);
    #[cfg(target_arch = "wasm32")]
    crate::browser_jobs::submit(crate::browser_jobs::Lane::Models, work);
}

/// Observes every visible model allocation in visible order and publishes their address with
/// its ref total, or returns `None` after logging the first unsortable allocation.
fn scan_visible_models(
    runtime: &mut TransparentModelSortRuntime,
    visible: &VisibleTransparentChunks,
    instances: &Query<&ChunkRenderInstance>,
    allocations: &Query<&GpuChunkAllocation>,
    texture_assets: &ChunkTextureAssets,
) -> Option<(TransparentModelAddressIdentity, usize)> {
    runtime.preparation_cache.begin_frame(texture_assets);
    let mut total_refs = 0_usize;
    for entity in visible.sorted_models() {
        let Ok(allocation) = allocations.get(entity) else {
            continue;
        };
        let (Some(model_range), Some(draw_range)) = (
            allocation.model_range.clone(),
            allocation.transparent_model_draw_range.clone(),
        ) else {
            continue;
        };
        let Ok(instance) = instances.get(entity) else {
            continue;
        };
        if !transparent_model_allocation_matches(instance, allocation) {
            continue;
        }
        if !model_range.start.is_multiple_of(4)
            || !draw_range.start.is_multiple_of(2)
            || !draw_range.end.is_multiple_of(2)
        {
            bevy::log::error!(key = ?allocation.key, "transparent model sort ranges are misaligned");
            return None;
        }
        let ref_count = draw_range.end.saturating_sub(draw_range.start) as usize / 2;
        if ref_count > DEFAULT_TRANSPARENT_UPLOAD_REFS_PER_FRAME {
            bevy::log::error!(key = ?allocation.key, "one transparent model sub-chunk exceeds the per-frame sort upload cap");
            return None;
        }
        total_refs = total_refs.saturating_add(ref_count);
        if total_refs > MAX_TRANSPARENT_DRAW_REFS {
            bevy::log::error!("visible transparent model refs exceed the hard sort ceiling");
            return None;
        }
        runtime.preparation_cache.observe(
            TransparentModelAllocationIdentity {
                entity,
                key: allocation.key,
                generation: allocation.generation,
                model_range,
                draw_range,
            },
            instance,
        );
    }
    let address = runtime.preparation_cache.finish_frame(
        &mut runtime.draw_orders,
        visible.model_revision(),
        total_refs,
    );
    Some((address, total_refs))
}

/// Extracted cameras that have a visible-entity list to sort for.
type SortViews<'w, 's> = Query<
    'w,
    's,
    (Entity, &'static ExtractedView),
    (With<ExtractedCamera>, With<RenderVisibleEntities>),
>;

#[allow(clippy::too_many_arguments)]
pub(in crate::chunk) fn prepare_transparent_model_sorts(
    views: SortViews,
    instances: Query<&ChunkRenderInstance>,
    allocations: Query<&GpuChunkAllocation>,
    visible: Res<VisibleTransparentChunks>,
    texture_assets: Res<ChunkTextureAssets>,
    mut arena: ResMut<ChunkGpuArena>,
    upload_queue: TerrainUploadQueue,
    transparent_runtime: Res<TransparentSortRuntime>,
    mut upload_budget: ResMut<TransparentUploadBudget>,
    mut runtime: ResMut<TransparentModelSortRuntime>,
) {
    let changes = arena.transparent_model_changes.take();
    runtime
        .draw_orders
        .refresh(&arena.allocations, changes, |entity| {
            instances.get(entity).ok()
        });
    let Some((view_entity, view)) = views
        .iter()
        .find(|(entity, _)| transparent_runtime.view_entity == Some(*entity))
    else {
        runtime.requested = None;
        runtime.committed = None;
        runtime.staged = None;
        runtime.candidate_cache = None;
        runtime.preparation_cache.clear();
        return;
    };
    debug_assert_eq!(visible.view(), Some(view_entity));
    let position = view.world_from_view.translation();
    if !position.is_finite() {
        return;
    }
    // Only a changed visible model, mesh or carrier can change what a scan observes.
    let retained = runtime
        .preparation_cache
        .retained(visible.model_revision(), &texture_assets);
    let Some((address, total_refs)) = retained.or_else(|| {
        scan_visible_models(
            &mut runtime,
            &visible,
            &instances,
            &allocations,
            &texture_assets,
        )
    }) else {
        return;
    };
    if runtime
        .candidate_cache
        .as_ref()
        .is_some_and(|cache| cache.address != address)
    {
        runtime.candidate_cache = None;
    }
    let metric = TransparentFaceMetric::new(position);
    let near = runtime
        .near_allocations
        .any_near(metric, &address.allocations);
    let key = TransparentModelSortKey {
        view_entity,
        order_camera: metric.order_camera_with_near(near),
        address: address.clone(),
    };

    if runtime.staged.as_ref().is_some_and(|staged| {
        staged.key.view_entity != key.view_entity || staged.key.address != key.address
    }) {
        runtime.staged = None;
    }
    let completed = if runtime.staged.is_none() {
        runtime
            .result_receiver
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .try_recv()
            .ok()
    } else {
        None
    };
    if let Some(result) = completed {
        let next = stage_transparent_model_result(&mut runtime, result, &key);
        // A queued job omits only groups that stay sorted for it once this result lands.
        if let Some((_generation, work)) = next {
            start_transparent_model_sort(&runtime, work);
        }
    }
    if let Some(mut staged) = runtime.staged.take() {
        let batches =
            take_transparent_model_upload_batches(&mut staged.batches, upload_budget.remaining());
        let uploaded_refs = batches.iter().map(|batch| batch.words.len()).sum();
        if !upload_budget.consume(uploaded_refs) {
            runtime.staged = Some(staged);
            bevy::log::error!(
                "transparent model sort batches exceed the shared per-frame reference upload budget"
            );
            return;
        }
        if !batches.is_empty() {
            runtime.committed = None;
        }
        for batch in batches {
            if write_geometry_stream_words(
                &arena,
                upload_queue.uploads(),
                u64::from(batch.draw_range.start) * GEOMETRY_STREAM_WORD_BYTES,
                bytemuck::cast_slice(&batch.words),
            )
            .is_err()
            {
                return;
            }
            runtime.draw_orders.publish(&staged.key.address, batch);
        }
        if !staged.batches.is_empty() {
            runtime.staged = Some(staged);
        } else if stale_model_entities(&runtime.draw_orders, None, &staged.key)
            .next()
            .is_none()
        {
            runtime.committed = Some(staged.key);
        } else if runtime
            .requested
            .as_ref()
            .is_some_and(|(_, requested)| requested == &staged.key)
        {
            // An overlapping result replaced groups this one omitted; schedule them again.
            runtime.requested = None;
        }
    }
    if runtime.committed.as_ref() == Some(&key)
        || runtime.staged.is_some()
        || runtime
            .requested
            .as_ref()
            .is_some_and(|(_, requested)| requested == &key)
    {
        return;
    }

    if total_refs == 0 {
        runtime.requested = None;
        runtime.staged = None;
        runtime.committed = Some(key);
        runtime.candidate_cache = Some(TransparentModelCandidateCache {
            address,
            candidates: Arc::from([]),
        });
        return;
    }

    if stale_model_entities(&runtime.draw_orders, None, &key)
        .next()
        .is_none()
    {
        runtime.requested = None;
        runtime.committed = Some(key);
        return;
    }
    let candidates = {
        let runtime = &mut *runtime;
        let Some(candidates) = runtime.preparation_cache.candidates(
            &mut runtime.candidate_cache,
            &address,
            total_refs,
            texture_assets.assets().model_templates(),
            texture_assets.assets().model_quads(),
        ) else {
            return;
        };
        candidates
    };
    runtime.next_generation = runtime.next_generation.wrapping_add(1).max(1);
    let generation = ViewSortGeneration(runtime.next_generation);
    runtime.requested = Some((generation, key.clone()));
    runtime.committed = None;
    let work = TransparentModelSortWork {
        generation,
        key,
        camera_position: position,
        candidates,
    };
    let (start, _) = runtime.gate.submit_with_replacement(generation, work);
    if let Some((_generation, work)) = start {
        start_transparent_model_sort(&runtime, work);
    }
}

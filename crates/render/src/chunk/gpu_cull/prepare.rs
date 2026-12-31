//! Per-frame preparation: record sync, uploads, the depth pyramid and the cull uniforms.

use crate::upload_staging::FrameUploads;
use render_scene::{ChunkBiomeTints, ChunkRenderInstance, RuntimeStageProfiler};

use bevy::{
    camera::{MainPassResolutionOverride, primitives::Frustum},
    render::{
        Extract,
        render_resource::{CachedRenderPipelineId, TextureViewId},
        sync_world::RenderEntity,
        view::ViewDepthStencilTexture,
    },
};

use crate::chunk::*;

use super::{
    GpuCullFrame, GpuCullSubmission,
    kernels::{CullKernels, HizPyramid, PyramidBindings},
    model::{
        CullCamera, CullPhase, CullRecord, CullStream, CullViewInput, CullViewUniform, STREAM_COUNT,
    },
    order::{DrawOrder, eye_sub_chunk},
    slots::{CullSlots, cull_record},
    storage::CullStorage,
};

/// Render entities whose main-world chunk is not inherited-visible (the cave culler hides them).
#[derive(Resource, Default)]
pub(in crate::chunk) struct ChunkHiddenEntities {
    pub(super) hidden: HashSet<Entity>,
    pub(super) changed: Vec<Entity>,
    /// Moves whenever `hidden` changes; shader-pack draw lists rebuild only then.
    revision: u64,
}

impl ChunkHiddenEntities {
    /// Whether the cave culler hides render entity `entity`.
    pub(in crate::chunk) fn contains(&self, entity: Entity) -> bool {
        self.hidden.contains(&entity)
    }

    /// Visibility changes stay available to both native and shader-pack preparation.
    pub(in crate::chunk) fn changes(&self) -> &[Entity] {
        &self.changed
    }

    /// Moves whenever the hidden set changes.
    pub(in crate::chunk) fn revision(&self) -> u64 {
        self.revision
    }
}

pub(super) struct PreparedPyramid {
    pub(super) pyramid: HizPyramid,
    pub(super) depth: TextureViewId,
    pub(super) bindings: PyramidBindings,
}
pub(super) struct PreparedCullDraws<'a> {
    pub(super) args: &'a Buffer,
    pub(super) counts: &'a Buffer,
    /// The vertex buffer every culled pipeline reads its draw's offsets from.
    pub(super) offsets: &'a Buffer,
    pub(super) capacity: u32,
    /// Per-stream draw ceilings from [`CullSlots::draw_bounds`].
    pub(super) draw_bounds: [u32; STREAM_COUNT],
    pub(super) submission: GpuCullSubmission,
}

/// The record table plus the GPU state of the culled view.
#[derive(Resource)]
pub(in crate::chunk) struct GpuCull {
    pub(super) kernels: CullKernels,
    pub(super) submission: GpuCullSubmission,
    storage: Option<CullStorage>,
    pub(super) uploaded_uniforms: [Option<CullViewUniform>; super::model::PHASE_COUNT],
    pub(super) ready: bool,
    failed: crate::gpu_allocation::FailedRequests<u32>,
    args: Option<Buffer>,
    draw_counts: Option<Buffer>,
    draw_offsets: Option<Buffer>,
    pub(super) table: CullSlots,
    order: DrawOrder,
    pub(super) pyramid: Option<PreparedPyramid>,
    pub(super) raster: Option<super::raster::RasterCull>,
    pub(super) raster_enabled: bool,
    pub(super) raster_orders: [Vec<u32>; 2],
    pub(super) raster_orders_dirty: bool,
    /// A failed publication leaves old visibility on the device until its next consumer.
    reset_history: std::sync::atomic::AtomicBool,
    pub(super) depth_pipelines: HashMap<CachedRenderPipelineId, CachedRenderPipelineId>,
    pub(super) raster_viewport: [f32; 4],
    pub(super) bind_groups: Option<[wgpu::BindGroup; 2]>,
    bound_pyramid: Option<TextureViewId>,
    pub(super) prepared_view: Option<Entity>,
}

impl GpuCull {
    pub(super) fn new(device: &RenderDevice, submission: GpuCullSubmission) -> Self {
        Self {
            kernels: CullKernels::new(device.wgpu_device()),
            submission,
            storage: None,
            uploaded_uniforms: default(),
            ready: false,
            failed: default(),
            args: None,
            draw_counts: None,
            draw_offsets: None,
            table: CullSlots::default(),
            order: DrawOrder::default(),
            pyramid: None,
            raster: None,
            raster_enabled: false,
            raster_orders: Default::default(),
            raster_orders_dirty: true,
            reset_history: default(),
            depth_pipelines: Default::default(),
            raster_viewport: [0.0; 4],
            bind_groups: None,
            bound_pyramid: None,
            prepared_view: None,
        }
    }

    /// Replaces storage and rewrites every record and draw order into it.
    fn install_storage(&mut self, storage: CullStorage) {
        self.args = Some(Buffer::from(storage.args.clone()));
        self.draw_counts = Some(Buffer::from(storage.draw_counts.clone()));
        self.draw_offsets = Some(Buffer::from(storage.draw_offsets.clone()));
        self.storage = Some(storage);
        *self.reset_history.get_mut() = false;
        self.raster_orders_dirty = true;
        self.uploaded_uniforms = default();
        self.bind_groups = None;
        self.raster = None;
        self.table.mark_all_dirty();
        self.order.mark_stale();
    }

    /// Stage changed phases under one error scope and staging lock. A failed batch may have
    /// queued a prefix, so retry each attempted phase even if its previous bytes return.
    fn prepare_uniforms(
        &mut self,
        uploads: &FrameUploads,
        uniforms: &[CullViewUniform; super::model::PHASE_COUNT],
    ) -> Result<(), crate::gpu_allocation::TerrainWriteError> {
        let mut indices = [0; super::model::PHASE_COUNT];
        let mut count = 0;
        for (index, (old, uniform)) in self.uploaded_uniforms.iter_mut().zip(uniforms).enumerate() {
            if old
                .as_ref()
                .is_some_and(|old| bytemuck::bytes_of(old) == bytemuck::bytes_of(uniform))
            {
                continue;
            }
            *old = None;
            indices[count] = index;
            count += 1;
        }
        if count == 0 {
            return Ok(());
        }
        let storage = self.storage.as_ref().expect("records were uploaded");
        crate::gpu_allocation::terrain_write(
            &uploads.device,
            "terrain cull uniform upload",
            (count * size_of::<CullViewUniform>()) as u64,
            || {
                uploads.write_generated(count, |slot| {
                    let index = indices[slot];
                    (
                        &storage.uniforms[index],
                        0,
                        bytemuck::bytes_of(&uniforms[index]),
                    )
                });
            },
        )?;
        for &index in &indices[..count] {
            self.uploaded_uniforms[index] = Some(uniforms[index]);
        }
        Ok(())
    }

    /// Resets derived records and temporal visibility while retaining physical storage.
    pub(super) fn invalidate_publication(&mut self) {
        self.table = default();
        self.order = default();
        self.failed = default();
        self.ready = false;
        self.bind_groups = None;
        self.raster = None;
        self.raster_orders = default();
        self.prepared_view = None;
        self.raster_orders_dirty = true;
        *self.reset_history.get_mut() = self.storage.is_some();
    }

    /// Enables the experiment only after the adapter and developer override admit it.
    pub(super) fn enable_raster(&mut self) {
        self.raster_enabled = true;
    }

    pub(super) fn slot_count(&self) -> u32 {
        self.table.slot_count()
    }

    /// Prepared indirect buffers and their live-slot/capacity bounds for `view`.
    pub(super) fn prepared_draws(&self, view: Entity) -> Option<PreparedCullDraws<'_>> {
        (self.prepared_view == Some(view)).then_some(())?;
        Some(PreparedCullDraws {
            args: self.args.as_ref()?,
            counts: self.draw_counts.as_ref()?,
            offsets: self.draw_offsets.as_ref()?,
            capacity: self.storage.as_ref()?.capacity,
            draw_bounds: self.table.draw_bounds(),
            submission: self.submission,
        })
    }

    /// Samples rejection feedback without changing the visibility used for drawing.
    pub(super) fn encode_feedback(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        feedback: &super::feedback::GpuCullFeedback,
    ) {
        if let Some(storage) = &self.storage {
            feedback.encode(encoder, &storage.record_draws);
        }
    }

    /// Clears invalidated history on the selected view's encoder before the early dispatch.
    pub(super) fn clear_before_cull(&self, encoder: &mut wgpu::CommandEncoder) {
        use std::sync::atomic::Ordering;
        if self.reset_history.load(Ordering::Relaxed) {
            let storage = self.storage.as_ref().expect("prepared cull has storage");
            encoder.clear_buffer(&storage.history, 0, None);
            self.reset_history.store(false, Ordering::Relaxed);
        }
        if self.submission == GpuCullSubmission::Fixed
            && let Some(args) = &self.args
        {
            encoder.clear_buffer(args, 0, None);
        }
    }
}

/// CPU terrain already uses inherited visibility. Only pack expansion needs a copy.
pub(super) fn install_visibility(render_app: &mut SubApp, gpu_culling: bool) {
    render_app
        .init_resource::<ChunkHiddenEntities>()
        .add_systems(Render, forget_removed_chunks.in_set(RenderSystems::Cleanup));
    if gpu_culling {
        render_app.add_systems(ExtractSchedule, extract_hidden_chunks);
    } else {
        render_app.add_systems(
            ExtractSchedule,
            extract_hidden_chunks.run_if(has_pack_camera),
        );
    }
}

fn has_pack_camera(
    cameras: Extract<Query<(), With<render_scene::shaderpack::ShaderPackRendering>>>,
) -> bool {
    !cameras.is_empty()
}

/// Deleted render entities need no change notification to either draw path.
fn forget_removed_chunks(
    mut hidden: ResMut<ChunkHiddenEntities>,
    mut removed: RemovedComponents<ChunkRenderInstance>,
) {
    for entity in removed.read() {
        hidden.hidden.remove(&entity);
    }
}

type VisibilityInputs<'w, 's> = (
    visibility::ShownChunks<'w, 's>,
    Query<'w, 's, RenderEntity>,
    Option<Res<'w, visibility::ChunkVisibilitySet>>,
);

/// Checks change ticks in contiguous runs and resolves render entities only for changed chunks.
fn extract_hidden_chunks(
    mut hidden: ResMut<ChunkHiddenEntities>,
    inputs: Extract<VisibilityInputs>,
) {
    use bevy::prelude::DetectChanges;
    let (chunks, entities, published) = &*inputs;
    if !hidden.changed.is_empty() {
        hidden.changed.clear();
    }
    // The main pass already checked inherited visibility. Its resource tick spans skipped
    // pack frames too. Standalone extractors without the publisher still scan directly.
    if published.as_ref().is_some_and(|set| !set.is_changed()) {
        return;
    }
    visibility::for_each_visibility_change(chunks, |main, shown| {
        let Ok(entity) = entities.get(main) else {
            return;
        };
        let changed = if shown {
            hidden.hidden.remove(&entity)
        } else {
            hidden.hidden.insert(entity)
        };
        if changed {
            hidden.changed.push(entity);
            hidden.revision += 1;
        }
    });
}

pub(super) type CullViewComponents = (
    &'static ExtractedView,
    &'static Frustum,
    Option<&'static ViewDepthStencilTexture>,
    &'static Msaa,
    Option<&'static MainPassResolutionOverride>,
);

/// Publishes cull storage before queueing, so failure selects ordinary terrain draws.
pub(super) fn upload_gpu_cull(
    mut cull: ResMut<GpuCull>,
    hidden: Res<ChunkHiddenEntities>,
    changed: Query<
        (Entity, &GpuChunkAllocation, Option<&ChunkRenderInstance>),
        Changed<GpuChunkAllocation>,
    >,
    mut removed: RemovedComponents<GpuChunkAllocation>,
    biome_tints: Res<ChunkBiomeTints>,
    uploads: FrameUploads,
    profiler: Option<Res<RuntimeStageProfiler>>,
) {
    let _timer = profiler
        .as_deref()
        .map(|profiler| profiler.time(RuntimeStage::IndirectPreparation));
    let cull = &mut *cull;
    for entity in removed.read() {
        cull.table.remove(entity);
    }
    cull.table
        .set_tint(biome_tints.table_identity(), &hidden.hidden);
    for (entity, allocation, instance) in &changed {
        let record = cull_record(allocation, instance);
        let slot = allocation.metadata_index;
        cull.table.update(
            entity,
            slot,
            allocation.tint_identity,
            record,
            &hidden.hidden,
        );
    }
    for &entity in hidden.changes() {
        cull.table.refresh_entity(entity, &hidden.hidden);
    }
    cull.table.trim();
    // Drain edits even while hidden, so dirty records cannot accumulate behind a disabled stream.
    cull.ready = cull.slot_count() != 0
        && upload_records(cull, &uploads).is_ok()
        && cull.table.draw_bounds() != [0; STREAM_COUNT];
}

/// Prepares the selected view after queueing has confirmed usable cull storage.
pub(super) fn prepare_gpu_cull(
    mut cull: ResMut<GpuCull>,
    frame: Res<GpuCullFrame>,
    mut feedback: ResMut<super::feedback::GpuCullFeedback>,
    (views, fog): (
        Query<CullViewComponents>,
        Option<Res<visibility::fog::FogCulledViews>>,
    ),
    uploads: FrameUploads,
    profiler: Option<Res<RuntimeStageProfiler>>,
) {
    let _timer = profiler
        .as_deref()
        .map(|profiler| profiler.time(RuntimeStage::IndirectPreparation));
    let cull = &mut *cull;
    if !cull.ready || cull.slot_count() == 0 {
        return;
    }
    let device = &uploads.device;
    let Some(view) = frame.view else {
        return;
    };
    let Ok((extracted, frustum, depth, msaa, resolution_override)) = views.get(view.entity) else {
        return;
    };
    let depth = sampleable_depth(depth, resolution_override);
    let raster_depth = depth.filter(|depth| {
        let size = depth.texture().size();
        let vp = extracted.viewport;
        cull.raster_enabled
            && vp.z > 0
            && vp.w > 0
            && vp
                .x
                .checked_add(vp.z)
                .is_some_and(|right| right <= size.width)
            && vp
                .y
                .checked_add(vp.w)
                .is_some_and(|bottom| bottom <= size.height)
    });
    if let Some(depth) = raster_depth {
        let format = depth.texture().format();
        if cull
            .raster
            .as_ref()
            .is_none_or(|raster| raster.format != format || raster.samples != msaa.samples())
        {
            cull.raster =
                crate::gpu_allocation::checked(device, "terrain raster occlusion", 0, || {
                    super::raster::RasterCull::new(
                        device.wgpu_device(),
                        cull.storage.as_ref().expect("records uploaded"),
                        cull.kernels.workgroup,
                        format,
                        msaa.samples(),
                    )
                });
        }
    } else {
        cull.raster = None;
    }
    cull.raster_viewport = extracted.viewport.as_vec4().to_array();
    prepare_pyramid(
        &mut cull.pyramid,
        &cull.kernels,
        device,
        depth.filter(|_| !cull.raster_enabled),
        *msaa,
    );
    let slots = cull.slot_count();
    let capacity = cull
        .storage
        .as_ref()
        .expect("records were uploaded")
        .capacity;
    let hiz_mips = cull
        .pyramid
        .as_ref()
        .map_or(0, |prepared| prepared.pyramid.mip_count());
    let depth_size = cull
        .pyramid
        .as_ref()
        .map_or([1, 1], |prepared| prepared.pyramid.depth_size);
    let input = cull_view_input(extracted, frustum, depth_size, hiz_mips);
    let fog = fog.as_deref().and_then(|culls| culls.of(view.main.id()));
    let uniforms = CullPhase::ALL.map(|phase| {
        let mut uniform =
            CullViewUniform::new(&input, phase, slots, capacity, cull.kernels.workgroup)
                .with_fog(fog);
        if cull.raster_enabled {
            uniform.depth[3] = if cull.raster.is_some() {
                super::model::OCCLUSION_RASTER
            } else {
                super::model::OCCLUSION_ORDERED_FALLBACK
            };
            uniform.order[2] = cull.raster_orders[0].len() as u32;
        }
        uniform
    });
    if cull.prepare_uniforms(&uploads, &uniforms).is_err() {
        return;
    }
    let storage = cull.storage.as_ref().expect("records were uploaded");
    let pyramid_id = cull.pyramid.as_ref().map(|prepared| prepared.depth);
    if cull.bind_groups.is_none() || cull.bound_pyramid != pyramid_id {
        cull.bind_groups = Some(cull.kernels.bind_groups(
            device.wgpu_device(),
            storage,
            cull.pyramid.as_ref().map(|prepared| &prepared.pyramid),
        ));
        cull.bound_pyramid = pyramid_id;
    }
    if cull.raster_enabled {
        if cull.raster_orders_dirty || cull.order.slots().len() != cull.table.records().len() {
            cull.order
                .set_visible_prefix(&cull.raster_orders[1], cull.table.records().len());
        }
        if cull.raster_orders_dirty
            && crate::gpu_allocation::terrain_write(
                device,
                "terrain cull order upload",
                storage.enabled.size(),
                || {
                    uploads.write_generated(cull.raster_orders.len(), |index| {
                        (
                            &storage.enabled,
                            storage.order_offset(index as u32, 0),
                            bytemuck::cast_slice(&cull.raster_orders[index]),
                        )
                    });
                },
            )
            .is_err()
        {
            return;
        }
        cull.raster_orders_dirty = false;
    } else {
        cull.order.update(
            cull.table.records(),
            eye_sub_chunk(extracted.world_from_view.translation()),
        );
        if let Some((first, slots)) = cull.order.take_stale()
            && crate::gpu_allocation::terrain_write(
                device,
                "terrain cull order upload",
                std::mem::size_of_val(slots) as u64,
                || {
                    uploads.write(
                        &storage.enabled,
                        storage.order_offset(0, first),
                        bytemuck::cast_slice(slots),
                    )
                },
            )
            .is_err()
        {
            cull.order.mark_stale();
            return;
        }
    }
    cull.prepared_view = Some(view.entity);
    let work = super::work_admission::SubmittedWork {
        records: cull.table.records(),
        order: cull.order.slots(),
        camera: input.camera,
        index_counts: input.index_counts,
    };
    feedback.prepare(
        device,
        view.entity,
        slots,
        &storage.record_draws,
        Some(work),
    );
}

/// Grows storage and writes a complete table, retaining the old buffers on failure.
fn upload_records(
    cull: &mut GpuCull,
    uploads: &FrameUploads,
) -> Result<(), crate::gpu_allocation::TerrainWriteError> {
    let device = &*uploads.device;
    let slots = cull.slot_count();
    if cull
        .storage
        .as_ref()
        .is_none_or(|storage| storage.capacity < slots)
    {
        let capacity = CullStorage::capacity(&device.limits(), slots)
            .ok_or(crate::gpu_allocation::TerrainWriteError)?;
        let storage = cull
            .failed
            .attempt(Entity::PLACEHOLDER, capacity, || {
                crate::gpu_allocation::terrain_checked(
                    device,
                    "terrain cull storage",
                    super::model::draw_offset_bytes(capacity),
                    || CullStorage::new(device.wgpu_device(), capacity, cfg!(test)),
                )
            })
            .ok_or(crate::gpu_allocation::TerrainWriteError)?;
        cull.install_storage(storage);
    }
    let storage = cull.storage.as_ref().expect("storage was just ensured");
    let uploaded = (|| {
        write_dirty_records(&mut cull.table, uploads, &storage.records)?;
        if cull.table.take_enabled_dirty() {
            let enabled = cull.table.enabled();
            let words = enabled.len().min((storage.capacity as usize).div_ceil(32));
            if words != 0 {
                #[cfg(feature = "tracy")]
                let _span = bevy::log::info_span!(
                    "terrain.cull_enabled_write",
                    bytes = words * std::mem::size_of::<u32>()
                )
                .entered();
                crate::gpu_allocation::terrain_write(
                    device,
                    "terrain cull enabled upload",
                    words as u64 * 4,
                    || uploads.write(&storage.enabled, 0, bytemuck::cast_slice(&enabled[..words])),
                )?;
            }
        }
        Ok(())
    })();
    if uploaded.is_err() {
        cull.table.mark_all_dirty();
    }
    uploaded
}

/// The view's depth when a pyramid can seed from it at full resolution.
pub(super) fn sampleable_depth<'a>(
    depth: Option<&'a ViewDepthStencilTexture>,
    resolution_override: Option<&MainPassResolutionOverride>,
) -> Option<&'a ViewDepthStencilTexture> {
    depth.filter(|depth| {
        resolution_override.is_none()
            && depth
                .texture()
                .usage()
                .contains(TextureUsages::TEXTURE_BINDING)
    })
}

/// Writes every dirty CPU record in contiguous runs after storage capacity is ensured.
pub(super) fn write_dirty_records(
    table: &mut CullSlots,
    uploads: &FrameUploads,
    records: &wgpu::Buffer,
) -> Result<(), crate::gpu_allocation::TerrainWriteError> {
    let record_bytes = std::mem::size_of::<CullRecord>() as u64;
    let dirty = table.take_dirty();
    let source = table.records();
    for run in dirty.chunk_by(|left, right| left + 1 == *right) {
        let (first, last) = (run[0] as usize, run[run.len() - 1] as usize);
        #[cfg(feature = "tracy")]
        let _span = bevy::log::info_span!(
            "terrain.cull_records_write",
            first,
            records = run.len(),
            bytes = run.len() as u64 * record_bytes,
        )
        .entered();
        crate::gpu_allocation::terrain_write(
            &uploads.device,
            "terrain cull records upload",
            run.len() as u64 * record_bytes,
            || {
                uploads.write(
                    records,
                    first as u64 * record_bytes,
                    bytemuck::cast_slice(&source[first..=last]),
                )
            },
        )?;
    }
    Ok(())
}

/// Keeps `prepared` seeded from `depth`, reusing the pyramid while the target size holds.
pub(super) fn prepare_pyramid(
    prepared: &mut Option<PreparedPyramid>,
    kernels: &CullKernels,
    device: &RenderDevice,
    depth: Option<&ViewDepthStencilTexture>,
    msaa: Msaa,
) {
    let Some(depth) = depth else {
        *prepared = None;
        return;
    };
    let size = depth.texture().size();
    let depth_size = [size.width, size.height];
    let view = crate::scene_sampling::view_depth(depth);
    if prepared.as_ref().is_some_and(|prepared| {
        prepared.depth == view.id() && prepared.pyramid.depth_size == depth_size
    }) {
        return;
    }
    let limits = device.limits();
    if depth_size.iter().any(|&side| {
        side.checked_next_power_of_two()
            .is_none_or(|rounded| rounded / 2 > limits.max_texture_dimension_2d)
            || side.div_ceil(2).div_ceil(super::model::PYRAMID_WORKGROUP)
                > limits.max_compute_workgroups_per_dimension
    }) {
        *prepared = None;
        return;
    }
    let pyramid = prepared
        .take()
        .map(|prepared| prepared.pyramid)
        .filter(|pyramid| pyramid.depth_size == depth_size)
        .or_else(|| {
            crate::gpu_allocation::checked(
                device,
                "terrain hi-z pyramid",
                u64::from(size.width) * u64::from(size.height) * 4,
                || HizPyramid::new(device.wgpu_device(), depth_size),
            )
        });
    let Some(pyramid) = pyramid else {
        return;
    };
    let bindings =
        kernels.pyramid_bindings(device.wgpu_device(), view, msaa.samples() > 1, &pyramid);
    *prepared = Some(PreparedPyramid {
        pyramid,
        depth: view.id(),
        bindings,
    });
}

pub(super) fn cull_view_input(
    view: &ExtractedView,
    frustum: &Frustum,
    depth_size: [u32; 2],
    hiz_mips: u32,
) -> CullViewInput {
    let world_from_view = view.world_from_view.to_matrix().as_dmat4();
    let clip_from_world = view
        .clip_from_world
        .map(|matrix| matrix.as_dmat4())
        .unwrap_or_else(|| view.clip_from_view.as_dmat4() * world_from_view.inverse());
    let eye = pipeline::solid::solid_cull_camera(view);
    CullViewInput {
        planes: std::array::from_fn(|index| frustum.half_spaces[index].normal_d().to_array()),
        clip_from_world: clip_from_world.to_cols_array_2d(),
        camera: CullCamera::new(eye),
        viewport: view.viewport.as_vec4().to_array(),
        depth_size,
        hiz_mips,
        index_counts: CullStream::ALL.map(|stream| match stream {
            CullStream::Model => MODEL_INDEX_COUNT,
            _ => STATIC_QUAD_INDICES.len() as u32,
        }),
    }
}

#[cfg(test)]
#[path = "storage_tests.rs"]
mod storage_tests;

#[cfg(test)]
#[path = "allocation_tests.rs"]
mod allocation_tests;

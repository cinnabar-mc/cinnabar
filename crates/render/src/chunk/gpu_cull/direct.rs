//! Occlusion for ordinary direct draws. Opt-in Metal admission probes a bounded current-frame
//! depth path for large views and keeps it active while it hides enough candidates. Devices use
//! readbacks only for an unchanged view. Both paths test depth from static opaque terrain;
//! asynchronous feedback admits work and never authorizes stale visibility after camera motion.

use render_scene::{ChunkBiomeTints, ChunkRenderInstance, RuntimeStageProfiler};

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU8, Ordering},
};

use bevy::{
    camera::{MainPassResolutionOverride, Viewport, primitives::Frustum},
    core_pipeline::{Core3d, Core3dSystems},
    render::{
        render_phase::DrawFunctionId,
        render_resource::{CachedRenderPipelineId, RenderPassDescriptor, StoreOp, TextureViewId},
        renderer::RenderContext,
        view::ViewDepthStencilTexture,
    },
};

use crate::chunk::*;
use crate::gpu_timing::readback::{ReadbackRing, SLOTS};

use super::{
    kernels::CullKernels,
    model::{CullPhase, CullViewUniform},
    occlusion::{OcclusionBasis, OcclusionHistory, VerdictTag},
    prepare::{
        ChunkHiddenEntities, CullViewComponents, PreparedPyramid, cull_view_input, prepare_pyramid,
        sampleable_depth, write_dirty_records,
    },
    slots::{CullSlots, cull_record},
    storage::{OcclusionStorage, occlusion_bytes},
};

const PENDING: u8 = 0;
const MAPPED: u8 = 1;
const FAILED: u8 = 2;

pub(in crate::chunk) fn direct_occlusion_supported(
    draw_mode: ChunkDrawMode,
    downlevel: DownlevelFlags,
    forced_cpu: bool,
    limits: &wgpu::Limits,
) -> bool {
    super::model::cull_workgroup(limits).is_some()
        && !forced_cpu
        && draw_mode == ChunkDrawMode::Direct
        && downlevel.contains(DownlevelFlags::COMPUTE_SHADERS)
}

/// The direct-drawn view chosen for occlusion this frame, filled while queueing.
#[derive(Resource, Default)]
pub(in crate::chunk) struct DirectOcclusionFrame {
    view: Option<QueuedView>,
    /// Render entities offered by the view, and whether each has solid cube faces.
    candidates: Vec<(Entity, bool)>,
    last_pose: Option<(Entity, Mat4, Mat4)>,
}

#[derive(Clone, Copy)]
struct QueuedView {
    entity: Entity,
    solid_pipeline: CachedRenderPipelineId,
    solid_draw: DrawFunctionId,
    terrain_pass: bool,
}

impl DirectOcclusionFrame {
    pub(in crate::chunk) fn clear(&mut self) {
        self.view = None;
        self.candidates.clear();
    }

    /// Starts the view's frame; `true` routes its solid terrain to the terrain pass, which
    /// runs only while the pose matches the previous frame's and a verdict is wanted.
    pub(in crate::chunk) fn begin(
        &mut self,
        entity: Entity,
        view: &ExtractedView,
        (solid_pipeline, solid_draw): (CachedRenderPipelineId, DrawFunctionId),
        wants_verdict: bool,
    ) -> bool {
        let pose = (
            entity,
            view.world_from_view.to_matrix(),
            view.clip_from_view,
        );
        let terrain_pass = wants_verdict && self.last_pose == Some(pose);
        self.last_pose = Some(pose);
        self.view = Some(QueuedView {
            entity,
            solid_pipeline,
            solid_draw,
            terrain_pass,
        });
        terrain_pass
    }

    /// Requests current-frame depth while keeping color draws in their original pass.
    pub(super) fn force_depth_pass(&mut self) {
        if let Some(view) = &mut self.view {
            view.terrain_pass = true;
        }
    }

    pub(in crate::chunk) fn push(&mut self, entity: Entity, solid: bool) {
        self.candidates.push((entity, solid));
    }
}

/// Per-frame work counters of the direct occlusion path.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::chunk) struct DirectOcclusionStats {
    /// Frustum- and cave-visible sub-chunks offered by the view.
    pub(in crate::chunk) candidates: u32,
    pub(in crate::chunk) skipped: u32,
    /// Sub-chunks whose solid faces the terrain pass drew.
    pub(in crate::chunk) solid_drawn: u32,
    pub(in crate::chunk) verdicts_applied: u64,
    /// Frames whose verdict was dropped because every readback slot was in flight.
    pub(in crate::chunk) verdicts_dropped: u64,
    /// Times every verdict was voided because resident geometry changed.
    pub(in crate::chunk) world_invalidations: u64,
}

/// Readback slot bookkeeping; a full ring drops that frame's verdict rather than wait.
#[derive(Default)]
pub(in crate::chunk) struct VerdictQueue {
    ring: ReadbackRing,
    tags: [Option<VerdictTag>; SLOTS],
    states: [Arc<AtomicU8>; SLOTS],
}

impl VerdictQueue {
    pub(in crate::chunk) fn acquire(&mut self, tag: VerdictTag) -> Option<usize> {
        let slot = self.ring.acquire()?;
        self.tags[slot] = Some(tag);
        Some(slot)
    }

    pub(in crate::chunk) fn release(&mut self, slot: usize) {
        self.tags[slot] = None;
        self.ring.release(slot);
    }

    /// Marks `slot` in flight; the returned state is for its map callback.
    pub(in crate::chunk) fn submit(&mut self, slot: usize) -> Arc<AtomicU8> {
        self.states[slot].store(PENDING, Ordering::Relaxed);
        self.ring.submit(slot);
        self.states[slot].clone()
    }

    /// Hands completed slots to `sink` oldest first, with `None` for a failed map.
    pub(in crate::chunk) fn drain(&mut self, mut sink: impl FnMut(usize, Option<&VerdictTag>)) {
        while let Some(slot) = self.ring.oldest_in_flight() {
            match self.states[slot].load(Ordering::Acquire) {
                PENDING => break,
                MAPPED => sink(slot, self.tags[slot].as_ref()),
                _ => sink(slot, None),
            }
            self.release(slot);
        }
    }

    /// Forgets every slot; callbacks still in flight land on detached states.
    fn reset(&mut self) {
        *self = Self::default();
    }

    #[cfg(test)]
    pub(in crate::chunk) fn complete(&self, slot: usize, ok: bool) {
        self.states[slot].store(if ok { MAPPED } else { FAILED }, Ordering::Release);
    }
}

struct TerrainPassPlan {
    view: Entity,
    solid_pipeline: CachedRenderPipelineId,
    solid_draw: DrawFunctionId,
    solid: Arc<[(Entity, MainEntity)]>,
    verdict: Option<usize>,
    slots: u32,
    encoded: AtomicBool,
}

/// Slot records, the pyramid, verdict readbacks and the skip set of the direct-drawn view.
#[derive(Resource)]
pub(in crate::chunk) struct DirectOcclusion {
    kernels: CullKernels,
    masks: super::unit_mask::UnitMasks,
    same_frame: bool,
    adaptive: bool,
    reset_masks: bool,
    admission: super::visibility_admission::VisibilityAdmission,
    /// Slot and submitted indices of every candidate behind each pending verdict.
    measured_candidates: [Vec<(u32, u64)>; SLOTS],
    capture_masks: bool,
    depth_pipelines: HashMap<CachedRenderPipelineId, CachedRenderPipelineId>,
    storage: Option<OcclusionStorage>,
    uploaded_uniform: Option<CullViewUniform>,
    pub(super) ready: bool,
    failed: crate::gpu_allocation::FailedRequests<u32>,
    readbacks: Vec<wgpu::Buffer>,
    table: CullSlots,
    generations: HashMap<Entity, u64>,
    tint: Option<ChunkBiomeTintIdentity>,
    pyramid: Option<PreparedPyramid>,
    bind_group: Option<(wgpu::BindGroup, TextureViewId)>,
    verdicts: VerdictQueue,
    history: OcclusionHistory,
    frame: u64,
    skip_view: Option<Entity>,
    skipped: HashSet<Entity>,
    /// The view as last prepared, which decides whether the next frame wants a verdict.
    last_view: Option<(Entity, OcclusionBasis, Frustum)>,
    plan: Option<TerrainPassPlan>,
    pub(in crate::chunk) stats: DirectOcclusionStats,
}

impl DirectOcclusion {
    /// Forgets derived records and verdicts while retaining allocated GPU storage.
    pub(super) fn invalidate_publication(&mut self) {
        self.table = default();
        self.ready = false;
        self.failed = default();
        self.generations.clear();
        self.tint = None;
        self.history.invalidate_world();
        self.bind_group = None;
        self.last_view = None;
        self.skip_view = None;
        self.skipped.clear();
        self.suppress_publication();
    }

    /// Stops the incomplete frame and returns its unsubmitted readback reservation.
    pub(super) fn suppress_publication(&mut self) {
        if let Some(plan) = self.plan.take()
            && let Some(slot) = plan.verdict
        {
            self.verdicts.release(slot);
        }
    }

    /// Whether this run uses a current-frame depth prepass and GPU-written unit masks.
    pub(in crate::chunk) fn same_frame(&self) -> bool {
        self.same_frame
    }

    /// Prepares a page's current-frame mask bindings after occlusion storage is uploaded.
    pub(in crate::chunk) fn prepare_unit_masks(
        &self,
        device: &wgpu::Device,
        page: &wgpu::Buffer,
        bindings: &mut Option<super::unit_mask::UnitMaskBindings>,
    ) {
        if self.same_frame || self.adaptive {
            self.masks.prepare(
                device,
                page,
                self.storage.as_ref().map(|s| &s.occluded),
                bindings,
            );
        }
    }

    /// The selected current-frame occluders, independent of color pass order.
    pub(in crate::chunk) fn occluder_order(&self, view: Entity) -> Option<&[(Entity, MainEntity)]> {
        self.plan
            .as_ref()
            .filter(|p| self.same_frame && p.view == view)
            .map(|p| p.solid.as_ref())
    }

    /// Current early-pass solid order, after applying this frame's occlusion verdicts.
    pub(in crate::chunk) fn solid_order(&self, view: Entity) -> Option<&[(Entity, MainEntity)]> {
        self.plan
            .as_ref()
            .filter(|plan| !self.same_frame && plan.view == view)
            .map(|plan| plan.solid.as_ref())
    }
    fn new(device: &RenderDevice) -> Self {
        Self {
            kernels: CullKernels::new(device.wgpu_device()),
            masks: super::unit_mask::UnitMasks::new(device.wgpu_device()),
            same_frame: cfg!(target_os = "macos")
                && std::env::var("CINNABAR_TERRAIN_VISIBILITY").as_deref() == Ok("1"),
            adaptive: cfg!(target_os = "macos")
                && std::env::var("CINNABAR_TERRAIN_VISIBILITY").as_deref() == Ok("adaptive"),
            reset_masks: false,
            admission: default(),
            measured_candidates: std::array::from_fn(|_| Vec::new()),
            capture_masks: crate::gpu_timing::query_health_requested(),
            depth_pipelines: default(),
            storage: None,
            uploaded_uniform: None,
            ready: false,
            failed: default(),
            readbacks: Vec::new(),
            table: CullSlots::default(),
            generations: HashMap::new(),
            tint: None,
            pyramid: None,
            bind_group: None,
            verdicts: VerdictQueue::default(),
            history: OcclusionHistory::default(),
            frame: 0,
            skip_view: None,
            skipped: HashSet::new(),
            last_view: None,
            plan: None,
            stats: DirectOcclusionStats::default(),
        }
    }

    /// Whether a verdict for `view` could change what it skips; a settled still view needs none.
    pub(in crate::chunk) fn wants_verdict(
        &self,
        entity: Entity,
        view: &ExtractedView,
        msaa: Msaa,
    ) -> bool {
        !self.last_view.is_some_and(|(last_entity, last, _)| {
            last_entity == entity
                && OcclusionBasis {
                    depth_size: last.depth_size,
                    world: last.world,
                    ..view_basis(view, msaa.samples())
                } == last
                && self.history.settled(&last)
        })
    }

    /// Whether `view` skips `entity`'s opaque terrain this frame.
    pub(in crate::chunk) fn skips(&self, view: Entity, entity: Entity) -> bool {
        !self.same_frame && self.skip_view == Some(view) && self.skipped.contains(&entity)
    }

    /// Consumes settled readbacks for legacy history and optional current-frame work diagnostics.
    #[expect(
        clippy::print_stderr,
        reason = "opt-in terrain visibility work diagnostics"
    )]
    fn apply_verdicts(&mut self) {
        let Self {
            verdicts,
            readbacks,
            history,
            stats,
            same_frame,
            capture_masks,
            adaptive,
            admission,
            measured_candidates,
            ..
        } = self;
        verdicts.drain(|slot, tag| {
            let Some(tag) = tag else {
                return;
            };
            #[cfg(feature = "tracy")]
            let _span = bevy::log::info_span!(
                "terrain.occlusion_readback_apply",
                slot,
                frame = tag.frame,
                records = tag.slots,
                bytes = readbacks[slot].size(),
            )
            .entered();
            let buffer = &readbacks[slot];
            {
                // A lost device destroys mapped buffers, and the verdict with them.
                let Ok(data) = buffer.slice(..).get_mapped_range() else {
                    return;
                };
                let words: &[u32] = bytemuck::cast_slice(&data);
                if *adaptive && tag.basis.world == history.world() {
                    let (candidates, hidden) =
                        super::work_admission::masked_work(words, &measured_candidates[slot]);
                    admission.observe(tag.frame, candidates, hidden);
                }
                history.apply(tag, words);
                if *same_frame && *capture_masks {
                    eprintln!("CINNABAR_TERRAIN_VISIBILITY {}", serde_json::json!({ "frame":tag.frame, "slots":tag.slots, "hidden_slots":tag.hidden_slots(words) }));
                }
            }
            buffer.unmap();
            stats.verdicts_applied += 1;
        });
    }
}

type ChangedAllocations<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static GpuChunkAllocation,
        Option<&'static ChunkRenderInstance>,
    ),
    Changed<GpuChunkAllocation>,
>;

/// Publishes complete occlusion storage before deciding whether to reroute direct draws.
#[allow(clippy::too_many_arguments)]
fn upload_direct_occlusion(
    mut occlusion: ResMut<DirectOcclusion>,
    hidden: Res<ChunkHiddenEntities>,
    changed: ChangedAllocations,
    mut removed: RemovedComponents<GpuChunkAllocation>,
    biome_tints: Res<ChunkBiomeTints>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    profiler: Option<Res<RuntimeStageProfiler>>,
) {
    let _timer = profiler
        .as_deref()
        .map(|profiler| profiler.time(RuntimeStage::IndirectPreparation));
    let occlusion = &mut *occlusion;
    occlusion.frame += 1;
    occlusion.suppress_publication();
    occlusion.skip_view = None;
    occlusion.skipped.clear();
    occlusion.sync_records(
        &changed,
        removed.read(),
        biome_tints.table_identity(),
        &hidden,
    );
    occlusion.ready =
        occlusion.table.slot_count() != 0 && occlusion.upload(&device, &queue).is_ok();
    // Readbacks mapped by the previous frame's device poll.
    occlusion.apply_verdicts();
}

/// Only a depth pass or reusable verdicts need per-candidate allocation lookups.
pub(super) fn needs_candidates(
    terrain_pass: bool,
    same_frame: bool,
    history: &OcclusionHistory,
    current: &OcclusionBasis,
) -> bool {
    terrain_pass || (!same_frame && history.active_basis() == Some(current))
}

/// Plans the direct terrain pass only after queueing has admitted complete storage.
#[allow(clippy::too_many_arguments)]
pub(in crate::chunk) fn prepare_direct_occlusion(
    mut occlusion: ResMut<DirectOcclusion>,
    frame: Res<DirectOcclusionFrame>,
    allocations: Query<(&GpuChunkAllocation, &MainEntity)>,
    mut order: Local<upload::SolidOrder>,
    views: Query<CullViewComponents>,
    uploads: crate::upload_staging::FrameUploads,
    cache: Res<PipelineCache>,
    draws: Res<DrawFunctions<Opaque3d>>,
) {
    let device = &uploads.device;
    let occlusion = &mut *occlusion;
    occlusion.last_view = None;
    occlusion.stats.candidates = 0;
    occlusion.stats.skipped = 0;
    occlusion.stats.solid_drawn = 0;
    let Some(queued) = frame.view.filter(|_| occlusion.ready) else {
        return;
    };
    let Ok((extracted, frustum, depth, msaa, resolution_override)) = views.get(queued.entity)
    else {
        return;
    };
    let depth = sampleable_depth(depth, resolution_override);
    let size = depth.map(|depth| depth.texture().size());
    let current = OcclusionBasis {
        depth_size: size.map_or([0; 2], |size| [size.width, size.height]),
        world: occlusion.history.world(),
        ..view_basis(extracted, msaa.samples())
    };
    occlusion.skip_view = Some(queued.entity);
    occlusion.last_view = Some((queued.entity, current, *frustum));
    occlusion.stats.candidates = frame.candidates.len() as u32;
    if !needs_candidates(
        queued.terrain_pass,
        occlusion.same_frame,
        &occlusion.history,
        &current,
    ) {
        return;
    }
    let candidates = frame.candidates.iter().filter_map(|&(entity, has_solid)| {
        let (allocation, main) = allocations.get(entity).ok()?;
        if !occlusion.same_frame && occlusion.history.skips(allocation.metadata_index, &current) {
            occlusion.skipped.insert(entity);
            return None;
        }
        (has_solid && queued.terrain_pass).then_some((entity, allocation.key, *main))
    });
    let solid = order.update(
        candidates,
        super::order::eye_sub_chunk(extracted.world_from_view.translation()),
    );
    occlusion.stats.skipped = occlusion.skipped.len() as u32;
    occlusion.stats.solid_drawn = solid.len() as u32;
    // Without occluders the current-frame path can clear masks and draw normally.
    if !queued.terrain_pass
        || (occlusion.same_frame
            && solid.is_empty()
            && !occlusion.capture_masks
            && !occlusion.adaptive)
    {
        return;
    }
    // Newly queued variants have no readable descriptor until the cache processes them.
    if occlusion.same_frame && cache.get_render_pipeline(queued.solid_pipeline).is_none() {
        return;
    }
    prepare_pyramid(
        &mut occlusion.pyramid,
        &occlusion.kernels,
        device,
        depth,
        *msaa,
    );
    let slots = occlusion.table.slot_count();
    let verdict = occlusion.pyramid.as_ref().and_then(|prepared| {
        let storage = occlusion.storage.as_ref()?;
        let input = cull_view_input(
            extracted,
            frustum,
            prepared.pyramid.depth_size,
            prepared.pyramid.mip_count(),
        );
        let uniform = CullViewUniform::new(
            &input,
            CullPhase::Late,
            slots,
            storage.capacity,
            occlusion.kernels.workgroup,
        );
        if occlusion
            .uploaded_uniform
            .as_ref()
            .is_none_or(|old| bytemuck::bytes_of(old) != bytemuck::bytes_of(&uniform))
        {
            occlusion.uploaded_uniform = None;
            #[cfg(feature = "tracy")]
            let _span =
                bevy::log::info_span!("terrain.occlusion_uniform_write", frame = occlusion.frame)
                    .entered();
            if crate::gpu_allocation::terrain_write(
                device,
                "terrain occlusion uniform upload",
                std::mem::size_of_val(&uniform) as u64,
                || uploads.write(&storage.uniform, 0, bytemuck::bytes_of(&uniform)),
            )
            .is_err()
            {
                occlusion.bind_group = None;
                return None;
            }
            occlusion.uploaded_uniform = Some(uniform);
        }
        if occlusion
            .bind_group
            .as_ref()
            .is_none_or(|(_, depth)| *depth != prepared.depth)
        {
            let group = occlusion.kernels.occlusion_bind_group(
                device.wgpu_device(),
                storage,
                &prepared.pyramid,
            );
            occlusion.bind_group = Some((group, prepared.depth));
        }
        if occlusion.same_frame && !occlusion.capture_masks && !occlusion.adaptive {
            return None;
        }
        let tag = VerdictTag {
            frame: occlusion.frame,
            basis: current,
            slots,
        };
        let slot = occlusion.verdicts.acquire(tag);
        if let Some(slot) = slot.filter(|_| occlusion.adaptive) {
            let candidates = &mut occlusion.measured_candidates[slot];
            candidates.clear();
            candidates.extend(frame.candidates.iter().filter_map(|(entity, _)| {
                let slot = allocations.get(*entity).ok()?.0.metadata_index;
                let record = occlusion.table.records().get(slot as usize)?;
                let indices = record.submitted_indices(input.camera, input.index_counts);
                Some((slot, indices.iter().sum()))
            }));
        }
        if slot.is_none() {
            occlusion.stats.verdicts_dropped += 1;
        }
        slot
    });
    let (solid_pipeline, solid_draw) = if occlusion.same_frame {
        let id = *occlusion
            .depth_pipelines
            .entry(queued.solid_pipeline)
            .or_insert_with(|| {
                let mut descriptor = cache
                    .get_render_pipeline_descriptor(queued.solid_pipeline)
                    .clone();
                descriptor.label = Some("terrain visibility depth".into());
                descriptor.fragment = None;
                cache.queue_render_pipeline(descriptor)
            });
        (
            id,
            draws
                .read()
                .id::<pipeline::units::commands::DrawTerrainOccluders>(),
        )
    } else {
        (queued.solid_pipeline, queued.solid_draw)
    };
    occlusion.plan = Some(TerrainPassPlan {
        view: queued.entity,
        solid_pipeline,
        solid_draw,
        solid,
        verdict,
        slots,
        encoded: AtomicBool::new(false),
    });
}

/// Maps the verdict the terrain pass copied out; a frame that never encoded it frees the slot.
pub(super) fn submit_direct_occlusion(
    mut occlusion: ResMut<DirectOcclusion>,
    completion: crate::device_poll::FrameCompletion,
) {
    let occlusion = &mut *occlusion;
    let Some(plan) = occlusion.plan.take() else {
        return;
    };
    let Some(slot) = plan.verdict else {
        return;
    };
    if !plan.encoded.load(Ordering::Acquire) {
        occlusion.verdicts.release(slot);
        return;
    }
    let state = occlusion.verdicts.submit(slot);
    #[cfg(feature = "tracy")]
    let frame = occlusion.frame;
    #[cfg(feature = "tracy")]
    let _span = bevy::log::info_span!("terrain.occlusion_map_request", slot, frame).entered();
    let readback = occlusion.readbacks[slot].clone();
    completion.after_submit(move || {
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                #[cfg(feature = "tracy")]
                let _span = bevy::log::info_span!(
                    "terrain.occlusion_map_callback",
                    slot,
                    frame,
                    ok = result.is_ok()
                )
                .entered();
                state.store(
                    if result.is_ok() { MAPPED } else { FAILED },
                    Ordering::Release,
                );
            });
    });
}

/// The view's pose half of a verdict basis; depth size and world come from prepare.
pub(super) fn view_basis(view: &ExtractedView, depth_samples: u32) -> OcclusionBasis {
    OcclusionBasis {
        eye: view.world_from_view.translation().to_array(),
        view_rotation: view.world_from_view.affine().matrix3.to_cols_array(),
        clip_from_view: view.clip_from_view.to_cols_array(),
        viewport: view.viewport.to_array(),
        depth_size: [0; 2],
        depth_samples,
        world: 0,
    }
}

pub(super) fn reset_direct_occlusion_frame(mut frame: ResMut<DirectOcclusionFrame>) {
    frame.clear();
}

#[derive(Debug, Hash, PartialEq, Eq, Clone, SystemSet)]
pub(crate) struct TerrainPassLabel;

pub(crate) fn install_graph(world: &mut World) {
    if world.contains_resource::<TerrainPassInstalled>() {
        return;
    }
    let installed = world
        .try_schedule_scope(Core3d, |_, schedule| {
            schedule.add_systems(
                crate::gpu_timing::profiled(
                    terrain_pass,
                    Some(render_scene::RuntimeStage::GpuOpaque),
                    "TerrainPassLabel",
                )
                .in_set(TerrainPassLabel)
                .before(crate::scene_target::ScenePass::Opaque)
                .in_set(Core3dSystems::MainPass),
            );
        })
        .is_ok();
    if installed {
        world.insert_resource(TerrainPassInstalled);
    }
}

#[derive(Resource)]
struct TerrainPassInstalled;

/// Whether [`terrain_pass`] opens `view`'s scene colour this frame, ahead of the opaque pass.
pub(crate) fn terrain_pass_draws_color(world: &World, view: Entity) -> bool {
    world
        .get_resource::<DirectOcclusion>()
        .is_some_and(|occlusion| occlusion.solid_order(view).is_some())
}

type TerrainQuery = (
    &'static ExtractedCamera,
    &'static ViewTarget,
    &'static crate::scene_target::SceneTarget,
    &'static ViewDepthStencilTexture,
    Option<&'static MainPassResolutionOverride>,
);

/// Draws solid terrain and tests the remaining slots against its depth.
pub(crate) fn terrain_pass(
    world: &World,
    query: bevy::render::renderer::ViewQuery<TerrainQuery>,
    mut render_context: RenderContext,
) -> bevy::ecs::error::Result {
    let Some(occlusion) = world.get_resource::<DirectOcclusion>() else {
        return Ok(());
    };
    let entity = query.entity();
    let masks = |context: &mut RenderContext, bits: Option<&wgpu::Buffer>| {
        world
            .resource::<pipeline::units::TerrainUnitBatches>()
            .encode_masks(
                entity,
                &occlusion.masks,
                world.resource::<RenderDevice>().wgpu_device(),
                context,
                bits,
            );
    };
    // Legacy depth can draw the retained colour pages, so reset before that pass.
    if occlusion.reset_masks {
        masks(&mut render_context, None);
    }
    let bits = encode_terrain_pass(world, query, &mut render_context, occlusion);
    if occlusion.same_frame {
        // Every selected flag is overwritten. Only a skipped pass needs a full clear.
        masks(&mut render_context, bits);
    }
    Ok(())
}

/// Returns fresh mask bits only after this view's depth and occlusion dispatches were encoded.
fn encode_terrain_pass<'a>(
    world: &World,
    query: bevy::render::renderer::ViewQuery<TerrainQuery>,
    render_context: &mut RenderContext,
    occlusion: &'a DirectOcclusion,
) -> Option<&'a wgpu::Buffer> {
    let view_entity = query.entity();
    let (camera, target, scene_target, depth, resolution_override) = query.into_inner();
    let plan = occlusion
        .plan
        .as_ref()
        .filter(|plan| plan.view == view_entity)?;
    if occlusion.same_frame
        && world
            .resource::<PipelineCache>()
            .get_render_pipeline(plan.solid_pipeline)
            .is_none()
    {
        return None;
    }
    let color = (!occlusion.same_frame).then(|| Some(scene_target.color_attachment(target, false)));
    {
        let mut pass = render_context.begin_tracked_render_pass(RenderPassDescriptor {
            label: Some("terrain solid pass"),
            color_attachments: color.as_slice(),
            depth_stencil_attachment: Some(depth.get_attachment(StoreOp::Store)),
            timestamp_writes: crate::gpu_timing::render_pass_timestamps(
                world,
                render_scene::RuntimeStage::GpuTerrainOpaque,
            ),
            occlusion_query_set: None,
            multiview_mask: None,
        });
        if let Some(viewport) =
            Viewport::from_viewport_and_override(camera.viewport.as_ref(), resolution_override)
        {
            let viewport = crate::render_bounds::viewport(
                &viewport,
                crate::render_bounds::extent(scene_target.color_view(false)),
            )?;
            pass.set_camera_viewport(&viewport);
        }
        use crate::atmosphere_render::sky_pass;
        if sky_pass::host(world, view_entity) == sky_pass::SkyHost::Terrain {
            crate::atmosphere_render::sky_pass::draw(world, view_entity, &mut pass);
        }
        let draw_functions = world.resource::<DrawFunctions<Opaque3d>>();
        let mut draw_functions = draw_functions.write();
        draw_functions.prepare(world);
        if let Some(draw) = draw_functions.get_mut(plan.solid_draw) {
            let batched = world
                .get_resource::<pipeline::units::TerrainUnitBatches>()
                .is_some_and(|batches| batches.contains(view_entity));
            for (index, &(entity, main)) in plan.solid.iter().enumerate() {
                if batched && index != 0 {
                    break;
                }
                let item = <Opaque3d as bevy::render::render_phase::BinnedPhaseItem>::new(
                    Opaque3dBatchSetKey {
                        draw_function: plan.solid_draw,
                        pipeline: plan.solid_pipeline,
                        material_bind_group_index: None,
                        lightmap_slab: None,
                        slabs: default(),
                    },
                    Opaque3dBinKey {
                        asset_id: AssetId::<Mesh>::default().untyped(),
                    },
                    (entity, main),
                    0..1,
                    PhaseItemExtraIndex::None,
                );
                if let Err(error) = draw.draw(world, &mut pass, view_entity, &item) {
                    bevy::log::error!("terrain solid pass draw failed: {error:?}");
                }
            }
        }
    }
    if !occlusion.same_frame && plan.verdict.is_none() {
        return None;
    }
    let (Some(prepared), Some((group, _)), Some(storage)) = (
        occlusion.pyramid.as_ref(),
        occlusion.bind_group.as_ref(),
        occlusion.storage.as_ref(),
    ) else {
        return None;
    };
    let encoder = render_context.command_encoder();
    occlusion.kernels.encode_occlusion(
        encoder,
        Some((&prepared.pyramid, &prepared.bindings)),
        group,
        plan.slots,
    );
    if let Some(slot) = plan.verdict {
        encoder.copy_buffer_to_buffer(
            &storage.occluded,
            0,
            &occlusion.readbacks[slot],
            0,
            occlusion_bytes(storage.capacity),
        );
    }
    plan.encoded.store(true, Ordering::Release);
    Some(&storage.occluded)
}

/// Skips a direct terrain draw the occlusion verdicts hid from this view.
pub(in crate::chunk) struct SkipOccludedTerrain;

impl<P: PhaseItem> RenderCommand<P> for SkipOccludedTerrain {
    type Param = Option<SRes<DirectOcclusion>>;
    type ViewQuery = Entity;
    type ItemQuery = ();

    fn render<'w>(
        item: &P,
        view: Entity,
        _: Option<()>,
        occlusion: SystemParamItem<'w, '_, Self::Param>,
        _: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        if occlusion.is_some_and(|occlusion| occlusion.into_inner().skips(view, item.entity())) {
            RenderCommandResult::Skip
        } else {
            RenderCommandResult::Success
        }
    }
}

/// Chooses fresh visibility before queueing and clears masks when falling back to direct drawing.
fn select_visibility(
    mut occlusion: ResMut<DirectOcclusion>,
    views: Query<(&ExtractedView, &Msaa)>,
) {
    let previous = occlusion.same_frame;
    if occlusion.adaptive {
        // A settled still view already has safe CPU verdicts and needs no repeated depth work.
        let settled = occlusion.last_view.is_some_and(|(entity, _, _)| {
            views
                .get(entity)
                .is_ok_and(|(view, msaa)| !occlusion.wants_verdict(entity, view, *msaa))
        });
        let frame = occlusion.frame;
        let candidates = occlusion.stats.candidates as usize;
        occlusion.same_frame = !settled && occlusion.admission.select(frame, candidates);
    }
    occlusion.reset_masks = previous && !occlusion.same_frame;
}

/// Inserts the direct occlusion path's resources, systems and graph node.
pub(super) fn install(render_app: &mut SubApp, device: &RenderDevice) {
    let worker_device = device.clone();
    crate::deferred_resource::install(render_app, move || DirectOcclusion::new(&worker_device));
    render_app.add_systems(
        Render,
        (
            upload_direct_occlusion
                .after(super::super::plugin::publication_schedule::ChunkPublicationStage::ModelSort)
                .before(select_visibility)
                .before(RenderSystems::Queue),
            select_visibility
                .after(RenderSystems::PrepareViews)
                .before(RenderSystems::Queue),
            prepare_direct_occlusion
                .in_set(RenderSystems::PrepareResources)
                .after(prepare_gpu_chunks)
                .after(bevy::core_pipeline::core_3d::prepare_core_3d_depth_textures),
            submit_direct_occlusion.in_set(crate::device_poll::FrameSubmissions),
        )
            .run_if(bevy::prelude::resource_exists::<DirectOcclusion>),
    );
    install_graph(render_app.world_mut());
}

#[cfg(test)]
#[path = "direct_visibility_tests.rs"]
mod visibility_tests;

#[cfg(test)]
#[path = "direct_publication_tests.rs"]
mod publication_tests;

#[cfg(test)]
#[path = "direct_allocation_tests.rs"]
mod allocation_tests;

#[path = "direct_upload.rs"]
mod upload;

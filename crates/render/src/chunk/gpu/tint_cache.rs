//! Cube lighting and model draws share one tint per two-word geometry record.
//! Missing entries take the vertex blend until their bake completes.

use super::tint_bake_plan::{self as plan, ENTRY_BYTES, Job};
use crate::chunk::{
    GEOMETRY_STREAM_WORD_BYTES, PACKED_MODEL_DRAW_REF_BYTES, PACKED_QUAD_LIGHTING_BYTES,
};
use crate::queue_writes::ProfiledQueue as _;
use bevy::{
    prelude::{Entity, FromWorld, Res, ResMut, Resource, World},
    render::{
        render_resource::{
            BindGroup, BindGroupEntry, BindGroupLayout, BindGroupLayoutDescriptor,
            BindGroupLayoutEntry, BindingResource, BindingType, Buffer, BufferBinding,
            BufferBindingType, BufferDescriptor, BufferId, BufferUsages, CachedComputePipelineId,
            ComputePassDescriptor, ComputePipelineDescriptor, PipelineCache, ShaderStages,
        },
        renderer::{RenderContext, RenderDevice, RenderQueue},
    },
};
use render_scene::chunk::biome_tints::ChunkBiomeTintResourceIdentity;
use std::collections::HashMap;

const SLOT_WORDS: u32 = (PACKED_QUAD_LIGHTING_BYTES / GEOMETRY_STREAM_WORD_BYTES) as u32;
const _: () = assert!(PACKED_QUAD_LIGHTING_BYTES == PACKED_MODEL_DRAW_REF_BYTES);

/// Counts the complete lighting or draw records in the shared geometry buffer.
pub(in crate::chunk) fn slots(words: usize) -> usize {
    words / SLOT_WORDS as usize
}

/// Shader definition that enables cache reads in opaque vertex programs.
pub(in crate::chunk) const SHADER_DEF: &str = "TERRAIN_TINT_CACHE";

// Without a cache, the opaque group binds the first entry's bytes of the biome buffer, which
// always holds the fallback record. Its `w` word must never read as a valid entry.
const _: () = assert!(
    crate::chunk::FALLBACK_BIOME_RECORD.len() * 4 >= ENTRY_BYTES as usize
        && crate::chunk::FALLBACK_BIOME_RECORD[3] != 1
);

/// Whether the cache fits a device: a native backend, the separate terrain layout with one
/// vertex storage slot beyond `required_vertex_storage_buffers` (the opaque group plus the slot
/// terrain units add, so the cache never costs unit batching its binding), room for its binding
/// number in the opaque group, and everything the bake kernel needs.
pub(in crate::chunk) fn supported(
    compact: bool,
    downlevel: wgpu::DownlevelFlags,
    limits: &wgpu::Limits,
    required_vertex_storage_buffers: u32,
) -> bool {
    // Browsers report allocation failures asynchronously, so an optional cache cannot fall back.
    !cfg!(target_arch = "wasm32")
        && !compact
        && limits.max_storage_buffers_per_shader_stage > required_vertex_storage_buffers
        && limits.max_bindings_per_bind_group > crate::material_shader::TERRAIN_TINT_CACHE_BINDING
        && plan::kernel_supported(downlevel, limits)
}

/// Reads only the diagnostic opt-out, `CINNABAR_TERRAIN_TINT_CACHE=0`, which keeps the uncached
/// blend for same-binary output comparisons.
pub(in crate::chunk) fn requested() -> bool {
    std::env::var_os("CINNABAR_TERRAIN_TINT_CACHE").is_none_or(|value| value != "0")
}

/// The cache's read-only entry in the opaque terrain bind group layout.
pub(in crate::chunk) fn layout_entry() -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding: crate::material_shader::TERRAIN_TINT_CACHE_BINDING,
        visibility: ShaderStages::VERTEX,
        ty: BindingType::Buffer {
            ty: BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

/// Identities of the buffers a bake reads besides the per-allocation arena streams.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::chunk) struct TintInputs {
    pub(in crate::chunk) materials: BufferId,
    pub(in crate::chunk) templates: BufferId,
    pub(in crate::chunk) biome_tints: BufferId,
    pub(in crate::chunk) biome_tint_table: ChunkBiomeTintResourceIdentity,
}

struct TintCache {
    buffer: Buffer,
    copy_from: Option<Buffer>, // Old prefix, copied before the next bake or draw.
    /// Entries cover the arena, with at least one for an empty buffer.
    entries: u64,
    quad_capacity: usize,
    inputs: TintInputs,
    /// Persistent job buffer: a count header, then up to `job_capacity` jobs.
    jobs: Buffer,
    job_capacity: u32,
    /// Group 0 of the bake over the tables it reads, by their identities; rebuilt only when
    /// one of them is replaced.
    source_group: Option<([BufferId; 8], BindGroup)>,
    /// Group 1 is rebuilt when either the job buffer or the cache grows.
    output_group: Option<BindGroup>,
}

impl TintCache {
    /// Multiple growths before submission still have just one valid prefix.
    fn copy_prefix(&mut self, encoder: &mut wgpu::CommandEncoder) {
        if let Some(old) = self.copy_from.take() {
            encoder.copy_buffer_to_buffer(&old, 0, &self.buffer, 0, old.size());
        }
    }
}

/// The packed-chunk tables a bake reads, in [`plan::SOURCE_STORAGE_BINDINGS`] order, then the
/// biome query tables. Every one is replaced only together with a buffer or table identity the
/// terrain bind groups track, so their rebuild frames cover any replacement.
pub(in crate::chunk) struct BakeSources<'a> {
    pub(in crate::chunk) quads: &'a Buffer,
    pub(in crate::chunk) origins: &'a Buffer,
    pub(in crate::chunk) materials: &'a Buffer,
    pub(in crate::chunk) biome_records: &'a Buffer,
    pub(in crate::chunk) biome_tints: &'a Buffer,
    pub(in crate::chunk) templates: &'a Buffer,
    pub(in crate::chunk) geometry: &'a Buffer,
    pub(in crate::chunk) query_tables: &'a Buffer,
}

impl BakeSources<'_> {
    fn storage(&self) -> [&Buffer; 7] {
        [
            self.quads,
            self.origins,
            self.materials,
            self.biome_records,
            self.biome_tints,
            self.templates,
            self.geometry,
        ]
    }

    fn ids(&self) -> [BufferId; 8] {
        let [a, b, c, d, e, f, g] = self.storage().map(Buffer::id);
        [a, b, c, d, e, f, g, self.query_tables.id()]
    }
}

/// Each stream can span multiple batches independently of its sibling.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Target {
    entity: Entity,
    model: bool,
}

impl Target {
    /// Both cache ranges of this allocation, in dispatch order.
    fn streams(entity: Entity) -> [Self; 2] {
        [false, true].map(|model| Self { entity, model })
    }
}

/// The cache and the allocations awaiting a bake.
#[derive(Default)]
pub(in crate::chunk) struct TintCacheState {
    cache: Option<TintCache>,
    /// The capacity and inputs whose cache last failed or was released, retried only on change.
    failed: Option<(usize, TintInputs)>,
    /// Allocations owed a bake: how many of their quads earlier frames already baked, and whether
    /// the entries still waiting were already cleared.
    pending: HashMap<Target, Owed>,
    bake_all: bool,
    /// Jobs the last bake owed beyond the job buffer, which the next preparation grows toward.
    wanted_jobs: usize,
}

/// An allocation's bake progress.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Owed {
    /// Quads from the allocation's start that earlier bakes recorded.
    done: u32,
    /// Whether the entries past `done` were cleared since the allocation was last uploaded, so
    /// later frames need not clear them again while they wait.
    cleared: bool,
}

/// One frame's bake: jobs one dispatch reaches, entries still waiting to be cleared, how many
/// pieces wait for a later dispatch, cleared or not, and the progress to record once the jobs
/// are recorded.
#[derive(Default)]
struct Batch {
    jobs: Vec<Job>,
    waiting: Vec<Job>,
    on_failure: Vec<Job>,
    deferred: usize,
    progress: Vec<(Target, Option<u32>)>,
}

impl TintCacheState {
    /// Replaces pending work for both streams, including a model-only upload.
    pub(in crate::chunk) fn queue_bake(&mut self, entity: Entity, cubes: bool, models: bool) {
        if self.cache.is_some() && !self.bake_all {
            for (target, present) in Target::streams(entity).into_iter().zip([cubes, models]) {
                if present {
                    self.pending.insert(target, Owed::default());
                } else {
                    self.pending.remove(&target);
                }
            }
        }
    }

    /// Frees the cache for required terrain storage, or after the device refused its bake
    /// bindings. It is not recreated until the arena's quad capacity or the tint tables change,
    /// and bind groups fall back to the never-valid alias. Returns whether there was a cache.
    pub(in crate::chunk) fn release_for_required_storage(&mut self) -> bool {
        let Some(cache) = self.cache.take() else {
            return false;
        };
        self.failed = Some((cache.quad_capacity, cache.inputs));
        self.pending.clear();
        self.wanted_jobs = 0;
        self.bake_all = false;
        true
    }

    /// Growth preserves geometry addresses. A table change invalidates every entry.
    pub(in crate::chunk) fn prepare(
        &mut self,
        device: &RenderDevice,
        quad_capacity: usize,
        inputs: TintInputs,
    ) {
        let current = self
            .cache
            .as_ref()
            .is_some_and(|cache| cache.quad_capacity == quad_capacity && cache.inputs == inputs);
        if current || self.failed == Some((quad_capacity, inputs)) {
            return;
        }
        let entries = plan::entry_count(quad_capacity, &device.limits());
        let buffer = (entries >= quad_capacity as u64)
            .then(|| create(device, "terrain tint cache", entries * ENTRY_BYTES))
            .flatten();
        if let Some(cache) = &mut self.cache
            && cache.inputs == inputs
            && quad_capacity > cache.quad_capacity
            && let Some(buffer) = buffer.as_ref()
        {
            let old = std::mem::replace(&mut cache.buffer, buffer.clone());
            if !self.bake_all {
                cache.copy_from.get_or_insert(old);
            }
            cache.entries = entries;
            cache.quad_capacity = quad_capacity;
            cache.output_group = None;
            return;
        }
        let jobs = buffer.as_ref().and_then(|_| {
            create(
                device,
                "terrain tint bake jobs",
                plan::job_buffer_bytes(plan::INITIAL_JOB_CAPACITY),
            )
        });
        self.cache = buffer.zip(jobs).map(|(buffer, jobs)| TintCache {
            buffer,
            copy_from: None,
            entries,
            quad_capacity,
            inputs,
            jobs,
            job_capacity: plan::INITIAL_JOB_CAPACITY,
            source_group: None,
            output_group: None,
        });
        self.failed = self.cache.is_none().then_some((quad_capacity, inputs));
        self.pending.clear();
        self.bake_all = self.cache.is_some();
        self.wanted_jobs = 0;
    }

    /// Stable bindings need no layout lookups unless the previous bake requested more jobs.
    pub(in crate::chunk) fn needs_bake_bindings(&self, rebuilding: bool) -> bool {
        rebuilding || self.wanted_jobs != 0
    }

    /// Job storage grows independently of the terrain bindings. A failed growth keeps the old pair.
    pub(in crate::chunk) fn prepare_bake(
        &mut self,
        device: &RenderDevice,
        rebuilding: bool,
        layouts: (&BindGroupLayout, &BindGroupLayout),
        sources: &BakeSources<'_>,
    ) {
        self.prepare_bake_with(
            device,
            rebuilding,
            layouts,
            sources,
            |label, layout, entries| {
                crate::gpu_allocation::checked(device, label, 0, || {
                    device.create_bind_group(label, layout, entries)
                })
            },
        );
    }

    /// [`Self::prepare_bake`] with `create_group` making each bind group or reporting that the
    /// device refused it. A refused source group, or output group of a new cache, releases the
    /// cache so the opaque group binds the never-valid alias. A refused output group for a grown
    /// job buffer keeps the current buffer and group and leaves the growth owed.
    fn prepare_bake_with(
        &mut self,
        device: &RenderDevice,
        rebuilding: bool,
        layouts: (&BindGroupLayout, &BindGroupLayout),
        sources: &BakeSources<'_>,
        mut create_group: impl FnMut(
            &'static str,
            &BindGroupLayout,
            &[BindGroupEntry],
        ) -> Option<BindGroup>,
    ) {
        if !self.needs_bake_bindings(rebuilding) {
            return;
        }
        let wanted = std::mem::take(&mut self.wanted_jobs);
        let Some(cache) = &mut self.cache else {
            return;
        };
        let capacity = plan::grown_job_capacity(cache.job_capacity, wanted, &device.limits());
        let mut grown = None;
        if capacity > cache.job_capacity {
            grown = create(
                device,
                "terrain tint bake jobs",
                plan::job_buffer_bytes(capacity),
            )
            .and_then(|jobs| {
                create_group(
                    "terrain tint bake output",
                    layouts.1,
                    &output_entries(&jobs, &cache.buffer),
                )
                .map(|group| (jobs, group))
            });
        }
        let growth_owed = capacity > cache.job_capacity && grown.is_none();
        let ids = sources.ids();
        let source_group = if cache
            .source_group
            .as_ref()
            .is_none_or(|(bound, _)| *bound != ids)
        {
            let entries: Vec<_> = sources
                .storage()
                .map(|buffer| buffer.as_entire_binding())
                .into_iter()
                .zip(plan::SOURCE_STORAGE_BINDINGS)
                .chain([(
                    sources.query_tables.as_entire_binding(),
                    crate::material_shader::BIOME_QUERY_TABLES_BINDING,
                )])
                .map(|(resource, binding)| BindGroupEntry { binding, resource })
                .collect();
            match create_group("terrain tint bake sources", layouts.0, &entries) {
                Some(group) => Some(group),
                None => {
                    self.release_for_required_storage();
                    return;
                }
            }
        } else {
            None
        };
        let output_group = match (&grown, &cache.output_group) {
            (None, None) => {
                match create_group(
                    "terrain tint bake output",
                    layouts.1,
                    &output_entries(&cache.jobs, &cache.buffer),
                ) {
                    Some(group) => Some(group),
                    None => {
                        self.release_for_required_storage();
                        return;
                    }
                }
            }
            _ => None,
        };
        if let Some(group) = source_group {
            cache.source_group = Some((ids, group));
        }
        if let Some(group) = output_group {
            cache.output_group = Some(group);
        }
        if let Some((jobs, group)) = grown {
            cache.jobs = jobs;
            cache.job_capacity = capacity;
            cache.output_group = Some(group);
        }
        if growth_owed {
            self.wanted_jobs = wanted;
        }
    }

    /// The cache's identity, for bind group rebuilds.
    pub(in crate::chunk) fn id(&self) -> Option<BufferId> {
        self.cache.as_ref().map(|cache| cache.buffer.id())
    }

    /// Arena growth preserves addresses. Only the shared tint inputs can invalidate the prefix.
    /// Queue runs before binding, so a failed growth may still select the never-valid alias.
    pub(in crate::chunk) fn covers(
        &self,
        quad_capacity: usize,
        table: ChunkBiomeTintResourceIdentity,
        sources: &BakeSources<'_>,
    ) -> bool {
        self.cache.as_ref().is_some_and(|cache| {
            cache.quad_capacity <= quad_capacity
                && cache.inputs.biome_tint_table == table
                && cache.inputs.materials == sources.materials.id()
                && cache.inputs.templates == sources.templates.id()
                && cache.inputs.biome_tints == sources.biome_tints.id()
                && cache.output_group.is_some()
                && cache.source_group.is_some()
        })
    }

    /// The fallback record at the head of `biome_buffer` forces a miss even at slot zero.
    pub(in crate::chunk) fn binding<'a>(&'a self, biome_buffer: &'a Buffer) -> BindingResource<'a> {
        match &self.cache {
            Some(cache) => cache.buffer.as_entire_binding(),
            None => BindingResource::Buffer(BufferBinding {
                buffer: biome_buffer,
                offset: 0,
                size: std::num::NonZeroU64::new(ENTRY_BYTES),
            }),
        }
    }

    /// Bytes of the cache, for arena telemetry.
    pub(in crate::chunk) fn capacity_bytes(&self) -> u64 {
        self.cache.as_ref().map_or(0, |cache| {
            cache.buffer.size()
                + cache.jobs.size()
                + cache.copy_from.as_ref().map_or(0, |old| old.size())
        })
    }

    /// A copy alone also needs the render graph to run.
    pub(in crate::chunk) fn has_work(&self) -> bool {
        self.cache.as_ref().is_some_and(|cache| {
            cache.copy_from.is_some() || self.bake_all || !self.pending.is_empty()
        })
    }

    /// Plans this frame's bake within `limit` workgroups per axis. Allocations that departed,
    /// hold no quads or lie beyond the cache are dropped from the queue now; the others bake
    /// in queue order up to what one dispatch reaches, and the rest wait with cleared entries.
    fn plan_batch(
        &mut self,
        allocations: &HashMap<Entity, super::types::ArenaAllocation>,
        limit: u32,
    ) -> Batch {
        let Some((entries, job_capacity)) = self
            .cache
            .as_ref()
            .map(|cache| (cache.entries, cache.job_capacity))
        else {
            return Batch::default();
        };
        if std::mem::take(&mut self.bake_all) {
            self.pending = allocations
                .keys()
                .flat_map(|&entity| Target::streams(entity))
                // New storage is zero-initialized, including every deferred entry.
                .map(|target| {
                    (
                        target,
                        Owed {
                            done: 0,
                            cleared: true,
                        },
                    )
                })
                .collect();
        }
        plan_owed(
            &mut self.pending,
            |target| {
                let allocation = &allocations.get(&target.entity)?.gpu;
                let range = if target.model {
                    allocation.model_draw_range.as_ref()?
                } else {
                    allocation.cube_lighting_range.as_ref()?
                };
                Some((
                    range.start / SLOT_WORDS..range.end / SLOT_WORDS,
                    allocation.metadata_index,
                ))
            },
            entries,
            limit,
            job_capacity as usize,
        )
    }

    /// Records the job-buffer growth a recorded bake leaves owed: the work beyond `capacity`, or
    /// none once the backlog fits, so a later rebuild does not grow the buffer for drained work.
    fn owe_growth(&mut self, owed: usize, capacity: u32) {
        self.wanted_jobs = if owed > capacity as usize { owed } else { 0 };
    }

    /// Retires the work `batch` recorded: finished allocations leave the queue and partial ones
    /// keep their progress.
    fn commit(&mut self, batch: &Batch) {
        for &(entity, progress) in &batch.progress {
            match progress {
                Some(done) => {
                    if let Some(owed) = self.pending.get_mut(&entity) {
                        owed.done = done;
                    }
                }
                None => {
                    self.pending.remove(&entity);
                }
            }
        }
    }
}

/// Plans one dispatch over `pending`, where `resident` gives each live allocation's quads and
/// origin slot. Entries that departed, hold no quads or lie beyond `entries` leave `pending`;
/// the rest bake in entity order, in pieces within `limit` workgroups per axis, up to
/// `max_jobs` pieces from the quads earlier frames already baked, and the remainder waits. A
/// remainder is listed for clearing only the first time it waits after an upload.
fn plan_owed(
    pending: &mut HashMap<Target, Owed>,
    resident: impl Fn(Target) -> Option<(std::ops::Range<u32>, u32)>,
    entries: u64,
    limit: u32,
    max_jobs: usize,
) -> Batch {
    let max_jobs = max_jobs.min(plan::reach(limit));
    let remaining = |entity: Target, done: u32| {
        resident(entity).and_then(|(quads, metadata)| {
            plan::job(
                quads.start.saturating_add(done)..quads.end,
                metadata,
                entries,
            )
        })
    };
    pending.retain(|&entity, owed| remaining(entity, owed.done).is_some());
    let mut owed: Vec<_> = pending
        .iter()
        .map(|(&entity, owed)| (entity, owed.done))
        .collect();
    owed.sort_unstable();
    let mut batch = Batch::default();
    for (entity, done) in owed {
        let Some(mut job) = remaining(entity, done) else {
            continue;
        };
        job[3] = u32::from(entity.model);
        let pieces = job[1].div_ceil(plan::WORKGROUP_SIZE) as usize;
        let admitted = pieces.min(max_jobs - batch.jobs.len());
        batch.jobs.extend(plan::split(job).take(admitted));
        batch.deferred += pieces - admitted;
        let baked = (admitted as u32)
            .saturating_mul(plan::WORKGROUP_SIZE)
            .min(job[1]);
        let entry = pending.get_mut(&entity).expect("retained above");
        if !entry.cleared {
            if baked < job[1] {
                batch
                    .waiting
                    .push([job[0] + baked, job[1] - baked, job[2], job[3]]);
            }
            if baked > 0 {
                batch.on_failure.push([job[0], baked, job[2], job[3]]);
            }
            entry.cleared = true;
        }
        if baked > 0 {
            let finished = baked == job[1];
            batch
                .progress
                .push((entity, (!finished).then_some(done + baked)));
        }
    }
    batch
}

/// Group 1 of the bake: `jobs`, then the `cache` it writes.
fn output_entries<'a>(jobs: &'a Buffer, cache: &'a Buffer) -> [BindGroupEntry<'a>; 2] {
    [
        BindGroupEntry {
            binding: 0,
            resource: jobs.as_entire_binding(),
        },
        BindGroupEntry {
            binding: 1,
            resource: cache.as_entire_binding(),
        },
    ]
}

/// A zeroed storage buffer of `bytes`, or `None` when the device refuses the allocation.
fn create(device: &RenderDevice, label: &'static str, bytes: u64) -> Option<Buffer> {
    crate::gpu_allocation::buffer(
        device,
        &BufferDescriptor {
            label: Some(label),
            size: bytes,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        },
    )
}

/// The bake kernel, queued only when the opaque pipelines read the cache.
#[derive(Resource)]
pub(in crate::chunk) struct TintBakePipeline {
    id: Option<CachedComputePipelineId>,
    sources: BindGroupLayoutDescriptor,
    output: BindGroupLayoutDescriptor,
}

impl TintBakePipeline {
    /// The kernel's group 0 and group 1 layouts.
    pub(in crate::chunk) fn layouts(
        &self,
        cache: &PipelineCache,
    ) -> (BindGroupLayout, BindGroupLayout) {
        (
            cache.get_bind_group_layout(&self.sources),
            cache.get_bind_group_layout(&self.output),
        )
    }
}

impl FromWorld for TintBakePipeline {
    fn from_world(world: &mut World) -> Self {
        let enabled = world
            .resource::<crate::chunk::pipeline::layouts::ChunkPipeline>()
            .tint_cache;
        let sources = BindGroupLayoutDescriptor::new(
            "terrain tint bake sources",
            &plan::source_layout_entries(),
        );
        let output = BindGroupLayoutDescriptor::new(
            "terrain tint bake output",
            &plan::output_layout_entries(),
        );
        let id = enabled.then(|| {
            world
                .resource::<PipelineCache>()
                .queue_compute_pipeline(ComputePipelineDescriptor {
                    label: Some("terrain tint bake".into()),
                    layout: vec![sources.clone(), output.clone()],
                    shader: crate::chunk::TINT_BAKE_SHADER_HANDLE,
                    entry_point: Some("bake".into()),
                    ..Default::default()
                })
        });
        Self {
            id,
            sources,
            output,
        }
    }
}

/// Whether [`record_tint_bake`] has work: idle frames skip the system and its parameters.
pub(in crate::chunk) fn tint_bake_owed(arena: Option<Res<crate::chunk::ChunkGpuArena>>) -> bool {
    arena.is_some_and(|arena| arena.tint_cache.has_work())
}

/// Copies a grown cache before overwriting or invalidating reused ranges for this frame.
pub(in crate::chunk) fn record_tint_bake(
    arena: Option<ResMut<crate::chunk::ChunkGpuArena>>,
    pipeline: Option<Res<TintBakePipeline>>,
    cache: Res<PipelineCache>,
    gpu: (Res<RenderDevice>, Res<RenderQueue>),
    mut context: RenderContext,
) {
    let Some(mut arena) = arena else {
        return;
    };
    let arena = &mut *arena;
    let (device, queue) = gpu;
    let limit = device.limits().max_compute_workgroups_per_dimension;
    let batch = arena.tint_cache.plan_batch(&arena.allocations, limit);
    let state = &mut arena.tint_cache;
    let Some(tint) = &mut state.cache else {
        return;
    };
    let encoder = context.command_encoder();
    tint.copy_prefix(encoder);
    if batch.jobs.is_empty() {
        // Every owed allocation was dropped as departed, empty or beyond the cache.
        return;
    }
    plan::clear(encoder, &tint.buffer, &batch.waiting);
    let owed = batch.jobs.len() + batch.deferred;
    let kernel = pipeline
        .as_deref()
        .and_then(|pipeline| pipeline.id)
        .and_then(|id| cache.get_compute_pipeline(id));
    let (Some(kernel), Some((_, source_group)), Some(output_group)) =
        (kernel, &tint.source_group, &tint.output_group)
    else {
        // The queue keeps the work; its entries stay cleared until a bake can be recorded.
        plan::clear(encoder, &tint.buffer, &batch.on_failure);
        return;
    };
    let words = plan::job_words(&batch.jobs);
    let written = crate::gpu_allocation::checked(
        &device,
        "terrain tint bake jobs",
        (words.len() * 4) as u64,
        || queue.profiled_write_buffer(&tint.jobs, 0, bytemuck::cast_slice(&words)),
    );
    if written.is_none() {
        // The buffer still holds an earlier batch: bake nothing, credit no progress, and keep
        // this batch's entries cleared until a write succeeds.
        plan::clear(encoder, &tint.buffer, &batch.on_failure);
        if owed > tint.job_capacity as usize {
            state.wanted_jobs = owed;
        }
        return;
    }
    {
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
            label: Some("terrain tint bake"),
            timestamp_writes: None,
        });
        pass.set_pipeline(kernel);
        pass.set_bind_group(0, source_group, &[]);
        pass.set_bind_group(1, output_group, &[]);
        plan::dispatch(&mut pass, &batch.jobs, limit);
    }
    let capacity = tint.job_capacity;
    state.owe_growth(owed, capacity);
    state.commit(&batch);
}

#[cfg(test)]
#[path = "tint_cache_tests.rs"]
mod tests;

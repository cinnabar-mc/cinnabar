//! Resident far-terrain tiles: quads in one storage buffer, cell colours in one texture array.

use crate::gpu_allocation::Requirement;
use crate::queue_writes::ProfiledQueue as _;
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    sync::Arc,
    time::Duration,
};

use bevy::{
    camera::primitives::{Aabb, Frustum},
    math::{Affine3A, Vec3},
    prelude::{
        Camera3d, Commands, Component, DetectChanges, Entity, Query, Res, ResMut, Resource, Time,
        With,
    },
    render::{
        render_resource::{
            BindGroup, BindGroupEntry, BindGroupLayoutDescriptor, BindGroupLayoutEntry,
            BindingResource, BindingType, BlendState, Buffer, BufferBindingType, BufferDescriptor,
            BufferId, BufferUsages, CachedRenderPipelineId, ColorTargetState, ColorWrites,
            CompareFunction, DepthStencilState, Extent3d, Face, FragmentState, MultisampleState,
            Origin3d, PipelineCache, PrimitiveState, RenderPipelineDescriptor, ShaderStages,
            ShaderType, TexelCopyBufferLayout, TexelCopyTextureInfo, Texture, TextureAspect,
            TextureDescriptor, TextureDimension, TextureFormat, TextureSampleType, TextureUsages,
            TextureView, TextureViewDescriptor, TextureViewDimension, TextureViewId, VertexState,
        },
        renderer::{RenderDevice, RenderQueue},
        view::{ExtractedView, Msaa, ViewUniform, ViewUniforms},
    },
};
use far_terrain::{
    ColumnPos, NearMask, TileKey, TileMesh,
    config::{LEVEL_COUNT, TILE_CELLS},
};
use render_scene::{
    FarTerrainCapacity, FarTerrainResidency, FarTerrainScene,
    far_terrain::{QUAD_BYTES, TILE_LAYER_BYTES, TILE_LAYER_ROWS, TILE_RECORD_BYTES},
};

use super::SHADER;

#[path = "gpu_coverage.rs"]
mod coverage;
#[path = "gpu_handoff.rs"]
mod handoff;
#[path = "gpu_upload.rs"]
mod upload;
#[path = "gpu_views.rs"]
mod views;

#[cfg(test)]
use views::BindGroupKey;
pub(super) use views::{FarBatch, FarTerrainView, prepare_far_terrain_views};

const MASK_HEADER_WORDS: usize = 4;
const UPLOAD_TILES_PER_FRAME: usize = 8;
const UPLOAD_BYTES_PER_FRAME: u64 = 1024 * 1024;

struct Resident {
    mesh: Arc<TileMesh>,
    slot: u32,
    quads: Range<u32>,
    visible: bool,
    /// Ordered opacity and depth rank of each column, in `TileKey::columns` order.
    presentation: Vec<u8>,
    /// Whether any column has a depth rank, which only the handoff pipeline applies.
    ranked: bool,
    /// All columns draw every solid sample without a handoff.
    settled: bool,
}

/// The low instance bit selects the presentation table. The remaining bits name the slot.
#[derive(Clone)]
pub(super) struct FarDraw {
    key: TileKey,
    pub(super) slot: u32,
    pub(super) fading: bool,
    /// Its solid quads.
    pub(super) quads: Range<u32>,
    pub(super) translucent: Range<u32>,
    pub(super) bounds: Aabb,
}

/// How a far-terrain pipeline draws its quads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FarPass {
    /// Solid tiles at their own depth, which settled tiles keep testing early.
    Steady,
    /// No fragment mask or presentation test is needed.
    Solid,
    /// Solid tiles whose fragment depth ranks coplanar handoff surfaces.
    Fading,
    /// Water, ice and glass from both sides, tested against solid depth and writing none.
    Translucent {
        /// Blends encoded colour through the attachment's UNORM view.
        gamma: bool,
    },
}

impl FarPass {
    /// Whether translucent surfaces of a scene in `format` blend encoded colour, as near ones do.
    fn blends_gamma(format: TextureFormat, msaa: Msaa) -> bool {
        let hdr = format == render_scene::SCENE_HDR_FORMAT;
        crate::chunk::transparent::gamma_pass::admitted(hdr, msaa)
    }
}

#[derive(Default)]
struct FarTerrainScratch {
    wanted: HashSet<TileKey>,
    keys: Vec<TileKey>,
    fallbacks: Vec<TileKey>,
    blocked: Vec<TileKey>,
    order: Vec<(usize, (u8, usize))>,
    selected: HashMap<TileKey, usize>,
    candidates: Vec<TileKey>,
    overlaps: coverage::Overlaps,
    admissions: coverage::Admissions,
    ranges: super::ranges::QuadRanges,
    mask_words: Vec<u32>,
    protected: HashSet<ColumnPos>,
}

impl FarTerrainScratch {
    fn clear(&mut self) {
        self.wanted.clear();
        self.keys.clear();
        self.fallbacks.clear();
        self.blocked.clear();
        self.order.clear();
        self.selected.clear();
        self.candidates.clear();
        self.overlaps.clear();
        self.admissions = Default::default();
        self.ranges.clear();
        self.mask_words.clear();
        self.protected.clear();
    }
}

#[derive(Resource)]
pub(crate) struct FarTerrainGpu {
    /// The device tier's ceiling on slots and quads.
    capacity: FarTerrainCapacity,
    quads: Buffer,
    quad_capacity: u32,
    ranges: super::ranges::QuadRanges,
    records: Buffer,
    colours: Texture,
    colours_view: TextureView,
    slots: u32,
    free_slots: Vec<u32>,
    /// Optional growth waits until resident storage is released before trying again.
    growth_blocked: bool,
    mask: Buffer,
    mask_words: u64,
    resident: HashMap<TileKey, Resident>,
    applied_tiles: Option<Arc<[Arc<TileMesh>]>>,
    applied_mask: Option<Arc<NearMask>>,
    applied_world: Option<FarTerrainResidency>,
    protected: HashSet<ColumnPos>,
    empty_far: HashSet<ColumnPos>,
    tile_goal: HashSet<TileKey>,
    tile_handoffs: HashMap<TileKey, far_terrain::Handoff>,
    column_handoffs: HashMap<ColumnPos, u32>,
    presentation_steps: HashMap<TileKey, u32>,
    publication_revision: u64,
    pub(super) draws: Vec<FarDraw>,
    scratch: FarTerrainScratch,
    layout: BindGroupLayoutDescriptor,
    pipelines: Vec<((TextureFormat, u32, FarPass), CachedRenderPipelineId)>,
}

impl FarTerrainGpu {
    pub(crate) fn new(device: &RenderDevice) -> Self {
        let storage = |binding| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::VERTEX,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let layout = BindGroupLayoutDescriptor::new(
            "far terrain bind group layout",
            &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::VERTEX_FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: Some(ViewUniform::min_size()),
                    },
                    count: None,
                },
                storage(1),
                storage(2),
                BindGroupLayoutEntry {
                    binding: 3,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: false },
                        view_dimension: TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    visibility: ShaderStages::VERTEX_FRAGMENT,
                    ..storage(4)
                },
            ],
        );
        let (colours, colours_view) = colour_texture(device, 1);
        Self {
            capacity: FarTerrainCapacity::default(),
            quads: storage_buffer(device, "far terrain quads", QUAD_BYTES),
            quad_capacity: 1,
            ranges: Default::default(),
            records: storage_buffer(device, "far terrain tiles", TILE_RECORD_BYTES),
            colours,
            colours_view,
            slots: 1,
            free_slots: vec![0],
            growth_blocked: false,
            mask: storage_buffer(
                device,
                "far terrain near columns",
                4 * MASK_HEADER_WORDS as u64,
            ),
            mask_words: MASK_HEADER_WORDS as u64,
            resident: HashMap::new(),
            applied_tiles: None,
            applied_mask: None,
            applied_world: None,
            protected: HashSet::new(),
            empty_far: HashSet::new(),
            tile_goal: HashSet::new(),
            tile_handoffs: HashMap::new(),
            column_handoffs: HashMap::new(),
            presentation_steps: HashMap::new(),
            publication_revision: 0,
            draws: Vec::new(),
            scratch: FarTerrainScratch::default(),
            layout,
            pipelines: Vec::new(),
        }
    }

    /// Reuses pipelines until the attachment format or sample count changes.
    fn pipeline(
        &mut self,
        cache: &PipelineCache,
        format: TextureFormat,
        samples: u32,
        pass: FarPass,
    ) -> CachedRenderPipelineId {
        let key = (format, samples, pass);
        if let Some((_, id)) = self.pipelines.iter().find(|(known, _)| *known == key) {
            return *id;
        }
        let id = cache.queue_render_pipeline(pipeline_descriptor(
            self.layout.clone(),
            format,
            samples,
            pass,
        ));
        self.pipelines.push((key, id));
        id
    }

    /// Clockless batches, whose covered predecessors retire without a fade.
    #[cfg(test)]
    fn apply_tiles(
        &mut self,
        device: &RenderDevice,
        queue: &RenderQueue,
        tiles: &[Arc<TileMesh>],
    ) -> bool {
        self.apply_tiles_at(device, queue, tiles, None)
    }

    /// Uploads one bounded batch, retaining covering draws until their replacements are admitted
    /// and, with a presentation clock, have faded in. Returns false for deferred uploads; only
    /// required allocation failures invalidate terrain.
    fn apply_tiles_at(
        &mut self,
        device: &RenderDevice,
        queue: &RenderQueue,
        tiles: &[Arc<TileMesh>],
        now: Option<Duration>,
    ) -> bool {
        self.publication_revision = self.publication_revision.wrapping_add(1);
        self.scratch.wanted.clear();
        self.scratch
            .wanted
            .extend(tiles.iter().map(|mesh| mesh.key));
        if self.tile_goal != self.scratch.wanted {
            // A retarget commits the proven transitions whose proofs it changes, and no others.
            self.finish_retargeted_handoffs();
            self.tile_goal.clone_from(&self.scratch.wanted);
        }
        self.scratch.admissions.stalled = false;
        self.scratch
            .overlaps
            .rebuild(&self.tile_goal, &self.resident);
        let mut stale = std::mem::take(&mut self.scratch.keys);
        stale.clear();
        stale.extend(
            self.resident
                .iter()
                .filter(|(key, resident)| {
                    !self.scratch.wanted.contains(key)
                        && (!resident.visible
                            || (!coverage::protects_columns(&self.protected, **key)
                                && self.scratch.overlaps.of(**key).next().is_none()
                                && !coverage::protects_columns(&self.empty_far, **key)))
                })
                .map(|(key, _)| *key),
        );
        for key in stale.drain(..) {
            self.retire(key);
        }
        self.scratch.keys = stale;
        self.scratch.fallbacks.clear();
        self.scratch.fallbacks.extend(
            self.resident
                .keys()
                .copied()
                .filter(|key| !self.tile_goal.contains(key)),
        );
        let fallbacks = self.scratch.fallbacks.len();
        self.grow_slots(
            device,
            queue,
            (tiles.len() + fallbacks).min(u32::MAX as usize) as u32,
        );
        let quad_count = tiles.iter().fold(0_u64, |count, mesh| {
            count.saturating_add(mesh.quads.len() as u64)
        });
        let quad_count = self
            .resident
            .iter()
            .filter(|(key, _)| !self.scratch.wanted.contains(key))
            .fold(quad_count, |count, (_, resident)| {
                count.saturating_add(resident.quads.len() as u64)
            });
        self.grow_quads(
            device,
            queue,
            quad_count.min(u64::from(u32::MAX)) as u32,
            Requirement::Optional,
        );
        // Finer tiles first, retained fallbacks included; when space runs out, coarser
        // residents make room, and only what nothing coarser can free is left out.
        upload_order_into(tiles.iter().map(|mesh| mesh.key), &mut self.scratch.order);
        self.scratch.selected.clear();
        self.scratch.selected.extend(
            tiles
                .iter()
                .enumerate()
                .map(|(index, mesh)| (mesh.key, index)),
        );
        let mut uploaded_tiles = 0;
        let mut uploaded_bytes = 0;
        let start = std::mem::take(&mut self.scratch.admissions.resume);
        let mut complete = start == 0;
        let mut allocation_failed = start != 0;
        let mut attempts = 0;
        for order_index in start..self.scratch.order.len() {
            let (index, rank) = self.scratch.order[order_index];
            let mesh = &tiles[index];
            if self.current(mesh) {
                continue;
            }
            // A partial rebuild cannot overwrite the only visible evidence for another column.
            if !matches!(&mesh.coverage, far_terrain::TileCoverage::Complete)
                && self.resident.get(&mesh.key).is_some_and(|old| {
                    old.visible
                        && old
                            .mesh
                            .covered_columns()
                            .any(|column| !mesh.covers(column))
                })
            {
                continue;
            }
            let bytes = mesh.quads.len() as u64 * QUAD_BYTES
                + TILE_RECORD_BYTES
                + mesh.colours.len() as u64;
            // Admit an oversized first tile so a valid mesh can never starve.
            if uploaded_tiles >= UPLOAD_TILES_PER_FRAME
                || (uploaded_tiles > 0 && uploaded_bytes + bytes > UPLOAD_BYTES_PER_FRAME)
            {
                complete = false;
                break;
            }
            // Leave a second batch of attempts for smaller replacements after early misses.
            if attempts == 2 * UPLOAD_TILES_PER_FRAME {
                if uploaded_tiles == 0 {
                    self.scratch.admissions.resume = order_index;
                }
                complete = false;
                break;
            }
            attempts += 1;
            let Some((slot, quads)) = self.allocate_tile(device, queue, mesh, tiles, rank) else {
                allocation_failed = true;
                // A later coarser replacement may free space without uncovering a fallback.
                complete &=
                    self.scratch.fallbacks.is_empty() && !self.resident.contains_key(&mesh.key);
                continue;
            };
            // Earlier misses need another pass after this allocation changes free
            // space or makes a retained fallback reclaimable.
            complete &= !allocation_failed;
            let upload = upload::TileUpload {
                gpu: self,
                slot,
                quads: Some(quads),
            };
            if upload.commit(device, queue, mesh, bytes).is_err() {
                return false;
            }
            uploaded_tiles += 1;
            uploaded_bytes += bytes;
        }
        let before = self.resident.len();
        self.update_coverage(tiles, now);
        // No room changed and every lower-priority replacement got its chance.
        self.scratch.admissions.stalled = allocation_failed
            && uploaded_tiles == 0
            && before == self.resident.len()
            && self.scratch.admissions.resume == 0;
        self.refresh_presentation(device, queue, now.unwrap_or_default());
        complete
    }

    /// Allocates a tile without retiring its coverage unless the complete allocation fits.
    fn allocate_tile(
        &mut self,
        device: &RenderDevice,
        queue: &RenderQueue,
        mesh: &TileMesh,
        tiles: &[Arc<TileMesh>],
        rank: (u8, usize),
    ) -> Option<(u32, Range<u32>)> {
        let count = mesh.quads.len() as u32;
        if self
            .resident
            .get(&mesh.key)
            .is_some_and(|old| old.quads.len() >= count as usize)
        {
            let old = self.resident.remove(&mesh.key).expect("reusable resident");
            let quads = old.quads.start..old.quads.start + count;
            if quads.end < old.quads.end {
                self.growth_blocked = false;
            }
            self.ranges.release(quads.end..old.quads.end);
            return Some((old.slot, quads));
        }
        if !self.resident.contains_key(&mesh.key)
            && let Some(slot) = self.allocate_slot(device, queue)
        {
            if let Some(quads) = self.allocate_quads(device, queue, count) {
                return Some((slot, quads));
            }
            self.free_slots.push(slot);
        }
        self.scratch.ranges.clone_from(&self.ranges);
        let replacing = self.resident.contains_key(&mesh.key);
        if replacing && let Some(quads) = self.try_reclaim(device, queue, mesh.key, count) {
            let old = self.resident.remove(&mesh.key).expect("replacement");
            self.tile_handoffs.remove(&mesh.key);
            return Some((old.slot, quads));
        }

        let mut candidates = std::mem::take(&mut self.scratch.candidates);
        candidates.clear();
        candidates.extend(self.scratch.fallbacks.iter().copied().filter(|&key| {
            self.resident.contains_key(&key) && self.reclaimable(key, tiles, mesh.key)
        }));
        // Upload order already ranks every requested resident. Evict from its tail.
        candidates.extend(
            self.scratch
                .order
                .iter()
                .rev()
                .take_while(|(_, other)| *other > rank)
                .map(|&(index, _)| tiles[index].key)
                .filter(|&key| {
                    key != mesh.key
                        && self.resident.contains_key(&key)
                        && !self.protects(key)
                        && !self
                            .scratch
                            .overlaps
                            .of(key)
                            .any(|old| self.resident.contains_key(&old))
                }),
        );
        let mut allocated = None;
        for (index, &key) in candidates.iter().enumerate() {
            let Some(quads) = self.try_reclaim(device, queue, key, count) else {
                continue;
            };
            for key in replacing
                .then_some(&mesh.key)
                .into_iter()
                .chain(&candidates[..=index])
            {
                let old = self.resident.remove(key).expect("planned resident");
                self.tile_handoffs.remove(key);
                self.free_slots.push(old.slot);
            }
            self.scratch
                .fallbacks
                .retain(|key| self.resident.contains_key(key));
            allocated = Some((self.free_slots.pop().expect("retired slot"), quads));
            break;
        }
        self.scratch.candidates = candidates;
        allocated
    }

    /// Accumulates releases in scratch. Only a fitting reservation commits the free list.
    fn try_reclaim(
        &mut self,
        device: &RenderDevice,
        queue: &RenderQueue,
        key: TileKey,
        count: u32,
    ) -> Option<Range<u32>> {
        self.scratch
            .ranges
            .release(self.resident[&key].quads.clone());
        let quads = self.scratch.ranges.allocate(count);
        if quads.end > self.ceiling(device).quads
            || !self.grow_quads(device, queue, quads.end, self.quad_requirement(count))
        {
            self.scratch.ranges.release(quads);
            return None;
        }
        std::mem::swap(&mut self.ranges, &mut self.scratch.ranges);
        Some(quads)
    }

    /// Whether the requested revision has an uploaded range, even if a fallback still hides it.
    fn current(&self, mesh: &TileMesh) -> bool {
        self.resident
            .get(&mesh.key)
            .is_some_and(|resident| resident.mesh.revision == mesh.revision)
    }

    /// Discards the old world's coverage and acknowledgements before preparing another world.
    pub(crate) fn invalidate_publication(&mut self) {
        if !self.resident.is_empty() {
            self.growth_blocked = false;
        }
        self.resident.clear();
        self.ranges.clear();
        self.free_slots.clear();
        self.free_slots.extend((0..self.slots).rev());
        self.draws.clear();
        self.scratch.clear();
        self.applied_tiles = None;
        self.applied_mask = None;
        self.protected.clear();
        self.empty_far.clear();
        self.tile_goal.clear();
        self.tile_handoffs.clear();
        self.column_handoffs.clear();
        self.presentation_steps.clear();
    }

    /// The tier's ceiling within what this device's bindings allow.
    fn ceiling(&self, device: &RenderDevice) -> FarTerrainCapacity {
        self.capacity.within(&device.limits())
    }

    /// Adopts a tier's ceiling. Storage already past a lower one is dropped and refilled
    /// within it.
    fn set_capacity(&mut self, device: &RenderDevice, capacity: FarTerrainCapacity) {
        if self.capacity == capacity {
            return;
        }
        self.capacity = capacity;
        self.scratch.admissions.resume = 0;
        self.growth_blocked = false;
        self.applied_tiles = None;
        if self.slots > capacity.slots || self.quad_capacity > capacity.quads {
            self.invalidate_publication();
            self.release_storage(device);
        }
    }

    /// Returns grown storage to its initial size once nothing is resident, as when far
    /// terrain is turned off or a shader pack draws the world without it.
    fn release_storage(&mut self, device: &RenderDevice) {
        if !self.resident.is_empty() || (self.quad_capacity == 1 && self.slots == 1) {
            return;
        }
        self.quads = storage_buffer(device, "far terrain quads", QUAD_BYTES);
        self.quad_capacity = 1;
        self.ranges.clear();
        self.records = storage_buffer(device, "far terrain tiles", TILE_RECORD_BYTES);
        (self.colours, self.colours_view) = colour_texture(device, 1);
        self.slots = 1;
        self.free_slots.clear();
        self.free_slots.push(0);
        self.scratch = FarTerrainScratch::default();
        self.growth_blocked = false;
    }

    /// Writes only one admitted tile's geometry, record and colour layer.
    fn upload(&mut self, queue: &RenderQueue, mesh: &TileMesh, slot: u32, quads: &Range<u32>) {
        if !mesh.quads.is_empty() {
            let bytes: &[u8] = bytemuck::cast_slice(&mesh.quads);
            queue.profiled_write_buffer(&self.quads, u64::from(quads.start) * QUAD_BYTES, bytes);
        }
        let [x, z] = mesh.key.origin();
        let record = [x as u32, z as u32, u32::from(mesh.key.level), 0];
        queue.profiled_write_buffer(
            &self.records,
            u64::from(slot) * TILE_RECORD_BYTES,
            bytemuck::cast_slice(&record),
        );
        handoff::write_rows(queue, &self.colours, slot, 0, &mesh.colours);
    }

    /// Takes a free layer and record slot, growing their resources within the ceiling.
    fn allocate_slot(&mut self, device: &RenderDevice, queue: &RenderQueue) -> Option<u32> {
        if self.free_slots.is_empty() {
            self.grow_slots(device, queue, self.slots.saturating_add(1));
        }
        self.free_slots.pop()
    }

    /// Copies existing layers and records before publishing larger replacements.
    fn grow_slots(&mut self, device: &RenderDevice, queue: &RenderQueue, required: u32) {
        let slots = self.ceiling(device).slots_for(required);
        if slots <= self.slots || self.growth_blocked {
            return;
        }
        let bytes = u64::from(slots) * (TILE_RECORD_BYTES + TILE_LAYER_BYTES);
        // Out of memory: no slot frees, so admission evicts lower-priority tiles instead.
        let Some(((colours, view), records)) =
            crate::gpu_allocation::checked(device, "far terrain tile slots", bytes, || {
                (
                    colour_texture(device, slots),
                    storage_buffer(
                        device,
                        "far terrain tiles",
                        u64::from(slots) * TILE_RECORD_BYTES,
                    ),
                )
            })
        else {
            self.growth_blocked = true;
            return;
        };
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(&self.records, 0, &records, 0, self.records.size());
        encoder.copy_texture_to_texture(
            self.colours.as_image_copy(),
            colours.as_image_copy(),
            self.colours.size(),
        );
        // Submission flushes earlier writes to the old resources before the copies.
        // Later uploads to the new resources must be queued after this submission.
        queue.submit([encoder.finish()]);
        self.colours = colours;
        self.colours_view = view;
        self.records = records;
        self.free_slots.extend((self.slots..slots).rev());
        self.slots = slots;
    }

    /// Allocates quads, copying existing geometry if the buffer must grow.
    fn allocate_quads(
        &mut self,
        device: &RenderDevice,
        queue: &RenderQueue,
        count: u32,
    ) -> Option<Range<u32>> {
        let range = self.ranges.allocate(count);
        if range.end > self.ceiling(device).quads
            || !self.grow_quads(device, queue, range.end, self.quad_requirement(count))
        {
            self.ranges.release(range);
            return None;
        }
        Some(range)
    }

    /// Growth is required only if a tile cannot fit even after evicting every other tile.
    fn quad_requirement(&self, count: u32) -> Requirement {
        if count > self.quad_capacity {
            Requirement::Required
        } else {
            Requirement::Optional
        }
    }

    /// Copies only the quad buffer when the selected geometry outgrows its capacity. False,
    /// keeping the old buffer, when the device is out of memory for the larger one.
    fn grow_quads(
        &mut self,
        device: &RenderDevice,
        queue: &RenderQueue,
        required: u32,
        requirement: Requirement,
    ) -> bool {
        let limit = self.ceiling(device).quads;
        let capacity = required.min(limit).max(1).next_power_of_two().min(limit);
        if capacity <= self.quad_capacity {
            return true;
        }
        if requirement == Requirement::Optional && self.growth_blocked {
            return false;
        }
        let Some(quads) = checked_storage_buffer(
            device,
            "far terrain quads",
            u64::from(capacity) * QUAD_BYTES,
            requirement,
        ) else {
            self.growth_blocked |= requirement == Requirement::Optional;
            return false;
        };
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(&self.quads, 0, &quads, 0, self.quads.size());
        queue.submit([encoder.finish()]);
        self.quads = quads;
        self.quad_capacity = capacity;
        true
    }
}

impl crate::pipeline_warmup::PrewarmPipelines for FarTerrainGpu {
    fn prewarm(
        &mut self,
        cache: &PipelineCache,
        view: crate::pipeline_warmup::WarmView,
        ids: &mut crate::pipeline_warmup::WarmupIds,
    ) -> Result<(), bevy::prelude::BevyError> {
        let format = view.format;
        let gamma = FarPass::blends_gamma(format, view.msaa);
        for pass in [
            FarPass::Steady,
            FarPass::Solid,
            FarPass::Fading,
            FarPass::Translucent { gamma },
        ] {
            ids.push(self.pipeline(cache, format, view.msaa.samples(), pass));
        }
        Ok(())
    }
}

/// Indices of `keys` in upload priority with their ranks: finer levels first, then the given
/// order, so a fine retained fallback near the player outranks a farther coarse tile.
fn upload_order_into(keys: impl Iterator<Item = TileKey>, order: &mut Vec<(usize, (u8, usize))>) {
    order.clear();
    order.extend(
        keys.enumerate()
            .map(|(index, key)| (index, (key.level, index))),
    );
    order.sort_unstable_by_key(|&(_, rank)| rank);
}

#[cfg(test)]
fn upload_order(keys: impl Iterator<Item = TileKey>) -> Vec<(usize, (u8, usize))> {
    let mut order = Vec::new();
    upload_order_into(keys, &mut order);
    order
}

/// Creates storage that can be migrated without replaying its CPU payload.
fn storage_buffer(device: &RenderDevice, label: &'static str, size: u64) -> Buffer {
    device.create_buffer(&BufferDescriptor {
        label: Some(label),
        size,
        usage: BufferUsages::STORAGE | BufferUsages::COPY_DST | BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    })
}

/// [`storage_buffer`], or `None` when the device is out of memory for it.
fn checked_storage_buffer(
    device: &RenderDevice,
    label: &'static str,
    size: u64,
    requirement: Requirement,
) -> Option<Buffer> {
    requirement.checked(device, label, size, || storage_buffer(device, label, size))
}

/// Creates cell-colour layers that support both uploads and GPU migration.
fn colour_texture(device: &RenderDevice, layers: u32) -> (Texture, TextureView) {
    let texture = device.create_texture(&TextureDescriptor {
        label: Some("far terrain cell colours"),
        size: Extent3d {
            width: TILE_CELLS as u32,
            height: TILE_LAYER_ROWS as u32,
            depth_or_array_layers: layers,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::Rgba8Unorm,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST | TextureUsages::COPY_SRC,
        texture_binding_view_dimension: None,
        view_formats: &[],
    });
    let view = texture.create_view(&TextureViewDescriptor {
        dimension: Some(TextureViewDimension::D2Array),
        ..Default::default()
    });
    (texture, view)
}

/// Bounds the uploaded revision.
fn tile_bounds(mesh: &TileMesh) -> Aabb {
    let [x, z] = mesh.key.origin().map(|block| block as f32);
    let width = mesh.key.width_blocks() as f32;
    Aabb::from_min_max(
        Vec3::new(x, f32::from(mesh.min_y), z),
        Vec3::new(x + width, f32::from(mesh.max_y), z + width),
    )
}

/// Depth-tested blocky geometry over the scene's colour samples, of which only the solid kinds
/// write depth. `format` is the scene's own.
fn pipeline_descriptor(
    layout: BindGroupLayoutDescriptor,
    format: TextureFormat,
    samples: u32,
    pass: FarPass,
) -> RenderPipelineDescriptor {
    let (label, entry_point, format) = match pass {
        FarPass::Steady => ("far terrain pipeline", "far_fragment", format),
        FarPass::Solid => ("far terrain solid pipeline", "far_fragment_solid", format),
        FarPass::Fading => (
            "far terrain handoff pipeline",
            "far_fragment_handoff",
            format,
        ),
        FarPass::Translucent { gamma: true } => (
            "far terrain translucent pipeline",
            "far_fragment_translucent_gamma",
            format.remove_srgb_suffix(),
        ),
        FarPass::Translucent { gamma: false } => (
            "far terrain translucent pipeline",
            "far_fragment_translucent",
            format,
        ),
    };
    let solid = !matches!(pass, FarPass::Translucent { .. });
    RenderPipelineDescriptor {
        label: Some(label.into()),
        layout: vec![layout, crate::lighting::layout()],
        vertex: VertexState {
            shader: SHADER,
            entry_point: Some("far_vertex".into()),
            ..Default::default()
        },
        fragment: Some(FragmentState {
            shader: SHADER,
            entry_point: Some(entry_point.into()),
            targets: vec![Some(ColorTargetState {
                format,
                blend: (!solid).then_some(BlendState::ALPHA_BLENDING),
                write_mask: ColorWrites::ALL,
            })],
            ..Default::default()
        }),
        primitive: PrimitiveState {
            cull_mode: solid.then_some(Face::Back),
            ..Default::default()
        },
        depth_stencil: Some(DepthStencilState {
            format: bevy::core_pipeline::core_3d::CORE_3D_DEPTH_FORMAT,
            depth_write_enabled: Some(solid),
            depth_compare: Some(CompareFunction::GreaterEqual),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: MultisampleState {
            count: samples,
            ..Default::default()
        },
        ..Default::default()
    }
}

/// Uploads changed tiles and the near mask; an unchanged scene does nothing.
pub(crate) fn prepare_far_terrain(
    scene: Res<FarTerrainScene>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    time: Option<Res<Time>>,
    mut gpu: ResMut<FarTerrainGpu>,
) {
    // Admission, protection changes and failed uploads invalidate the applied snapshots.
    // A completed fade also needs one final pass to clear its last presentation step.
    if !scene.is_changed()
        && gpu
            .applied_tiles
            .as_ref()
            .is_some_and(|tiles| Arc::ptr_eq(tiles, &scene.tiles))
        && gpu
            .applied_world
            .as_ref()
            .is_some_and(|world| world.same_world(&scene.residency))
        && gpu.capacity == scene.capacity
        && gpu.tile_handoffs.is_empty()
        && gpu.presentation_steps.is_empty()
        && (scene.target.is_some()
            || gpu
                .applied_mask
                .as_ref()
                .is_some_and(|mask| Arc::ptr_eq(mask, &scene.near)))
    {
        return;
    }
    if !gpu
        .applied_world
        .as_ref()
        .is_some_and(|world| world.same_world(&scene.residency))
    {
        gpu.invalidate_publication();
        gpu.applied_world = Some(scene.residency.clone());
    }
    gpu.set_capacity(&device, scene.capacity);
    // The extracted frame clock, shared with near admission, so both read one instant.
    let now = time.map(|time| time.elapsed());
    gpu.set_empty_coverage(
        scene
            .target
            .as_ref()
            .map(|target| target.empty_far.as_ref()),
    );
    let mut coverage_changed = !gpu
        .applied_tiles
        .as_ref()
        .is_some_and(|applied| Arc::ptr_eq(applied, &scene.tiles));
    if coverage_changed {
        gpu.scratch.admissions.select(&scene.tiles);
        let complete = gpu.apply_tiles_at(&device, &queue, &scene.tiles, now);
        gpu.applied_tiles =
            (complete || gpu.scratch.admissions.stalled).then(|| Arc::clone(&scene.tiles));
    }
    if let Some(now) = now {
        coverage_changed |= gpu.advance_handoffs(&device, &queue, now);
    }
    if coverage_changed {
        scene.residency.publish(
            gpu.resident
                .values()
                .filter(|resident| resident.visible && !resident.mesh.quads.is_empty())
                .map(|resident| (resident.mesh.key, resident.mesh.revision)),
        );
        if scene.tiles.is_empty() {
            gpu.release_storage(&device);
        }
    }
    if scene.target.is_none()
        && !gpu
            .applied_mask
            .as_ref()
            .is_some_and(|applied| Arc::ptr_eq(applied, &scene.near))
        && gpu.apply_mask(&device, &queue, &scene.near).is_ok()
    {
        gpu.applied_mask = Some(Arc::clone(&scene.near));
    }
}

#[cfg(test)]
#[path = "gpu_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "coverage_tests.rs"]
mod coverage_tests;

#[cfg(test)]
#[path = "handoff_tests.rs"]
mod handoff_tests;

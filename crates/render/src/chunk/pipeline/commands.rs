use crate::chunk::gpu::arena::buffers::{INDIRECT_OFFSET_BYTES, create_indirect_offset_buffer};
use crate::chunk::gpu_cull::model::offset_args;
use crate::chunk::transparent::liquid::{
    transparent_frame_draws, transparent_frame_draws_for_range,
};
use crate::chunk::*;
use crate::queue_writes::ProfiledQueue as _;
use render_scene::TransparentSortMetrics;

pub(in crate::chunk) fn drawable_allocation_identity(
    frame_probe: &FrameProbeScope<'_>,
    entity: Entity,
    allocation: &GpuChunkAllocation,
    active_tint_identity: ChunkBiomeTintIdentity,
) -> Option<FrameAllocationIdentity> {
    if !chunk_tint_identity_is_active(allocation.tint_identity, active_tint_identity) {
        return None;
    }
    let identity = allocation.frame_identity(entity);
    frame_probe.accepts(entity, identity).then_some(identity)
}

#[cfg(test)]
pub(in crate::chunk) fn prepare_indirect_batch_draws<'a>(
    allocations: impl IntoIterator<Item = (Entity, &'a GpuChunkAllocation)>,
    frame_probe: &FrameProbeScope<'_>,
    active_tint_identity: ChunkBiomeTintIdentity,
) -> (
    Vec<DrawIndexedIndirectArgs>,
    Vec<(Entity, FrameAllocationIdentity)>,
) {
    let mut commands = Vec::new();
    let mut drawn = Vec::new();
    for (entity, allocation) in allocations {
        let Some(identity) =
            drawable_allocation_identity(frame_probe, entity, allocation, active_tint_identity)
        else {
            continue;
        };
        let Some(command) = cutout_indirect_command(allocation) else {
            continue;
        };
        commands.push(command);
        drawn.push((entity, identity));
    }
    (commands, drawn)
}

#[cfg(test)]
pub(in crate::chunk) fn prepare_model_indirect_batch_draws<'a>(
    allocations: impl IntoIterator<Item = (Entity, &'a GpuChunkAllocation)>,
    frame_probe: &FrameProbeScope<'_>,
    active_tint_identity: ChunkBiomeTintIdentity,
) -> (
    Vec<DrawIndexedIndirectArgs>,
    Vec<(Entity, FrameAllocationIdentity)>,
) {
    let mut commands = Vec::new();
    let mut drawn = Vec::new();
    for (entity, allocation) in allocations {
        let Some(identity) =
            drawable_allocation_identity(frame_probe, entity, allocation, active_tint_identity)
        else {
            continue;
        };
        let Some(command) = model_mdi_draw_command(allocation) else {
            continue;
        };
        commands.push(command);
        drawn.push((entity, identity));
    }
    (commands, drawn)
}

#[cfg(test)]
pub(in crate::chunk) fn prepare_depth_liquid_indirect_batch_draws<'a>(
    allocations: impl IntoIterator<Item = (Entity, &'a GpuChunkAllocation)>,
    frame_probe: &FrameProbeScope<'_>,
    active_tint_identity: ChunkBiomeTintIdentity,
) -> (
    Vec<DrawIndexedIndirectArgs>,
    Vec<(Entity, FrameAllocationIdentity)>,
) {
    let mut commands = Vec::new();
    let mut drawn = Vec::new();
    for (entity, allocation) in allocations {
        let Some(identity) =
            drawable_allocation_identity(frame_probe, entity, allocation, active_tint_identity)
        else {
            continue;
        };
        let Some(command) = depth_liquid_mdi_draw_command(allocation) else {
            continue;
        };
        commands.push(command);
        drawn.push((entity, identity));
    }
    (commands, drawn)
}

/// Grows the indirect commands and their vertex offsets to hold `commands`; false, keeping both
/// old buffers and what they hold, when the device is out of memory for larger ones.
pub(in crate::chunk) fn reserve_indirect_commands(
    arena: &mut ChunkGpuArena,
    render_device: &RenderDevice,
    commands: usize,
) -> bool {
    if commands <= arena.indirect_capacity {
        return true;
    }
    let capacity = commands.next_power_of_two();
    let (Some(buffer), Some(offsets)) = (
        create_indirect_buffer(render_device, capacity),
        create_indirect_offset_buffer(render_device, capacity),
    ) else {
        return false;
    };
    arena.indirect_capacity = capacity;
    arena.indirect_buffer = buffer;
    arena.indirect_offset_buffer = offsets;
    arena.uploaded_indirect_bytes.clear();
    crate::chunk::gpu::telemetry::log_arena_capacity(arena, "indirect commands grew");
    true
}

/// Writes the changed span of commands and vertex offsets. Shaders
/// see each command's base vertex and first instance only through its offsets: DX12 leaves both
/// out of the index builtins of indirect draws.
pub(in crate::chunk) fn upload_indirect_commands_if_changed(
    arena: &mut ChunkGpuArena,
    render_device: &RenderDevice,
    render_queue: &RenderQueue,
    staging: Option<&crate::upload_staging::BufferUploadStaging>,
    commands: &[DrawIndexedIndirectArgs],
) -> Result<u64, crate::gpu_allocation::TerrainWriteError> {
    if !reserve_indirect_commands(arena, render_device, commands.len()) {
        return Err(crate::gpu_allocation::TerrainWriteError);
    }
    let bytes: &[u8] = bytemuck::cast_slice(commands);
    if arena.uploaded_indirect_bytes == bytes {
        return Ok(0);
    }
    let changed = changed_indirect_range(&arena.uploaded_indirect_bytes, bytes);
    if changed.is_empty() {
        arena.uploaded_indirect_bytes.truncate(bytes.len());
        return Ok(0);
    }
    let first = changed.start as u64;
    let commands = &commands[changed.clone()];
    let written = commands.len() as u64 * (INDEXED_INDIRECT_BYTES + INDIRECT_OFFSET_BYTES);
    #[cfg(feature = "tracy")]
    let _span = bevy::log::info_span!(
        "terrain.indirect_write",
        commands = commands.len(),
        bytes = written
    )
    .entered();
    let (args, offsets): (Vec<_>, Vec<_>) = (first as u32..)
        .zip(commands)
        .map(|(draw, command)| offset_args(draw, bytemuck::cast(*command)))
        .unzip();
    crate::gpu_allocation::terrain_write(
        render_device,
        "terrain indirect upload",
        written,
        || {
            let writes: [crate::upload_staging::BufferWrite<'_>; 2] = [
                (
                    &arena.indirect_buffer,
                    first * INDEXED_INDIRECT_BYTES,
                    bytemuck::cast_slice(&args),
                ),
                (
                    &arena.indirect_offset_buffer,
                    first * INDIRECT_OFFSET_BYTES,
                    bytemuck::cast_slice(&offsets),
                ),
            ];
            if let Some(staging) = staging {
                staging.write_batch(render_device, render_queue, &writes);
            } else {
                for (buffer, offset, bytes) in writes {
                    render_queue.profiled_write_buffer(buffer, offset, bytes);
                }
            }
        },
    )?;
    #[cfg(feature = "tracy")]
    drop(_span);
    let start = changed.start * INDEXED_INDIRECT_BYTES as usize;
    let end = changed.end * INDEXED_INDIRECT_BYTES as usize;
    arena.uploaded_indirect_bytes.resize(bytes.len(), 0);
    arena.uploaded_indirect_bytes[start..end].copy_from_slice(&bytes[start..end]);
    Ok(written)
}

/// Only identical slots at the same absolute draw index can keep their DX12 offsets.
fn changed_indirect_range(previous: &[u8], current: &[u8]) -> Range<usize> {
    let previous = previous
        .as_chunks::<{ INDEXED_INDIRECT_BYTES as usize }>()
        .0;
    let current = current.as_chunks::<{ INDEXED_INDIRECT_BYTES as usize }>().0;
    let mut common = previous.iter().zip(current);
    let Some(first) = common.position(|(old, new)| old != new) else {
        return previous.len().min(current.len())..current.len();
    };
    let end = if current.len() > previous.len() {
        current.len()
    } else {
        current.len() - common.rev().take_while(|(old, new)| old == new).count()
    };
    first..end
}

pub(in crate::chunk) fn sorted_visible_entities<T>(
    visible: impl IntoIterator<Item = (Entity, T)>,
) -> Vec<(Entity, T)> {
    let mut visible = visible.into_iter().collect::<Vec<_>>();
    visible.sort_by_key(|(render_entity, _)| *render_entity);
    visible
}

/// Draws nearby cubes first, with stable entity ties across camera turns.
pub(in crate::chunk) fn front_to_back_cube_entities(
    visible: impl IntoIterator<Item = (Entity, SubChunkKey)>,
    [x, y, z]: [i32; 3],
) -> Vec<Entity> {
    let mut visible = visible
        .into_iter()
        .map(|(entity, key)| {
            let square = |a: i32, b| u64::from(a.abs_diff(b)).pow(2);
            let distance = square(key.x, x)
                .saturating_add(square(key.y, y))
                .saturating_add(square(key.z, z));
            (distance, entity)
        })
        .collect::<Vec<_>>();
    visible.sort_unstable();
    visible.into_iter().map(|(_, entity)| entity).collect()
}

#[cfg(test)]
mod order_tests;

pub(in crate::chunk) type DrawChunkCommands = crate::gpu_timing::GpuDrawSpan<
    { render_scene::RuntimeStage::GpuTerrainCutout as usize },
    (
        crate::chunk::gpu_cull::SkipOccludedTerrain,
        SetItemPipeline,
        crate::lighting::SetWorldLightmap,
        DrawPackedChunk,
    ),
>;
pub(in crate::chunk) type DrawChunkIndirectCommands = crate::gpu_timing::GpuDrawSpan<
    { render_scene::RuntimeStage::GpuTerrainCutout as usize },
    (
        SetItemPipeline,
        crate::lighting::SetWorldLightmap,
        DrawPackedChunksIndirect,
    ),
>;
pub(in crate::chunk) type DrawModelCommands = crate::gpu_timing::GpuDrawSpan<
    { render_scene::RuntimeStage::GpuTerrainModel as usize },
    (
        crate::chunk::gpu_cull::SkipOccludedTerrain,
        SetItemPipeline,
        crate::lighting::SetWorldLightmap,
        DrawPackedModel,
    ),
>;
pub(in crate::chunk) type DrawModelIndirectCommands = crate::gpu_timing::GpuDrawSpan<
    { render_scene::RuntimeStage::GpuTerrainModel as usize },
    (
        SetItemPipeline,
        crate::lighting::SetWorldLightmap,
        DrawPackedModelsIndirect,
    ),
>;
pub(in crate::chunk) type DrawTransparentModelCommands = crate::gpu_timing::GpuDrawSpan<
    { render_scene::RuntimeStage::GpuTerrainTransparent as usize },
    (
        SetItemPipeline,
        crate::lighting::SetWorldLightmap,
        DrawPackedTransparentModel,
    ),
>;
pub(in crate::chunk) type DrawDepthLiquidCommands = crate::gpu_timing::GpuDrawSpan<
    { render_scene::RuntimeStage::GpuTerrainDepthLiquid as usize },
    (
        crate::chunk::gpu_cull::SkipOccludedTerrain,
        SetItemPipeline,
        crate::lighting::SetWorldLightmap,
        DrawDepthLiquid,
    ),
>;
pub(in crate::chunk) type DrawDepthLiquidIndirectCommands = crate::gpu_timing::GpuDrawSpan<
    { render_scene::RuntimeStage::GpuTerrainDepthLiquid as usize },
    (
        SetItemPipeline,
        crate::lighting::SetWorldLightmap,
        DrawDepthLiquidsIndirect,
    ),
>;
pub(in crate::chunk) type DrawTransparentLiquidCommands = crate::gpu_timing::GpuDrawSpan<
    { render_scene::RuntimeStage::GpuTerrainTransparent as usize },
    (
        SetItemPipeline,
        crate::lighting::SetWorldLightmap,
        DrawTransparentLiquid,
    ),
>;
pub(in crate::chunk) type DrawTransparentLiquidDirectCommands = crate::gpu_timing::GpuDrawSpan<
    { render_scene::RuntimeStage::GpuTerrainTransparent as usize },
    (
        SetItemPipeline,
        crate::lighting::SetWorldLightmap,
        DrawTransparentLiquidDirect,
    ),
>;
pub(in crate::chunk) type DrawTransparentLiquidIndirectCommands = crate::gpu_timing::GpuDrawSpan<
    { render_scene::RuntimeStage::GpuTerrainTransparent as usize },
    (
        SetItemPipeline,
        crate::lighting::SetWorldLightmap,
        DrawTransparentLiquidIndirect,
    ),
>;
pub(in crate::chunk) type OpaqueChunkViewQuery = (Entity, Read<ViewUniformOffset>);

pub(in crate::chunk) fn record_visibility_direct_submission(
    probe: &ActiveVisibilityFrameProbe,
    view: Entity,
    key: SubChunkKey,
) -> bool {
    probe.record_direct(view, key)
}

pub(in crate::chunk) fn record_visibility_mdi_submissions(
    probe: &ActiveVisibilityFrameProbe,
    view: Entity,
    keys: impl IntoIterator<Item = SubChunkKey>,
) -> usize {
    probe.record_mdi(view, keys)
}

// A draw's first instance selects packed quad records and its base vertex / 4 the per-draw origin.
// Direct draws pass both natively, indirect ones through `indirect_offset_buffer`. Direct drawing
// is the fallback only on adapters that expose BASE_VERTEX. This draws the cutout run.
pub(in crate::chunk) struct DrawPackedChunk;

pub(in crate::chunk) struct DrawTransparentLiquid;

pub(in crate::chunk) struct DrawDepthLiquid;

impl<P: PhaseItem> RenderCommand<P> for DrawDepthLiquid {
    type Param = (
        SRes<ChunkGpuArena>,
        SRes<ActiveFrameProbe>,
        SRes<ActiveVisibilityFrameProbe>,
    );
    type ViewQuery = OpaqueChunkViewQuery;
    type ItemQuery = Read<GpuChunkAllocation>;

    fn render<'w>(
        item: &P,
        (view_entity, view_offset): ROQueryItem<'w, '_, Self::ViewQuery>,
        allocation: Option<ROQueryItem<'w, '_, Self::ItemQuery>>,
        (arena, frame_probe, visibility_probe): SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let arena = arena.into_inner();
        let frame_probe = frame_probe.into_inner();
        let (Some(bind_group), Some(allocation)) = (&arena.bind_group, allocation) else {
            return RenderCommandResult::Skip;
        };
        let identity = FrameAllocationIdentity {
            entity: item.entity(),
            key: allocation.key,
            generation: allocation.generation,
        };
        if !frame_probe.accepts(item.entity(), identity) {
            return RenderCommandResult::Skip;
        }
        let Some(command) = depth_liquid_direct_draw_command(allocation) else {
            return RenderCommandResult::Skip;
        };
        pass.set_bind_group(0, bind_group, &[view_offset.offset]);
        pass.set_index_buffer(arena.index_buffer.slice(..), IndexFormat::Uint32);
        pass.set_vertex_buffer(0, arena.vertex_offset_buffer.slice(..));
        pass.draw_indexed(
            command.first_index..command.first_index + command.index_count,
            command.base_vertex,
            command.first_instance..command.first_instance + command.instance_count,
        );
        frame_probe.record_direct_streams(item.entity(), identity, ChunkStreamMask::LIQUID);
        record_visibility_direct_submission(
            visibility_probe.into_inner(),
            view_entity,
            allocation.key,
        );
        RenderCommandResult::Success
    }
}

impl RenderCommand<Transparent3d> for DrawTransparentLiquid {
    type Param = (
        SRes<ChunkGpuArena>,
        SRes<TransparentSortRuntime>,
        SRes<TransparentSortMetrics>,
        SRes<ActiveFrameProbe>,
    );
    type ViewQuery = Read<ViewUniformOffset>;
    type ItemQuery = ();

    fn render<'w>(
        item: &Transparent3d,
        view_offset: ROQueryItem<'w, '_, Self::ViewQuery>,
        _item_query: Option<ROQueryItem<'w, '_, Self::ItemQuery>>,
        (arena, runtime, metrics, frame_probe): SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let arena = arena.into_inner();
        let runtime = runtime.into_inner();
        if runtime.view_entity != Some(item.entity()) {
            return RenderCommandResult::Skip;
        }
        let (Some(bind_group), Some(snapshot)) =
            (&arena.transparent_bind_group, runtime.state.committed())
        else {
            return RenderCommandResult::Skip;
        };
        let PhaseItemExtraIndex::IndirectParametersIndex {
            range: ref_range, ..
        } = item.extra_index.clone()
        else {
            return RenderCommandResult::Skip;
        };
        let Some(args) = transparent_draw_range_args(
            snapshot.buffer_slot(),
            arena.transparent_slot_refs,
            ref_range.clone(),
        ) else {
            return RenderCommandResult::Skip;
        };
        if args.instance_count == 0 {
            return RenderCommandResult::Skip;
        }
        pass.set_bind_group(0, bind_group, &[view_offset.offset]);
        pass.set_index_buffer(arena.index_buffer.slice(..), IndexFormat::Uint32);
        pass.draw_indexed(
            args.first_index..args.first_index + args.index_count,
            args.base_vertex,
            args.first_instance..args.first_instance + args.instance_count,
        );
        let frame_probe = frame_probe.into_inner();
        frame_probe.record_transparent_draw(snapshot.generation(), || {
            transparent_frame_draws_for_range(snapshot, arena, ref_range)
        });
        let generation = snapshot.generation().get();
        record_encoded_transparent_generation(metrics.into_inner(), ViewSortGeneration(generation));
        RenderCommandResult::Success
    }
}

/// Draws direct water or a visible group of static sheets.
/// Visible water remains drawn when sorting or the ref ceiling leaves it out.
pub(in crate::chunk) struct DrawTransparentLiquidDirect;

impl RenderCommand<Transparent3d> for DrawTransparentLiquidDirect {
    type Param = (
        SRes<ChunkGpuArena>,
        SRes<TransparentSortRuntime>,
        SRes<TransparentSortMetrics>,
        SRes<ActiveFrameProbe>,
    );
    type ViewQuery = Read<ViewUniformOffset>;
    type ItemQuery = Read<GpuChunkAllocation>;

    fn render<'w>(
        item: &Transparent3d,
        view_offset: ROQueryItem<'w, '_, Self::ViewQuery>,
        allocation: Option<ROQueryItem<'w, '_, Self::ItemQuery>>,
        (arena, runtime, metrics, frame_probe): SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let arena = arena.into_inner();
        let frame_probe = frame_probe.into_inner();
        let (Some(bind_group), Some(allocation)) = (&arena.transparent_bind_group, allocation)
        else {
            return RenderCommandResult::Skip;
        };
        let identity = FrameAllocationIdentity {
            entity: item.entity(),
            key: allocation.key,
            generation: allocation.generation,
        };
        if !frame_probe.accepts(item.entity(), identity) {
            return RenderCommandResult::Skip;
        }
        let runtime = runtime.into_inner();
        let Some(command) = direct_water_draw(
            allocation,
            &item.extra_index,
            runtime.state.committed(),
            arena.transparent_slot_refs,
        ) else {
            return RenderCommandResult::Skip;
        };
        pass.set_bind_group(0, bind_group, &[view_offset.offset]);
        pass.set_index_buffer(arena.index_buffer.slice(..), IndexFormat::Uint32);
        pass.draw_indexed(
            command.first_index..command.first_index + command.index_count,
            command.base_vertex,
            command.first_instance..command.first_instance + command.instance_count,
        );
        frame_probe.record_direct_streams(item.entity(), identity, ChunkStreamMask::LIQUID);
        // Direct water is part of the committed transparent frame state.
        if let Some(snapshot) = runtime.state.committed() {
            record_encoded_transparent_generation(metrics.into_inner(), snapshot.generation());
        }
        RenderCommandResult::Success
    }
}

/// Draws the whole committed snapshot at once. The draw is direct: its first instance reaches the
/// shader only through the instance index, which DX12 indirect draws leave it out of.
pub(in crate::chunk) struct DrawTransparentLiquidIndirect;

impl<P: PhaseItem> RenderCommand<P> for DrawTransparentLiquidIndirect {
    type Param = (
        SRes<ChunkGpuArena>,
        SRes<TransparentSortRuntime>,
        SRes<TransparentSortMetrics>,
        SRes<ActiveFrameProbe>,
    );
    type ViewQuery = Read<ViewUniformOffset>;
    type ItemQuery = ();

    fn render<'w>(
        item: &P,
        view_offset: ROQueryItem<'w, '_, Self::ViewQuery>,
        _item_query: Option<ROQueryItem<'w, '_, Self::ItemQuery>>,
        (arena, runtime, metrics, frame_probe): SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let arena = arena.into_inner();
        let runtime = runtime.into_inner();
        if runtime.view_entity != Some(item.entity()) {
            return RenderCommandResult::Skip;
        }
        let (Some(bind_group), Some(snapshot)) =
            (&arena.transparent_bind_group, runtime.state.committed())
        else {
            return RenderCommandResult::Skip;
        };
        let Some(args) = transparent_indirect_args(snapshot, arena.transparent_slot_refs)
            .filter(|args| args.instance_count != 0)
        else {
            return RenderCommandResult::Skip;
        };
        pass.set_bind_group(0, bind_group, &[view_offset.offset]);
        pass.set_index_buffer(arena.index_buffer.slice(..), IndexFormat::Uint32);
        pass.draw_indexed(
            args.first_index..args.first_index + args.index_count,
            args.base_vertex,
            args.first_instance..args.first_instance + args.instance_count,
        );
        let frame_probe = frame_probe.into_inner();
        frame_probe.record_transparent_draw(snapshot.generation(), || {
            transparent_frame_draws(snapshot, arena)
        });
        let generation = snapshot.generation().get();
        record_encoded_transparent_generation(metrics.into_inner(), ViewSortGeneration(generation));
        RenderCommandResult::Success
    }
}

impl<P: PhaseItem> RenderCommand<P> for DrawPackedChunk {
    type Param = (
        SRes<ChunkGpuArena>,
        SRes<ActiveFrameProbe>,
        SRes<ActiveVisibilityFrameProbe>,
    );
    type ViewQuery = OpaqueChunkViewQuery;
    type ItemQuery = Read<GpuChunkAllocation>;

    fn render<'w>(
        item: &P,
        (view_entity, view_offset): ROQueryItem<'w, '_, Self::ViewQuery>,
        allocation: Option<ROQueryItem<'w, '_, Self::ItemQuery>>,
        (arena, frame_probe, visibility_probe): SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let arena = arena.into_inner();
        let frame_probe = frame_probe.into_inner();
        let (Some(bind_group), Some(allocation)) = (&arena.bind_group, allocation) else {
            return RenderCommandResult::Skip;
        };
        let identity = FrameAllocationIdentity {
            entity: item.entity(),
            key: allocation.key,
            generation: allocation.generation,
        };
        if !frame_probe.accepts(item.entity(), identity) {
            return RenderCommandResult::Skip;
        }
        let Some(command) = cutout_indirect_command(allocation) else {
            return RenderCommandResult::Skip;
        };
        pass.set_bind_group(0, bind_group, &[view_offset.offset]);
        pass.set_index_buffer(arena.index_buffer.slice(..), IndexFormat::Uint32);
        pass.set_vertex_buffer(0, arena.vertex_offset_buffer.slice(..));
        pass.draw_indexed(
            command.first_index..command.first_index + command.index_count,
            command.base_vertex,
            command.first_instance..command.first_instance + command.instance_count,
        );
        frame_probe.record_direct_draw(item.entity(), identity);
        record_visibility_direct_submission(
            visibility_probe.into_inner(),
            view_entity,
            allocation.key,
        );
        RenderCommandResult::Success
    }
}

pub(in crate::chunk) struct DrawPackedModel;

impl<P: PhaseItem> RenderCommand<P> for DrawPackedModel {
    type Param = (
        SRes<ChunkGpuArena>,
        SRes<ActiveFrameProbe>,
        SRes<ActiveVisibilityFrameProbe>,
    );
    type ViewQuery = OpaqueChunkViewQuery;
    type ItemQuery = Read<GpuChunkAllocation>;

    fn render<'w>(
        item: &P,
        (view_entity, view_offset): ROQueryItem<'w, '_, Self::ViewQuery>,
        allocation: Option<ROQueryItem<'w, '_, Self::ItemQuery>>,
        (arena, frame_probe, visibility_probe): SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let arena = arena.into_inner();
        let frame_probe = frame_probe.into_inner();
        let (Some(bind_group), Some(allocation)) = (&arena.bind_group, allocation) else {
            return RenderCommandResult::Skip;
        };
        let identity = FrameAllocationIdentity {
            entity: item.entity(),
            key: allocation.key,
            generation: allocation.generation,
        };
        if !frame_probe.accepts(item.entity(), identity) {
            return RenderCommandResult::Skip;
        }
        let Some(draw) = model_direct_draw_command(allocation) else {
            return RenderCommandResult::Skip;
        };
        pass.set_bind_group(0, bind_group, &[view_offset.offset]);
        pass.set_index_buffer(arena.model_index_buffer.slice(..), IndexFormat::Uint32);
        pass.set_vertex_buffer(0, arena.vertex_offset_buffer.slice(..));
        pass.draw_indexed(
            draw.first_index..draw.first_index + draw.index_count,
            draw.base_vertex,
            draw.first_instance..draw.first_instance + draw.instance_count,
        );
        frame_probe.record_direct_streams(item.entity(), identity, ChunkStreamMask::MODEL);
        record_visibility_direct_submission(
            visibility_probe.into_inner(),
            view_entity,
            allocation.key,
        );
        RenderCommandResult::Success
    }
}

pub(in crate::chunk) struct DrawPackedTransparentModel;

impl<P: PhaseItem> RenderCommand<P> for DrawPackedTransparentModel {
    type Param = (SRes<ChunkGpuArena>, SRes<ActiveFrameProbe>);
    type ViewQuery = Read<ViewUniformOffset>;
    type ItemQuery = Read<GpuChunkAllocation>;

    fn render<'w>(
        item: &P,
        view_offset: ROQueryItem<'w, '_, Self::ViewQuery>,
        allocation: Option<ROQueryItem<'w, '_, Self::ItemQuery>>,
        (arena, frame_probe): SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let arena = arena.into_inner();
        let frame_probe = frame_probe.into_inner();
        let (Some(bind_group), Some(allocation)) = (&arena.transparent_bind_group, allocation)
        else {
            return RenderCommandResult::Skip;
        };
        let identity = FrameAllocationIdentity {
            entity: item.entity(),
            key: allocation.key,
            generation: allocation.generation,
        };
        if !frame_probe.accepts(item.entity(), identity) {
            return RenderCommandResult::Skip;
        }
        let Some(draw) = transparent_model_direct_draw_command(allocation) else {
            return RenderCommandResult::Skip;
        };
        pass.set_bind_group(0, bind_group, &[view_offset.offset]);
        // The transparent pipeline alternates with liquid draws, which bind this same buffer.
        pass.set_index_buffer(arena.index_buffer.slice(..), IndexFormat::Uint32);
        pass.draw_indexed(
            draw.first_index..draw.first_index + draw.index_count,
            draw.base_vertex,
            draw.first_instance..draw.first_instance + draw.instance_count,
        );
        frame_probe.record_direct_streams(item.entity(), identity, ChunkStreamMask::MODEL);
        RenderCommandResult::Success
    }
}

pub(in crate::chunk) struct DrawPackedChunksIndirect;

pub(in crate::chunk) struct DrawPackedModelsIndirect;

pub(in crate::chunk) fn indirect_batch_draw_args(
    batches: &ChunkIndirectBatches,
    item_entity: Entity,
) -> Option<(u64, u32)> {
    let batch = batches.0.get(&item_entity)?;
    (batch.command_count != 0).then_some((batch.indirect_offset, batch.command_count))
}

impl<P: PhaseItem> RenderCommand<P> for DrawPackedChunksIndirect {
    type Param = (
        SRes<ChunkGpuArena>,
        SRes<ChunkIndirectBatches>,
        SRes<ActiveFrameProbe>,
        SRes<ActiveVisibilityFrameProbe>,
    );
    type ViewQuery = OpaqueChunkViewQuery;
    type ItemQuery = ();

    fn render<'w>(
        item: &P,
        (view_entity, view_offset): ROQueryItem<'w, '_, Self::ViewQuery>,
        _item_query: Option<ROQueryItem<'w, '_, Self::ItemQuery>>,
        (arena, batches, frame_probe, visibility_probe): SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let arena = arena.into_inner();
        let batches = batches.into_inner();
        let frame_probe = frame_probe.into_inner();
        let Some((indirect_offset, command_count)) =
            indirect_batch_draw_args(batches, item.entity())
        else {
            return RenderCommandResult::Skip;
        };
        let Some(bind_group) = &arena.bind_group else {
            return RenderCommandResult::Skip;
        };
        pass.set_bind_group(0, bind_group, &[view_offset.offset]);
        pass.set_index_buffer(arena.index_buffer.slice(..), IndexFormat::Uint32);
        pass.set_vertex_buffer(0, arena.indirect_offset_buffer.slice(..));
        pass.multi_draw_indexed_indirect(&arena.indirect_buffer, indirect_offset, command_count);
        if let Some(batch) = batches.0.get(&item.entity()) {
            frame_probe.record_mdi_draws(batch.drawn_allocations.iter().copied());
            record_visibility_mdi_submissions(
                visibility_probe.into_inner(),
                view_entity,
                batch
                    .drawn_allocations
                    .iter()
                    .map(|(_, identity)| identity.key),
            );
        }
        RenderCommandResult::Success
    }
}

impl<P: PhaseItem> RenderCommand<P> for DrawPackedModelsIndirect {
    type Param = (
        SRes<ChunkGpuArena>,
        SRes<ChunkModelIndirectBatches>,
        SRes<ActiveFrameProbe>,
        SRes<ActiveVisibilityFrameProbe>,
    );
    type ViewQuery = OpaqueChunkViewQuery;
    type ItemQuery = ();

    fn render<'w>(
        item: &P,
        (view_entity, view_offset): ROQueryItem<'w, '_, Self::ViewQuery>,
        _item_query: Option<ROQueryItem<'w, '_, Self::ItemQuery>>,
        (arena, batches, frame_probe, visibility_probe): SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let arena = arena.into_inner();
        let batches = batches.into_inner();
        let frame_probe = frame_probe.into_inner();
        let Some(batch) = batches.0.get(&item.entity()) else {
            return RenderCommandResult::Skip;
        };
        let (indirect_offset, command_count) = (batch.indirect_offset, batch.command_count);
        if command_count == 0 {
            return RenderCommandResult::Skip;
        }
        let Some(bind_group) = &arena.bind_group else {
            return RenderCommandResult::Skip;
        };
        pass.set_bind_group(0, bind_group, &[view_offset.offset]);
        pass.set_index_buffer(arena.model_index_buffer.slice(..), IndexFormat::Uint32);
        pass.set_vertex_buffer(0, arena.indirect_offset_buffer.slice(..));
        pass.multi_draw_indexed_indirect(&arena.indirect_buffer, indirect_offset, command_count);
        frame_probe.record_mdi_streams(
            batch.drawn_allocations.iter().copied(),
            ChunkStreamMask::MODEL,
        );
        record_visibility_mdi_submissions(
            visibility_probe.into_inner(),
            view_entity,
            batch
                .drawn_allocations
                .iter()
                .map(|(_, identity)| identity.key),
        );
        RenderCommandResult::Success
    }
}

pub(in crate::chunk) struct DrawDepthLiquidsIndirect;

impl<P: PhaseItem> RenderCommand<P> for DrawDepthLiquidsIndirect {
    type Param = (
        SRes<ChunkGpuArena>,
        SRes<ChunkDepthLiquidIndirectBatches>,
        SRes<ActiveFrameProbe>,
        SRes<ActiveVisibilityFrameProbe>,
    );
    type ViewQuery = OpaqueChunkViewQuery;
    type ItemQuery = ();

    fn render<'w>(
        item: &P,
        (view_entity, view_offset): ROQueryItem<'w, '_, Self::ViewQuery>,
        _item_query: Option<ROQueryItem<'w, '_, Self::ItemQuery>>,
        (arena, batches, frame_probe, visibility_probe): SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let arena = arena.into_inner();
        let batches = batches.into_inner();
        let frame_probe = frame_probe.into_inner();
        let Some(batch) = batches.0.get(&item.entity()) else {
            return RenderCommandResult::Skip;
        };
        if batch.command_count == 0 {
            return RenderCommandResult::Skip;
        }
        let Some(bind_group) = &arena.bind_group else {
            return RenderCommandResult::Skip;
        };
        pass.set_bind_group(0, bind_group, &[view_offset.offset]);
        pass.set_index_buffer(arena.index_buffer.slice(..), IndexFormat::Uint32);
        pass.set_vertex_buffer(0, arena.indirect_offset_buffer.slice(..));
        pass.multi_draw_indexed_indirect(
            &arena.indirect_buffer,
            batch.indirect_offset,
            batch.command_count,
        );
        frame_probe.record_mdi_streams(
            batch.drawn_allocations.iter().copied(),
            ChunkStreamMask::LIQUID,
        );
        record_visibility_mdi_submissions(
            visibility_probe.into_inner(),
            view_entity,
            batch
                .drawn_allocations
                .iter()
                .map(|(_, identity)| identity.key),
        );
        RenderCommandResult::Success
    }
}

//! Retained CPU-built and GPU-culled indirect terrain that fits the stock opaque pass.
use super::*;
use bevy::render::render_phase::BinnedRenderPhase;

#[derive(Clone, PartialEq)]
pub(crate) struct Terrain {
    pub(crate) group: wgpu::BindGroup,
    pub(crate) light: wgpu::BindGroup,
    pub(crate) indices: wgpu::Buffer,
    pub(crate) offsets: wgpu::Buffer,
    pub(crate) args: wgpu::Buffer,
    pub(crate) draws: Vec<Draw>,
    pub(crate) counts: Option<wgpu::Buffer>,
    pub(crate) model_indices: wgpu::Buffer,
    pub(in crate::chunk) uniforms:
        Option<[gpu_cull::model::CullViewUniform; gpu_cull::model::PHASE_COUNT]>,
    rebuilt: u64,
}

#[derive(Clone, PartialEq)]
pub(crate) struct Draw {
    pub(crate) pipeline: wgpu::RenderPipeline,
    pub(crate) offset: u64,
    pub(crate) count: u32,
    pub(crate) count_offset: Option<u64>,
    pub(crate) late: bool,
    pub(crate) model: bool,
}

/// Empty bounds can omit terrain only when the bins contain no unrelated draws.
pub(crate) fn empty_streams<T: PartialEq>(
    counts: &[u32],
    mut functions: impl Iterator<Item = T>,
    known: &[T],
) -> Option<bool> {
    if counts.iter().any(|&count| count != 0) {
        return Some(false);
    }
    functions.all(|id| known.contains(&id)).then_some(true)
}

/// Interleave phase-owned draws with early terrain in the binned phase's render order.
pub(crate) fn terrain(
    world: &World,
    entity: Entity,
    phase: &BinnedRenderPhase<Opaque3d>,
    capture: &mut crate::fast_replay::draws::Capture,
) -> Option<Option<Terrain>> {
    if !phase.multidrawable_meshes.is_empty()
        || !phase.batchable_meshes.is_empty()
        || !phase.unbatchable_meshes.is_empty()
        || world.get_resource::<ActiveFrameProbe>()?.is_active()
        || world
            .get_resource::<VisibilityDiagnosticsInput>()
            .is_some_and(|input| input.enabled() || input.startup_probe_enabled())
    {
        return None;
    }
    if gpu_cull::late_depth(world, entity) {
        return gpu_cull::replay(world, entity, phase, capture, || {
            bindings(world, phase.non_mesh_items.len())
        });
    }
    let mut terrain = None;
    let functions = world.get_resource::<DrawFunctions<Opaque3d>>()?.read();
    let solid = functions.get_id::<solid::DrawSolidChunkIndirectCommands>();
    let cutout = functions.get_id::<DrawChunkIndirectCommands>();
    let model = functions.get_id::<DrawModelIndirectCommands>();
    let liquid = functions.get_id::<DrawDepthLiquidIndirectCommands>();
    let cache = world.get_resource::<PipelineCache>()?;

    for ((key, _), items) in &phase.non_mesh_items {
        for entity in items.entities.values() {
            let batch = if Some(key.draw_function) == solid {
                &world
                    .get_resource::<solid::ChunkSolidIndirectBatches>()?
                    .0
                    .get(entity)?
                    .cubes
            } else if Some(key.draw_function) == cutout {
                world
                    .get_resource::<ChunkIndirectBatches>()?
                    .0
                    .get(entity)?
            } else if Some(key.draw_function) == model {
                world
                    .get_resource::<ChunkModelIndirectBatches>()?
                    .0
                    .get(entity)?
            } else if Some(key.draw_function) == liquid {
                world
                    .get_resource::<ChunkDepthLiquidIndirectBatches>()?
                    .0
                    .get(entity)?
            } else {
                let early = terrain.as_ref().map_or(0, |t: &Terrain| t.draws.len());
                capture.opaque(key, *entity, early, &functions)?;
                continue;
            };
            if batch.stale {
                return None;
            }
            if batch.command_count != 0 {
                if terrain.is_none() {
                    terrain = Some(bindings(world, phase.non_mesh_items.len())?);
                }
                terrain.as_mut()?.draws.push(Draw {
                    pipeline: (**cache.get_render_pipeline(key.pipeline)?).clone(),
                    offset: batch.indirect_offset,
                    count: batch.command_count,
                    count_offset: None,
                    late: false,
                    model: Some(key.draw_function) == model,
                });
            }
        }
    }
    Some(terrain)
}

/// Water's whole-snapshot command is indexed directly, even on indirect-capable adapters.
pub(crate) fn transparent(
    out: &mut crate::fast_replay::draws::Capture,
    item: &Transparent3d,
    functions: &bevy::render::render_phase::DrawFunctionsInternal<Transparent3d>,
) -> Option<()> {
    let world = out.world;
    if world.get_resource::<ActiveFrameProbe>()?.is_active() {
        return None;
    }
    let arena = world.get_resource::<ChunkGpuArena>()?;
    let id = Some(item.draw_function);
    use crate::chunk::transparent::mixed::{DrawMixedTerrainCommands, MixedTerrainRuntime};
    if id == functions.get_id::<DrawMixedTerrainCommands>() {
        return world
            .get_resource::<MixedTerrainRuntime>()?
            .capture(out, item, arena);
    }
    let allocation = || world.get::<GpuChunkAllocation>(item.entity());
    let slots = arena.transparent_slot_refs;
    let args = if id == functions.get_id::<DrawTransparentModelCommands>() {
        transparent_model_direct_draw_command(allocation()?)?
    } else {
        let runtime = world.get_resource::<TransparentSortRuntime>()?;
        let snapshot = runtime.state.committed();
        if id == functions.get_id::<DrawTransparentLiquidDirectCommands>() {
            direct_water_draw(allocation()?, &item.extra_index, snapshot, slots)?
        } else if runtime.view_entity != Some(item.entity()) {
            return None;
        } else if id == functions.get_id::<DrawTransparentLiquidIndirectCommands>() {
            transparent_indirect_args(snapshot?, slots)?
        } else if id == functions.get_id::<DrawTransparentLiquidCommands>() {
            let PhaseItemExtraIndex::IndirectParametersIndex { range, .. } = &item.extra_index
            else {
                return None;
            };
            let a = transparent_draw_range_args(snapshot?.buffer_slot(), slots, range.clone())?;
            DrawIndexedIndirectArgs {
                index_count: a.index_count,
                instance_count: a.instance_count,
                first_index: a.first_index,
                base_vertex: a.base_vertex,
                first_instance: a.first_instance,
            }
        } else {
            return None;
        }
    };
    if args.instance_count == 0 {
        return None;
    }
    let draw = out.push(
        out.cache.get_render_pipeline(item.pipeline)?,
        &[arena.transparent_bind_group.as_ref()?, out.light?],
        args.first_index..args.first_index + args.index_count,
        args.first_instance..args.first_instance + args.instance_count,
    );
    let indices = (*arena.index_buffer).clone();
    draw.index = Some((indices, IndexFormat::Uint32, 0, args.base_vertex));
    Some(())
}

/// Retain GPU bindings only for a frame with terrain commands.
fn bindings(world: &World, capacity: usize) -> Option<Terrain> {
    let arena = world.get_resource::<ChunkGpuArena>()?;
    Some(Terrain {
        group: (**arena.bind_group.as_ref()?).clone(),
        light: (*world
            .get_resource::<crate::lighting::LightmapGpu>()?
            .bind_group)
            .clone(),
        indices: (*arena.index_buffer).clone(),
        offsets: (*arena.indirect_offset_buffer).clone(),
        args: (*arena.indirect_buffer).clone(),
        draws: Vec::with_capacity(capacity),
        counts: None,
        uniforms: None,
        model_indices: (*arena.model_index_buffer).clone(),
        rebuilt: world
            .get_resource::<batches::RetainedTerrainBatches>()?
            .stats
            .batches_rebuilt,
    })
}

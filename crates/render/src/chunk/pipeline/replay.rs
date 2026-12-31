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

/// Accept only known solid and cutout MDI commands, in the binned phase's render order.
pub(crate) fn terrain(
    world: &World,
    entity: Entity,
    phase: &BinnedRenderPhase<Opaque3d>,
) -> Option<Terrain> {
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
    let arena = world.get_resource::<ChunkGpuArena>()?;
    let mut terrain = Terrain {
        group: (**arena.bind_group.as_ref()?).clone(),
        light: (*world
            .get_resource::<crate::lighting::LightmapGpu>()?
            .bind_group)
            .clone(),
        indices: (*arena.index_buffer).clone(),
        offsets: (*arena.indirect_offset_buffer).clone(),
        args: (*arena.indirect_buffer).clone(),
        draws: Vec::with_capacity(phase.non_mesh_items.len()),
        counts: None,
        uniforms: None,
        model_indices: (*arena.model_index_buffer).clone(),
        rebuilt: world
            .get_resource::<batches::RetainedTerrainBatches>()?
            .stats
            .batches_rebuilt,
    };
    if gpu_cull::late_depth(world, entity) {
        gpu_cull::replay(world, entity, phase, &mut terrain)?;
        return (!terrain.draws.is_empty()).then_some(terrain);
    }
    let functions = world.get_resource::<DrawFunctions<Opaque3d>>()?.read();
    let solid = functions.get_id::<solid::DrawSolidChunkIndirectCommands>();
    let cutout = functions.get_id::<DrawChunkIndirectCommands>();
    let cache = world.get_resource::<PipelineCache>()?;

    let draws = &mut terrain.draws;
    for ((key, _), items) in &phase.non_mesh_items {
        let pipeline = cache.get_render_pipeline(key.pipeline)?;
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
            } else {
                return None;
            };
            if batch.stale {
                return None;
            }
            if batch.command_count != 0 {
                draws.push(Draw {
                    pipeline: (**pipeline).clone(),
                    offset: batch.indirect_offset,
                    count: batch.command_count,
                    count_offset: None,
                    late: false,
                    model: false,
                });
            }
        }
    }
    if draws.is_empty() {
        return None;
    }
    Some(terrain)
}

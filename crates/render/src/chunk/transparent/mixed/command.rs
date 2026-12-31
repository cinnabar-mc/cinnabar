use super::plan::MixedStream;
use super::*;
use crate::chunk::transparent::liquid::transparent_frame_draws_for_range;
use render_scene::TransparentSortMetrics;

pub(in crate::chunk) type DrawMixedTerrainCommands = crate::gpu_timing::GpuDrawSpan<
    { render_scene::RuntimeStage::GpuTerrainTransparent as usize },
    (crate::lighting::SetWorldLightmap, DrawMixedTerrain),
>;

pub(in crate::chunk) struct DrawMixedTerrain;

impl RenderCommand<Transparent3d> for DrawMixedTerrain {
    type Param = (
        SRes<ChunkGpuArena>,
        SRes<PipelineCache>,
        SRes<MixedTerrainRuntime>,
        SRes<TransparentSortRuntime>,
        SRes<TransparentModelSortRuntime>,
        SRes<TransparentSortMetrics>,
        SRes<ActiveFrameProbe>,
    );
    type ViewQuery = OpaqueChunkViewQuery;
    type ItemQuery = Read<GpuChunkAllocation>;

    fn render<'w>(
        item: &Transparent3d,
        (view_entity, view_offset): ROQueryItem<'w, '_, Self::ViewQuery>,
        allocation: Option<ROQueryItem<'w, '_, Self::ItemQuery>>,
        (arena, pipelines, mixed, water, models, metrics, frame_probe): SystemParamItem<
            'w,
            '_,
            Self::Param,
        >,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let (arena, pipelines, mixed, water, models, frame_probe) = (
            arena.into_inner(),
            pipelines.into_inner(),
            mixed.into_inner(),
            water.into_inner(),
            models.into_inner(),
            frame_probe.into_inner(),
        );
        let (Some(allocation), Some(snapshot), Some(bind_group)) = (
            allocation,
            water.state.committed(),
            &arena.transparent_bind_group,
        ) else {
            return RenderCommandResult::Skip;
        };
        let Some(draw) = mixed.validated(item, view_entity, allocation, water, models) else {
            return RenderCommandResult::Skip;
        };
        let frame_identity = FrameAllocationIdentity {
            entity: item.entity(),
            key: allocation.key,
            generation: allocation.generation,
        };
        if !frame_probe.accepts(item.entity(), frame_identity) {
            return RenderCommandResult::Skip;
        }
        let Some((pipeline, instances)) = draw.pipeline(pipelines, item) else {
            return RenderCommandResult::Skip;
        };
        pass.set_render_pipeline(pipeline);
        pass.set_bind_group(0, bind_group, &[view_offset.offset]);
        pass.set_index_buffer(arena.index_buffer.slice(..), IndexFormat::Uint32);
        if draw
            .emit(arena, allocation, instances, |indices, base, instances| {
                pass.draw_indexed(indices, base, instances);
            })
            .is_none()
        {
            return RenderCommandResult::Skip;
        }
        frame_probe.record_direct_streams(item.entity(), frame_identity, ChunkStreamMask::MODEL);
        frame_probe.record_transparent_draw(snapshot.generation(), || {
            transparent_frame_draws_for_range(snapshot, arena, draw.water_range.clone())
        });
        record_encoded_transparent_generation(metrics.into_inner(), snapshot.generation());
        RenderCommandResult::Success
    }
}

impl MixedTerrainRuntime {
    /// Reject stale frame indices, allocations and sort revisions before resolving either stream.
    fn validated(
        &self,
        item: &Transparent3d,
        view_entity: Entity,
        allocation: &GpuChunkAllocation,
        water: &TransparentSortRuntime,
        models: &TransparentModelSortRuntime,
    ) -> Option<&MixedTerrainDraw> {
        let PhaseItemExtraIndex::IndirectParametersIndex { range, .. } = &item.extra_index else {
            return None;
        };
        if range.end.checked_sub(range.start) != Some(1) {
            return None;
        }
        let draw = self.frame.get(range.start as usize)?;
        let snapshot = water.state.committed()?;
        let identity = &draw.plan.identity;
        if draw.view_entity != view_entity
            || water.view_entity != Some(view_entity)
            || identity.model.entity != item.entity()
            || identity.water.metadata_index != allocation.metadata_index
            || identity.model.generation != allocation.generation
            || identity.model.key != allocation.key
            || allocation.model_range.as_ref() != Some(&identity.model.model_range)
            || allocation.transparent_model_draw_range.as_ref() != Some(&identity.model.draw_range)
            || snapshot.generation() != draw.water_generation
            || snapshot.buffer_slot() != draw.water_slot
            || snapshot.key.asset_identity != identity.asset_identity
            || snapshot.key.tint_identity != identity.tint_identity
            || allocation.tint_identity != identity.tint_identity
            || models
                .draw_orders
                .get(&identity.model)
                .is_none_or(|order| order.revision != identity.model_revision)
        {
            return None;
        }
        Some(draw)
    }

    #[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
    /// Snapshot the already uploaded batch or the exact interleaved fallback sequence.
    pub(in crate::chunk) fn capture(
        &self,
        out: &mut crate::fast_replay::draws::Capture,
        item: &Transparent3d,
        arena: &ChunkGpuArena,
    ) -> Option<()> {
        let world = out.world;
        let allocation = world.get::<GpuChunkAllocation>(item.entity())?;
        let draw = self.validated(
            item,
            out.entity,
            allocation,
            world.get_resource()?,
            world.get_resource()?,
        )?;
        let (pipeline, instances) = draw.pipeline(out.cache, item)?;
        let groups: [&wgpu::BindGroup; 2] = [arena.transparent_bind_group.as_ref()?, out.light?];
        draw.emit(arena, allocation, instances, |indices, base, instances| {
            let raw = out.push(pipeline, &groups, indices, instances);
            raw.index = Some(((*arena.index_buffer).clone(), IndexFormat::Uint32, 0, base));
        })
    }
}

impl MixedTerrainDraw {
    /// The ordinary terrain pipeline covers the interval before the batch variant is ready.
    fn pipeline<'a>(
        &self,
        pipelines: &'a PipelineCache,
        item: &Transparent3d,
    ) -> Option<(&'a RenderPipeline, Option<Range<u32>>)> {
        if let Some((id, range)) = &self.batch
            && let Some(pipeline) = pipelines.get_render_pipeline(*id)
        {
            return Some((pipeline, Some(range.clone())));
        }
        Some((pipelines.get_render_pipeline(item.pipeline)?, None))
    }

    /// Emit in face order without allocating an intermediate draw list.
    fn emit(
        &self,
        arena: &ChunkGpuArena,
        allocation: &GpuChunkAllocation,
        instances: Option<Range<u32>>,
        mut draw_indexed: impl FnMut(Range<u32>, i32, Range<u32>),
    ) -> Option<()> {
        let model_args = transparent_model_direct_draw_command(allocation)?;
        if let Some(instances) = instances {
            draw_indexed(0..STATIC_QUAD_INDICES.len() as u32, 0, instances);
        } else {
            for segment in &self.plan.segments {
                match segment.stream {
                    MixedStream::Model => {
                        draw_indexed(
                            model_args.first_index..model_args.first_index + model_args.index_count,
                            model_args.base_vertex,
                            model_args.first_instance + segment.range.start
                                ..model_args.first_instance + segment.range.end,
                        );
                    }
                    MixedStream::Water => {
                        let start = self.water_range.start;
                        let args = transparent_draw_range_args(
                            self.water_slot,
                            arena.transparent_slot_refs,
                            start + segment.range.start..start + segment.range.end,
                        )?;
                        draw_indexed(
                            args.first_index..args.first_index + args.index_count,
                            args.base_vertex,
                            args.first_instance..args.first_instance + args.instance_count,
                        );
                    }
                }
            }
        }
        Some(())
    }
}

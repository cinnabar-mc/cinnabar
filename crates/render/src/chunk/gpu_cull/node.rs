//! Scheduled early and late culling followed by compacted terrain draws.

use bevy::{
    camera::{MainPassResolutionOverride, Viewport},
    core_pipeline::{Core3d, Core3dSystems},
    render::{
        render_phase::{DrawFunctionId, TrackedRenderPass},
        render_resource::RenderPassDescriptor,
        renderer::RenderContext,
        view::ViewDepthStencilTexture,
    },
};

use super::{
    DirectOcclusion, GpuCull, GpuCullFrame, GpuCullSubmission,
    model::{CullPhase, CullStream, STREAM_COUNT, args_region, count_index, region_draws},
};
use crate::chunk::*;
use crate::gpu_timing::{SectionSpan, compute_pass_timestamps, within_span};
use render_scene::RuntimeStage;

/// A prepared late pass samples and then extends opaque depth.
pub(crate) fn late_depth(world: &World, view: Entity) -> bool {
    world
        .get_resource::<GpuCull>()
        .is_some_and(|cull| cull.prepared_view == Some(view))
}

/// Direct occlusion retains terrain depth for its visibility capture.
pub(crate) fn direct_depth(world: &World, view: Entity) -> bool {
    world
        .get_resource::<DirectOcclusion>()
        .is_some_and(|cull| cull.solid_order(view).is_some() || cull.occluder_order(view).is_some())
}

/// Draws one stream's compacted args for one phase of the GPU-culled view.
pub(in crate::chunk) struct DrawGpuCulled<const STREAM: usize, const LATE: bool>;

pub(in crate::chunk) type DrawGpuCulledCommands<const STREAM: usize, const LATE: bool> = (
    SetItemPipeline,
    crate::lighting::SetWorldLightmap,
    DrawGpuCulled<STREAM, LATE>,
);

impl<P: PhaseItem, const STREAM: usize, const LATE: bool> RenderCommand<P>
    for DrawGpuCulled<STREAM, LATE>
{
    type Param = (
        SRes<ChunkGpuArena>,
        Option<SRes<GpuCull>>,
        Option<SRes<crate::gpu_timing::GpuTimestamps>>,
    );
    type ViewQuery = OpaqueChunkViewQuery;
    type ItemQuery = ();

    fn render<'w>(
        _item: &P,
        (view_entity, view_offset): ROQueryItem<'w, '_, Self::ViewQuery>,
        _item_query: Option<ROQueryItem<'w, '_, Self::ItemQuery>>,
        (arena, cull, timestamps): SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let arena = arena.into_inner();
        let Some(draws) = cull
            .map(|cull| cull.into_inner())
            .and_then(|cull| cull.prepared_draws(view_entity))
        else {
            return RenderCommandResult::Skip;
        };
        let Some(bind_group) = &arena.bind_group else {
            return RenderCommandResult::Skip;
        };
        let stream = CullStream::ALL[STREAM];
        let phase = if LATE {
            CullPhase::Late
        } else {
            CullPhase::Early
        };
        let max_draw_count = culled_max_draw_count(draws.draw_bounds, draws.capacity, stream);
        if max_draw_count == 0 {
            return RenderCommandResult::Skip;
        }
        let indices = match stream {
            CullStream::Model => &arena.model_index_buffer,
            _ => &arena.index_buffer,
        };
        // Only early draws belong to the opaque pass. Late draws have their own pass timer.
        let timestamps = if LATE {
            None
        } else {
            timestamps.map(|timestamps| timestamps.into_inner())
        };
        crate::gpu_timing::time_draw(
            timestamps,
            pipeline::opaque::STREAM_STAGES[STREAM],
            pass,
            move |pass| {
                pass.set_bind_group(0, bind_group, &[view_offset.offset]);
                pass.set_index_buffer(indices.slice(..), IndexFormat::Uint32);
                pass.set_vertex_buffer(0, draws.offsets.slice(..));
                let args_offset = u64::from(args_region(draws.capacity, phase, stream)) * 4;
                match draws.submission {
                    GpuCullSubmission::Count => pass.multi_draw_indexed_indirect_count(
                        draws.args,
                        args_offset,
                        draws.counts,
                        u64::from(count_index(phase, stream)) * 4,
                        max_draw_count,
                    ),
                    GpuCullSubmission::Fixed => {
                        pass.multi_draw_indexed_indirect(draws.args, args_offset, max_draw_count);
                    }
                }
            },
        );
        RenderCommandResult::Success
    }
}

/// Commands one culled stream draw may read: the table's ceiling, never past its args region.
pub(super) fn culled_max_draw_count(
    draw_bounds: [u32; STREAM_COUNT],
    capacity: u32,
    stream: CullStream,
) -> u32 {
    draw_bounds[stream as usize].min(region_draws(capacity, stream))
}

pub(in crate::chunk) fn install_commands(render_app: &mut SubApp) {
    render_app
        .add_render_command::<Opaque3d, DrawGpuCulledCommands<0, false>>()
        .add_render_command::<Opaque3d, DrawGpuCulledCommands<1, false>>()
        .add_render_command::<Opaque3d, DrawGpuCulledCommands<2, false>>()
        .add_render_command::<Opaque3d, DrawGpuCulledCommands<3, false>>()
        .add_render_command::<Opaque3d, DrawGpuCulledCommands<0, true>>()
        .add_render_command::<Opaque3d, DrawGpuCulledCommands<1, true>>()
        .add_render_command::<Opaque3d, DrawGpuCulledCommands<2, true>>()
        .add_render_command::<Opaque3d, DrawGpuCulledCommands<3, true>>();
}

/// Draw function ids for every stream of one phase, in [`CullStream::ALL`] order.
pub(in crate::chunk) fn draw_function_ids(
    functions: &bevy::render::render_phase::DrawFunctionsInternal<Opaque3d>,
    late: bool,
) -> [DrawFunctionId; 4] {
    if late {
        [
            functions.id::<DrawGpuCulledCommands<0, true>>(),
            functions.id::<DrawGpuCulledCommands<1, true>>(),
            functions.id::<DrawGpuCulledCommands<2, true>>(),
            functions.id::<DrawGpuCulledCommands<3, true>>(),
        ]
    } else {
        [
            functions.id::<DrawGpuCulledCommands<0, false>>(),
            functions.id::<DrawGpuCulledCommands<1, false>>(),
            functions.id::<DrawGpuCulledCommands<2, false>>(),
            functions.id::<DrawGpuCulledCommands<3, false>>(),
        ]
    }
}

#[derive(Debug, Hash, PartialEq, Eq, Clone, SystemSet)]
pub(in crate::chunk) struct GpuCullEarlyLabel;

#[derive(Debug, Hash, PartialEq, Eq, Clone, SystemSet)]
pub(crate) struct GpuCullLateLabel;

pub(crate) fn install_graph(world: &mut World) {
    if world.contains_resource::<CullPassesInstalled>() {
        return;
    }
    let installed = world
        .try_schedule_scope(Core3d, |_, schedule| {
            schedule.add_systems(
                (
                    crate::gpu_timing::profiled(early_cull, None, "GpuCullEarlyLabel")
                        .in_set(GpuCullEarlyLabel)
                        .before(crate::scene_target::ScenePass::Opaque),
                    crate::gpu_timing::profiled(late_cull, None, "GpuCullLateLabel")
                        .in_set(GpuCullLateLabel)
                        .after(crate::scene_target::ScenePass::Opaque)
                        .before(crate::scene_target::ScenePass::Transparent),
                )
                    .in_set(Core3dSystems::MainPass),
            );
        })
        .is_ok();
    if installed {
        world.insert_resource(CullPassesInstalled);
    }
}

#[derive(Resource)]
struct CullPassesInstalled;

/// Culls terrain using visibility from the previous frame.
pub(crate) fn early_cull(
    world: &World,
    query: bevy::render::renderer::ViewQuery<()>,
    mut render_context: RenderContext,
) -> bevy::ecs::error::Result {
    let view_entity = query.entity();
    let render_context = &mut render_context;
    let Some(cull) = world.get_resource::<GpuCull>() else {
        return Ok(());
    };
    if cull.prepared_view != Some(view_entity) {
        return Ok(());
    }
    let Some(groups) = &cull.bind_groups else {
        return Ok(());
    };
    let encoder = render_context.command_encoder();
    cull.clear_before_cull(encoder);
    cull.kernels.encode_cull(
        encoder,
        &groups[0],
        cull.slot_count(),
        compute_pass_timestamps(world, RuntimeStage::GpuCullEarly),
    );
    Ok(())
}

type LateCullQuery = (
    &'static ExtractedCamera,
    &'static ViewTarget,
    &'static crate::scene_target::SceneTarget,
    &'static ViewDepthStencilTexture,
    Option<&'static MainPassResolutionOverride>,
);

/// Only a load followed by a store is a no-op when the pass emits no draws.
fn preserves_attachment<T>(ops: &wgpu::Operations<T>) -> bool {
    matches!(ops.load, wgpu::LoadOp::Load) && ops.store == wgpu::StoreOp::Store
}

/// Retests hidden terrain against the opaque depth and draws newly visible ranges.
pub(crate) fn late_cull(
    world: &World,
    query: bevy::render::renderer::ViewQuery<LateCullQuery>,
    mut render_context: RenderContext,
) -> bevy::ecs::error::Result {
    let view_entity = query.entity();
    let (camera, target, scene_target, depth, resolution_override) = query.into_inner();
    let render_context = &mut render_context;
    let Some(cull) = world.get_resource::<GpuCull>() else {
        return Ok(());
    };
    let frame = world.resource::<GpuCullFrame>();
    let (Some(groups), Some(view)) = (&cull.bind_groups, frame.view) else {
        return Ok(());
    };
    if cull.prepared_view != Some(view_entity) || view.entity != view_entity {
        return Ok(());
    }
    #[cfg(feature = "tracy")]
    if let Some(client) = tracy_client::Client::running() {
        use tracy_client::plot_name;
        let bounds = cull.table.draw_bounds();
        client.plot(plot_name!("cull slots"), f64::from(cull.slot_count()));
        client.plot(plot_name!("cull bound solid"), f64::from(bounds[0]));
        client.plot(plot_name!("cull bound cutout"), f64::from(bounds[1]));
        client.plot(plot_name!("cull bound model"), f64::from(bounds[2]));
        client.plot(plot_name!("cull bound liquid"), f64::from(bounds[3]));
    }
    let pyramid = cull.pyramid.as_ref();
    // Claim spans and attachment loads before recording the late commands.
    let spans = [
        pyramid.and_then(|_| SectionSpan::claim(world, "late cull hi-z pyramid")),
        SectionSpan::claim(world, "late cull dispatch"),
        SectionSpan::claim(world, "late cull draws"),
    ];
    let raster_depth = crate::scene_sampling::view_depth(depth);
    let (colour, depth) = scene_target.world_attachments(
        target,
        depth,
        false,
        crate::scene_target::WorldPass::LateCull,
    );
    let timestamps = crate::gpu_timing::render_pass_timestamps(
        world,
        if cfg!(target_os = "macos") {
            RuntimeStage::GpuTerrainOpaque
        } else {
            RuntimeStage::GpuTerrainLate
        },
    );
    // `None` keeps the full target; `Some(None)` is a camera viewport outside the attachment,
    // which still builds the pyramid and culls but draws nothing.
    let viewport =
        Viewport::from_viewport_and_override(camera.viewport.as_ref(), resolution_override).map(
            |viewport| {
                crate::render_bounds::viewport(
                    &viewport,
                    crate::render_bounds::extent(scene_target.color_view(false)),
                )
            },
        );
    let device = world.resource::<RenderDevice>();
    let encoder = render_context.command_encoder();
    if let Some(raster) = &cull.raster {
        raster.encode(
            encoder,
            raster_depth,
            cull.slot_count(),
            cull.raster_viewport,
            (
                compute_pass_timestamps(world, RuntimeStage::GpuCullRaster),
                crate::gpu_timing::render_pass_timestamps(world, RuntimeStage::GpuCullRaster),
            ),
        );
    }
    let hiz_time = pyramid.and_then(|_| compute_pass_timestamps(world, RuntimeStage::GpuCullHiz));
    let late_time = compute_pass_timestamps(world, RuntimeStage::GpuCullLate);
    if let Some(prepared) = pyramid
        && hiz_time.is_none()
        && late_time.is_none()
        && spans[0].is_none()
        && spans[1].is_none()
    {
        // A dispatch boundary orders mip writes before sampling. Separate passes are
        // only needed when recording independent timing intervals.
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("terrain hi-z and late cull"),
            timestamp_writes: None,
        });
        cull.kernels
            .dispatch_pyramid(&mut pass, &prepared.pyramid, &prepared.bindings);
        cull.kernels
            .dispatch_cull(&mut pass, &groups[1], cull.slot_count());
    } else {
        if let Some(prepared) = pyramid {
            within_span(spans[0].as_ref(), encoder, |encoder| {
                cull.kernels.encode_pyramid(
                    encoder,
                    &prepared.pyramid,
                    &prepared.bindings,
                    hiz_time,
                );
            });
        }
        within_span(spans[1].as_ref(), encoder, |encoder| {
            cull.kernels
                .encode_cull(encoder, &groups[1], cull.slot_count(), late_time);
        });
    }
    #[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
    crate::fast_replay::native::late_drawn(world);
    cull.encode_feedback(
        encoder,
        world.resource::<super::feedback::GpuCullFeedback>(),
    );
    let bounds = cull.table.draw_bounds();
    if (matches!(viewport, Some(None)) || bounds == [0; STREAM_COUNT])
        && colour.resolve_target.is_none()
        && preserves_attachment(&colour.ops)
        && depth.depth_ops.as_ref().is_none_or(preserves_attachment)
        && depth.stencil_ops.as_ref().is_none_or(preserves_attachment)
        && timestamps.is_none()
        && spans[2].is_none()
    {
        return Ok(());
    }
    within_span(spans[2].as_ref(), encoder, |encoder| {
        let pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("terrain late cull pass"),
            color_attachments: &[Some(colour)],
            depth_stencil_attachment: Some(depth),
            timestamp_writes: timestamps,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        let mut pass = TrackedRenderPass::new(device, pass);
        match &viewport {
            Some(Some(viewport)) => pass.set_camera_viewport(viewport),
            Some(None) => return,
            None => {}
        }
        let draw_functions = world.resource::<DrawFunctions<Opaque3d>>();
        let mut draw_functions = draw_functions.write();
        draw_functions.prepare(world);
        for ((draw_function, pipeline), bound) in
            view.late_draws.into_iter().zip(view.pipelines).zip(bounds)
        {
            if bound == 0 {
                continue;
            }
            let item = <Opaque3d as bevy::render::render_phase::BinnedPhaseItem>::new(
                Opaque3dBatchSetKey {
                    draw_function,
                    pipeline,
                    material_bind_group_index: None,
                    lightmap_slab: None,
                    slabs: default(),
                },
                Opaque3dBinKey {
                    asset_id: AssetId::<Mesh>::default().untyped(),
                },
                (view_entity, view.main),
                0..1,
                PhaseItemExtraIndex::None,
            );
            let Some(draw) = draw_functions.get_mut(draw_function) else {
                continue;
            };
            if let Err(error) = draw.draw(world, &mut pass, view_entity, &item) {
                bevy::log::error!("late terrain cull draw failed: {error:?}");
            }
        }
    });
    Ok(())
}

#[cfg(test)]
#[test]
fn empty_late_draws_must_keep_clears_and_discards() {
    let mut ops = wgpu::Operations {
        load: wgpu::LoadOp::Load,
        store: wgpu::StoreOp::Store,
    };
    assert!(preserves_attachment(&ops));
    ops.store = wgpu::StoreOp::Discard;
    assert!(!preserves_attachment(&ops));
    ops.store = wgpu::StoreOp::Store;
    ops.load = wgpu::LoadOp::Clear(0.0_f32);
    assert!(!preserves_attachment(&ops));
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
/// Snapshot both compacted regions in draw order, including the late draws outside the bins.
pub(in crate::chunk) fn replay(
    world: &World,
    entity: Entity,
    phase: &bevy::render::render_phase::BinnedRenderPhase<Opaque3d>,
    capture: &mut crate::fast_replay::draws::Capture,
    bindings: impl FnOnce() -> Option<pipeline::replay::Terrain>,
) -> Option<Option<pipeline::replay::Terrain>> {
    let cull = world.get_resource::<GpuCull>()?;
    if world
        .get_resource::<super::feedback::GpuCullFeedback>()?
        .recording()
    {
        return None;
    }
    let functions = world.get_resource::<DrawFunctions<Opaque3d>>()?.read();
    let ids = draw_function_ids(&functions, false);
    let bins = &phase.non_mesh_items;
    match pipeline::replay::empty_streams(
        &cull.table.draw_bounds(),
        bins.keys().map(|(key, _)| key.draw_function),
        &ids,
    ) {
        Some(false) => {}
        Some(true) => return Some(None),
        None => {
            for ((key, _), items) in bins {
                if !ids.contains(&key.draw_function) {
                    for &item in items.entities.values() {
                        capture.opaque(key, item, 0, &functions)?;
                    }
                }
            }
            return Some(None);
        }
    }
    let prepared = cull.prepared_draws(entity)?;
    let view = world.get_resource::<GpuCullFrame>()?.view?;
    if view.entity != entity || cull.raster_enabled || cull.bind_groups.is_none() {
        return None;
    }
    let cache = world.get_resource::<PipelineCache>()?;
    let mut terrain = bindings()?;
    let mut add = |phase, i: usize, id| -> Option<usize> {
        let stream = CullStream::ALL[i];
        let count = culled_max_draw_count(prepared.draw_bounds, prepared.capacity, stream);
        if count != 0 {
            terrain.draws.push(pipeline::replay::Draw {
                pipeline: (**cache.get_render_pipeline(id)?).clone(),
                offset: u64::from(args_region(prepared.capacity, phase, stream)) * 4,
                count,
                count_offset: (prepared.submission == GpuCullSubmission::Count)
                    .then(|| u64::from(count_index(phase, stream)) * 4),
                model: stream == CullStream::Model,
                late: phase == CullPhase::Late,
            });
        }
        Some(terrain.draws.len())
    };
    let mut early = 0;
    for ((key, _), items) in &phase.non_mesh_items {
        for &item in items.entities.values() {
            if let Some(i) = ids.iter().position(|id| *id == key.draw_function) {
                early = add(CullPhase::Early, i, key.pipeline)?;
            } else {
                capture.opaque(key, item, early, &functions)?;
            }
        }
    }
    for (i, id) in view.pipelines.into_iter().enumerate() {
        add(CullPhase::Late, i, id)?;
    }
    if terrain.draws.is_empty() {
        return Some(None);
    }
    let [early, late] = cull.uploaded_uniforms;
    terrain.uniforms = Some([early?, late?]);
    terrain.args = (**prepared.args).clone();
    terrain.offsets = (**prepared.offsets).clone();
    terrain.counts =
        (prepared.submission == GpuCullSubmission::Count).then(|| (**prepared.counts).clone());
    Some(Some(terrain))
}

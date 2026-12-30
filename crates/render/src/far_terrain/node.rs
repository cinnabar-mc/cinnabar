use std::ops::Range;

use bevy::{
    prelude::World,
    render::{
        camera::ExtractedCamera,
        render_resource::{PipelineCache, RenderPassDescriptor},
        renderer::RenderContext,
        view::{ViewDepthStencilTexture, ViewTarget, ViewUniformOffset},
    },
};

use super::gpu::{FarBatch, FarDraw, FarTerrainView};
use crate::scene_target::{SceneTarget, WorldPass};

/// A nonempty far view can open both solid and translucent depth passes.
pub(crate) fn reads_depth(world: &World, view: bevy::prelude::Entity) -> bool {
    world
        .get::<FarTerrainView>(view)
        .is_some_and(|state| !state.is_empty())
}

type FarTerrainQuery = (
    &'static ExtractedCamera,
    &'static ViewTarget,
    &'static SceneTarget,
    &'static ViewDepthStencilTexture,
    &'static ViewUniformOffset,
    &'static FarTerrainView,
);

/// One instanced draw per visible tile, settled tiles first so their early depth hides what
/// fades behind them, then water, ice and glass over the finished solid terrain; no pass at all
/// for a layer with nothing visible. `AFTER_PACK` is the pass over a shader pack's finished
/// frame, which replaces the ordinary one on cameras whose world the pack draws.
pub(crate) fn far_terrain<const AFTER_PACK: bool>(
    world: &World,
    query: bevy::render::renderer::ViewQuery<FarTerrainQuery>,
    mut context: RenderContext,
) -> bevy::ecs::error::Result {
    if !crate::shaderpack::native_pass_enabled(world, query.entity(), AFTER_PACK) {
        return Ok(());
    }
    let (camera, target, scene, depth, offset, state) = query.into_inner();
    let pipelines = world.resource::<PipelineCache>();
    let (Some((_, bind_group)), Some(_), Some(lightmap)) = (
        state.bind_group.as_ref(),
        pipelines.get_render_pipeline(state.steady.pipeline),
        world.get_resource::<crate::lighting::LightmapGpu>(),
    ) else {
        return Ok(());
    };
    if state.is_empty()
        || world
            .get_resource::<render_scene::PanoramaScene>()
            .is_some_and(|panorama| !panorama.game_visible())
    {
        return Ok(());
    }
    type Quads = fn(&FarDraw) -> &Range<u32>;
    let mut draw = |label, gamma, last, batches: &[&FarBatch], quads: Quads| {
        let mut batches = batches
            .iter()
            .filter(|batch| !batch.draws.is_empty())
            .filter_map(|batch| {
                let pipeline = pipelines.get_render_pipeline(batch.pipeline)?;
                Some((pipeline, &batch.draws))
            })
            .peekable();
        if batches.peek().is_none() {
            return;
        }
        let stage = if last {
            WorldPass::Far
        } else {
            WorldPass::Intermediate
        };
        let (color, depth) = scene.world_attachments(target, depth, gamma, stage);
        let mut pass = context.begin_tracked_render_pass(RenderPassDescriptor {
            label: Some(label),
            color_attachments: &[Some(color)],
            depth_stencil_attachment: Some(depth),
            timestamp_writes: crate::gpu_timing::render_pass_timestamps(
                world,
                render_scene::RuntimeStage::GpuFarTerrain,
            ),
            occlusion_query_set: None,
            multiview_mask: None,
        });
        if let Some(viewport) = camera.viewport.as_ref() {
            let extent = crate::render_bounds::extent(scene.color_view(gamma));
            let Some(viewport) = crate::render_bounds::viewport(viewport, extent) else {
                return;
            };
            pass.set_camera_viewport(&viewport);
        }
        for (pipeline, draws) in batches {
            pass.set_render_pipeline(pipeline);
            pass.set_bind_group(0, bind_group, &[offset.offset]);
            pass.set_bind_group(1, &lightmap.bind_group, &[]);
            for draw in draws {
                let quads = quads(draw);
                let instance = (draw.slot << 1) | u32::from(draw.fading);
                pass.draw(quads.start * 6..quads.end * 6, instance..instance + 1);
            }
        }
    };
    draw(
        "far terrain",
        false,
        state.translucent.draws.is_empty(),
        &[&state.solid, &state.steady, &state.handoff],
        |draw| &draw.quads,
    );
    draw(
        "far terrain translucent",
        state.gamma,
        true,
        &[&state.translucent],
        |draw| &draw.translucent,
    );
    Ok(())
}

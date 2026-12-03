use bevy::{
    prelude::World,
    render::{
        camera::ExtractedCamera,
        render_resource::{PipelineCache, RenderPassDescriptor, StoreOp},
        renderer::RenderContext,
        view::{ViewDepthStencilTexture, ViewTarget, ViewUniformOffset},
    },
};

use super::gpu::{FarDraw, FarTerrainView};
use crate::scene_target::SceneTarget;
use std::ops::Range;

type FarTerrainQuery = (
    &'static ExtractedCamera,
    &'static ViewTarget,
    &'static SceneTarget,
    &'static ViewDepthStencilTexture,
    &'static ViewUniformOffset,
    &'static FarTerrainView,
);

/// One instanced draw per visible tile; no pass at all when nothing is visible.
pub(super) fn far_terrain(
    world: &World,
    query: bevy::render::renderer::ViewQuery<FarTerrainQuery>,
    mut context: RenderContext,
) -> bevy::ecs::error::Result {
    let (camera, target, scene, depth, offset, state) = query.into_inner();
    let (Some((_, bind_group)), Some(pipeline), Some(lightmap)) = (
        state.bind_group.as_ref(),
        world
            .resource::<PipelineCache>()
            .get_render_pipeline(state.pipeline),
        world.get_resource::<crate::lighting::LightmapGpu>(),
    ) else {
        return Ok(());
    };
    if state.visible.is_empty()
        || world
            .get_resource::<render_scene::PanoramaScene>()
            .is_some_and(|panorama| !panorama.game_visible())
    {
        return Ok(());
    }
    let mut pass = context.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("far terrain"),
        color_attachments: &[Some(scene.color_attachment(target, false))],
        depth_stencil_attachment: Some(depth.get_attachment(StoreOp::Store)),
        timestamp_writes: crate::gpu_timing::render_pass_timestamps(
            world,
            render_scene::RuntimeStage::GpuFarTerrain,
        ),
        occlusion_query_set: None,
        multiview_mask: None,
    });
    if let Some(viewport) = camera.viewport.as_ref() {
        let extent = crate::render_bounds::extent(scene.color_view(false));
        let Some(viewport) = crate::render_bounds::viewport(viewport, extent) else {
            return Ok(());
        };
        pass.set_camera_viewport(&viewport);
    }
    pass.set_render_pipeline(pipeline);
    pass.set_bind_group(0, bind_group, &[offset.offset]);
    pass.set_bind_group(1, &lightmap.bind_group, &[]);
    // Indirect draws are not universal across Metal, proprietary Adreno Vulkan, and legacy Intel
    // DX12 drivers, and `far_vertex` reads per-tile records via `@builtin(instance_index)`, so the
    // CPU merges only consecutive visible ranges that share a slot.
    for (slot, quads) in merged_draws(&state.visible) {
        pass.draw(quads.start * 6..quads.end * 6, slot..slot + 1);
    }
    Ok(())
}

/// Merges consecutive visible draws that share a tile slot and touch in the quad buffer.
fn merged_draws(visible: &[FarDraw]) -> impl Iterator<Item = (u32, Range<u32>)> + '_ {
    let mut index = 0;
    std::iter::from_fn(move || {
        let first = visible.get(index)?;
        let slot = first.slot;
        let mut quads = first.quads.clone();
        index += 1;
        while let Some(next) = visible.get(index) {
            if next.slot != slot || next.quads.start != quads.end {
                break;
            }
            quads.end = next.quads.end;
            index += 1;
        }
        Some((slot, quads))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::{camera::primitives::Aabb, math::Vec3};

    fn draw(slot: u32, quads: Range<u32>) -> FarDraw {
        FarDraw {
            slot,
            quads,
            bounds: Aabb::from_min_max(Vec3::ZERO, Vec3::ONE),
        }
    }

    #[test]
    fn merged_draws_coalesce_only_contiguous_same_slot_ranges() {
        let visible = [
            draw(2, 0..4),
            draw(2, 4..9),
            draw(2, 12..15),
            draw(3, 15..20),
            draw(4, 20..24),
        ];
        let merged: Vec<_> = merged_draws(&visible).collect();
        assert_eq!(merged, [(2, 0..9), (2, 12..15), (3, 15..20), (4, 20..24)]);
    }
}

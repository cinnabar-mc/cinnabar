use super::*;

type EntityShadowQuery = (
    &'static ExtractedCamera,
    &'static ViewTarget,
    &'static SceneTarget,
    &'static ViewUniformOffset,
    &'static EntityShadowView,
);

/// Multiplies the covered scene samples once for every visible shadow volume.
pub(crate) fn entity_shadows(
    world: &World,
    query: bevy::render::renderer::ViewQuery<EntityShadowQuery>,
    mut context: RenderContext,
) -> bevy::ecs::error::Result {
    let entity = query.entity();
    let (camera, target, scene, offset, state) = query.into_inner();
    let context = &mut context;
    let gpu = world.resource::<EntityShadowGpu>();
    let Some(batch) = gpu.views.get(&entity) else {
        return Ok(());
    };
    let (Some([x0, y0, x1, y1]), Some((_, bind_group)), Some(pipeline)) = (
        batch.rect,
        state.bind_group.as_ref(),
        world
            .resource::<PipelineCache>()
            .get_render_pipeline(state.pipeline),
    ) else {
        return Ok(());
    };
    if world
        .get_resource::<render_scene::PanoramaScene>()
        .is_some_and(|panorama| !panorama.game_visible())
    {
        return Ok(());
    }
    let extent = crate::render_bounds::extent(scene.color_view(false));
    let Some(rect) = crate::render_bounds::scissor(
        render_model::UiScissor::new(x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0)),
        extent,
    ) else {
        return Ok(());
    };
    let colour = scene.color_attachment(target, true);
    let viewport = camera
        .viewport
        .as_ref()
        .map(|v| crate::render_bounds::viewport(v, extent));
    if matches!(viewport, Some(None)) && matches!(colour.ops.load, LoadOp::Load) {
        return Ok(());
    }
    let mut pass = context.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("entity shadows"),
        color_attachments: &[Some(colour)],
        depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
            view: &state.stencil_view,
            depth_ops: None,
            stencil_ops: Some(Operations {
                load: LoadOp::Clear(0),
                store: StoreOp::Discard,
            }),
        }),
        timestamp_writes: crate::gpu_timing::render_pass_timestamps(
            world,
            render_scene::RuntimeStage::GpuShadows,
        ),
        occlusion_query_set: None,
        multiview_mask: None,
    });
    if let Some(viewport) = viewport {
        let Some(viewport) = viewport else {
            return Ok(());
        };
        pass.set_camera_viewport(&viewport);
    }
    pass.set_scissor_rect(rect.x, rect.y, rect.width, rect.height);
    pass.set_render_pipeline(pipeline);
    pass.set_stencil_reference(1);
    pass.set_bind_group(0, bind_group, &[offset.offset]);
    pass.set_vertex_buffer(0, gpu.mesh.slice(..));
    pass.set_index_buffer(
        gpu.indices.slice(..),
        bevy::render::render_resource::IndexFormat::Uint16,
    );
    pass.draw_indexed(
        0..SHADOW_VOLUME_INDICES as u32,
        0,
        0..batch.uploaded.len() as u32,
    );

    Ok(())
}

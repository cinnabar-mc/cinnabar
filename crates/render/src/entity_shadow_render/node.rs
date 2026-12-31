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
    let extent = crate::render_bounds::extent(scene.color_view(false));
    let Some(rect) = shadow_rect(world, [x0, y0, x1, y1], extent) else {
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

    #[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
    crate::fast_replay::native::shadow_drawn(world, entity);
    Ok(())
}

/// Clip caster coverage identically for tracked rendering and replay.
pub(crate) fn shadow_rect(
    world: &World,
    [x0, y0, x1, y1]: [u32; 4],
    extent: [u32; 2],
) -> Option<render_model::UiScissor> {
    if world
        .get_resource::<render_scene::PanoramaScene>()
        .is_some_and(|p| !p.game_visible())
    {
        return None;
    }
    crate::render_bounds::scissor(
        render_model::UiScissor::new(x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0)),
        extent,
    )
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
#[derive(PartialEq)]
pub(crate) struct ReplayShadow {
    uploads: u64,
    pub(crate) pipeline: wgpu::RenderPipeline,
    pub(crate) layout: wgpu::PipelineLayout,
    pub(crate) bind_group: wgpu::BindGroup,
    pub(crate) offset: u32,
    pub(crate) mesh: wgpu::Buffer,
    pub(crate) indices: wgpu::Buffer,
    pub(crate) index_count: u32,
    pub(crate) instances: u32,
    pub(crate) stencil: wgpu::TextureView,
    pub(crate) scissor: render_model::UiScissor,
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
/// Retain the exact depth binding, caster range and overlap stencil consumed by the node.
pub(crate) fn replay(
    world: &World,
    entity: Entity,
    layout: impl FnOnce(&wgpu::RenderPipeline) -> wgpu::PipelineLayout,
) -> Option<ReplayShadow> {
    if world.get::<ExtractedCamera>(entity)?.viewport.is_some() {
        return None;
    }
    let gpu = world.get_resource::<EntityShadowGpu>()?;
    let batch = gpu.views.get(&entity)?;
    let state = world.get::<EntityShadowView>(entity)?;
    let (key, group) = state.bind_group.as_ref()?;
    let depth = world.get::<ViewDepthStencilTexture>(entity)?;
    if key.depth != crate::scene_sampling::view_depth(depth).id()
        || key.instances != batch.instances.id()
        || key.view_uniforms
            != world
                .get_resource::<ViewUniforms>()?
                .uniforms
                .buffer()?
                .id()
        || batch.uploaded.is_empty()
    {
        return None;
    }
    let pipeline = world
        .get_resource::<PipelineCache>()?
        .get_render_pipeline(state.pipeline)?;
    let extent = crate::render_bounds::extent(world.get::<SceneTarget>(entity)?.color_view(false));
    Some(ReplayShadow {
        uploads: gpu.uploads,
        scissor: shadow_rect(world, batch.rect?, extent)?,
        layout: layout(pipeline),
        pipeline: (**pipeline).clone(),
        bind_group: (**group).clone(),
        offset: world.get::<ViewUniformOffset>(entity)?.offset,
        mesh: (*gpu.mesh).clone(),
        indices: (*gpu.indices).clone(),
        index_count: SHADOW_VOLUME_INDICES as u32,
        instances: batch.uploaded.len() as u32,
        stencil: (*state.stencil_view).clone(),
    })
}

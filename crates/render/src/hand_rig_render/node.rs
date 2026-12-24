use super::HandRigGpu;
use crate::actor_render::hand_layers::{HandLayerView, HandLayers};
use bevy::{
    prelude::*,
    render::{
        camera::ExtractedCamera,
        render_resource::{PipelineCache, RenderPassDepthStencilAttachment, RenderPassDescriptor},
        renderer::RenderContext,
        view::{ViewTarget, ViewUniformOffset},
    },
};

type HandRigViewQuery = (
    &'static ViewTarget,
    &'static crate::scene_target::SceneTarget,
    &'static Msaa,
    Has<render_scene::EnhancedRendering>,
    Has<render_scene::shaderpack::ShaderPackRendering>,
    Option<&'static ExtractedCamera>,
    Option<&'static ViewUniformOffset>,
);

/// Draws the first-person rig over the scene with its own depth attachment, except on
/// shader-pack cameras whose pack draws the hand itself, then the player's model layers.
pub(crate) fn hand_rig<const AFTER_PACK: bool>(
    world: &World,
    query: bevy::render::renderer::ViewQuery<HandRigViewQuery>,
    mut context: RenderContext,
    coverage: crate::shaderpack::native_actors::NativeActorCoverage,
) -> bevy::ecs::error::Result {
    let view_entity = query.entity();
    if !crate::shaderpack::native_pass_enabled(world, view_entity, AFTER_PACK) {
        return Ok(());
    }
    let (target, scene_target, msaa, enhanced, pack_view, camera, offset) = query.into_inner();
    let pack_hand = pack_view
        && coverage.hand(view_entity)
        && world
            .get_resource::<render_scene::shaderpack::ShaderPackDrawnCategories>()
            .is_some_and(|drawn| drawn.hand);
    let Some(gpu) = world.get_resource::<HandRigGpu>() else {
        return Ok(());
    };
    // The depth target must match the view it composites over; a stale size skips this frame.
    let extent = scene_target.texture.size();
    let Some(depth) = gpu.depth.as_ref().filter(|depth| {
        depth.size == [extent.width, extent.height]
            && depth.samples == scene_target.texture.sample_count()
            && depth.samples == msaa.samples()
    }) else {
        return Ok(());
    };
    let layers = world
        .get_resource::<HandLayers>()
        .filter(|layers| !layers.is_empty())
        .zip(camera.zip(offset));
    let drawn = !pack_hand
        && draw_rig(
            world,
            &mut context,
            (gpu, depth),
            (target, scene_target),
            (*msaa, enhanced),
            layers.is_some(),
        );
    if let Some((layers, (camera, offset))) = layers {
        layers.draw(
            world,
            &mut context,
            &HandLayerView {
                target,
                scene_target,
                msaa: *msaa,
                hdr: camera.hdr,
                enhanced,
                offset: offset.offset,
                depth: &depth.view,
            },
            drawn,
        );
        depth.cleared.record(false);
    }
    Ok(())
}

/// Draws the arms and held items; false when they are not ready. Layers drawn afterwards need
/// this pass's depth and an attachment that is still unresolved.
fn draw_rig(
    world: &World,
    context: &mut RenderContext,
    (gpu, depth): (&HandRigGpu, &super::gpu::HandRigDepth),
    (target, scene_target): (&ViewTarget, &crate::scene_target::SceneTarget),
    (msaa, enhanced): (Msaa, bool),
    layered: bool,
) -> bool {
    let (Some(cache), Some(lightmap), Some(binding)) = (
        world.get_resource::<PipelineCache>(),
        world.get_resource::<crate::lighting::LightmapGpu>(),
        &gpu.bind_group,
    ) else {
        return false;
    };
    let Some(pipeline) = gpu.pipeline.and_then(|id| cache.get_render_pipeline(id)) else {
        return false;
    };
    if gpu.maximum_vertex_count == 0 {
        return false;
    }
    let encoded = gpu.uniforms.as_ref().is_some_and(|(_, light)| {
        super::bindings::hand_uses_encoded_color(light, !scene_target.format().is_srgb())
    });
    let final_world_draw = !layered
        && !encoded
        && !(render_model::enhanced_rendering_enabled() && enhanced)
        && msaa.samples() > 1;
    // While the erase pipeline compiles, the attachment is cleared and discarded as before.
    let erase = gpu
        .erase_pipeline
        .filter(|_| !layered)
        .and_then(|id| cache.get_render_pipeline(id));
    let attachments = [Some(if final_world_draw {
        scene_target.final_attachment(target.main_texture_view())
    } else {
        scene_target.color_attachment(target, encoded)
    })];
    let mut pass = context.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("first-person animated rig"),
        color_attachments: &attachments,
        depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
            view: &depth.view,
            depth_ops: Some(depth.cleared.operations(erase.is_some() || layered)),
            stencil_ops: None,
        }),
        timestamp_writes: crate::gpu_timing::render_pass_timestamps(
            world,
            render_scene::RuntimeStage::GpuHand,
        ),
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_render_pipeline(pipeline);
    pass.set_bind_group(0, binding, &[]);
    pass.set_bind_group(1, &lightmap.bind_group, &[]);
    let vertices = 0..gpu.maximum_vertex_count;
    let instances = 0..gpu.instance_count.max(1);
    pass.draw(vertices.clone(), instances.clone());
    if let Some(erase) = erase {
        super::erase::erase_draw(
            &mut pass,
            erase,
            scene_target.texture.size(),
            vertices,
            instances,
        );
    }
    depth.cleared.record(erase.is_some());
    true
}

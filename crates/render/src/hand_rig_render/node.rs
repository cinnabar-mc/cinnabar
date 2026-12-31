use super::HandRigGpu;
use crate::actor_render::hand_layers::{HandLayerView, HandLayers};
use crate::actor_render::masks::hand;
use bevy::{
    prelude::*,
    render::{
        camera::ExtractedCamera,
        render_resource::{PipelineCache, RenderPassDepthStencilAttachment, RenderPassDescriptor},
        renderer::RenderContext,
        view::{ViewTarget, ViewUniformOffset},
    },
};

/// Matches the blend and foil selectors in the hand shader.
pub(super) fn opaque(instances: &[render_model::ActorGpuInstance]) -> bool {
    instances.iter().all(|instance| {
        instance.texture_layer & super::HAND_BLEND_LAYER_FLAG == 0
            && instance.material & assets::EntityRenderMaterialState::KIND_MASK
                != assets::EntityRenderMaterial::Glint as u32
            && instance.glint[5] == 0.0
    })
}

/// Only fully replacing draws can change the attachment colour space for a final resolve.
pub(crate) fn permits_direct(world: &World, samples: u32, format: wgpu::TextureFormat) -> bool {
    if world
        .get_resource::<HandLayers>()
        .is_some_and(|layers| !layers.is_empty())
    {
        return false;
    }
    let frame = world
        .get_resource::<render_scene::HandRigScene>()
        .and_then(|scene| scene.frame());
    if frame.is_some_and(|frame| !opaque(&frame.rig.instances)) {
        return false;
    }
    let Some(gpu) = world
        .get_resource::<HandRigGpu>()
        .filter(|gpu| gpu.maximum_vertex_count != 0)
    else {
        return true;
    };
    let Some(cache) = world.get_resource::<PipelineCache>() else {
        return false;
    };
    let ready = |id| cache.get_render_pipeline(id).is_some();
    let encoded = frame.is_some_and(|frame| {
        super::bindings::hand_uses_encoded_color(&frame.light, !format.has_srgb_suffix())
    });
    frame.is_some_and(|frame| gpu.publication == Some(frame.publication))
        && gpu.pair(samples, format, encoded).0.is_some_and(ready)
        && (samples == 1 || !encoded || gpu.pair(samples, format, false).0.is_some_and(ready))
}

type HandRigViewQuery = (
    &'static ViewTarget,
    &'static crate::scene_target::SceneTarget,
    &'static Msaa,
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
    let (target, scene_target, msaa, pack_view, camera, offset) = query.into_inner();
    // A pack never replaces a hand with model layers, whose depth test needs the native arm.
    if pack_view
        && coverage.hand(view_entity)
        && world
            .get_resource::<render_scene::shaderpack::ShaderPackDrawnCategories>()
            .is_some_and(|drawn| drawn.hand)
    {
        return Ok(());
    }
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
    let slot = hand::requested(world, view_entity);
    let mut capture = slot.map(|_| hand::Frame::default());
    let drawn = draw_rig(
        world,
        &mut context,
        (gpu, depth),
        (target, scene_target),
        *msaa,
        layers.is_some(),
        capture.as_mut(),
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
                offset: offset.offset,
                depth: &depth.view,
            },
            drawn,
            capture.as_mut(),
        );
        depth.cleared.record(false);
    }
    if let (Some(slot), Some(frame)) = (slot, capture)
        && frame.recorded()
    {
        let _ = slot.set(frame);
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
    msaa: Msaa,
    layered: bool,
    capture: Option<&mut hand::Frame>,
) -> bool {
    let (Some(cache), Some(lightmap), Some(binding)) = (
        world.get_resource::<PipelineCache>(),
        world.get_resource::<crate::lighting::LightmapGpu>(),
        &gpu.bind_group,
    ) else {
        return false;
    };
    let resolve_output = msaa == Msaa::Sample2 && scene_target.direct_output().is_some();
    let encoded = !resolve_output
        && gpu.uniforms.as_ref().is_some_and(|(_, light)| {
            super::bindings::hand_uses_encoded_color(
                light,
                !scene_target.format().has_srgb_suffix(),
            )
        });
    let (pipeline, erase) = gpu.pair(msaa.samples(), scene_target.format(), encoded);
    let Some((id, pipeline)) =
        pipeline.and_then(|id| cache.get_render_pipeline(id).map(|pipeline| (id, pipeline)))
    else {
        return false;
    };
    if gpu.maximum_vertex_count == 0 {
        return false;
    }
    let final_world_draw = !layered && !encoded && msaa.samples() > 1;
    // While the erase pipeline compiles, the attachment is cleared and discarded as before.
    let erase = erase
        .filter(|_| !layered)
        .and_then(|id| cache.get_render_pipeline(id));
    let attachments = [Some(if final_world_draw {
        scene_target.final_attachment(scene_target.resolve_destination(target))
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
    #[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
    crate::fast_replay::native::hand_drawn(world);
    if let Some(frame) = capture {
        frame.draw = Some(hand::Draw::Rig {
            pipeline: id,
            binding: binding.clone(),
            vertices: vertices.end,
            instances: instances.end,
        });
    }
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

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
#[derive(Clone, PartialEq)]
pub(crate) struct ReplayHand {
    pub(crate) pipeline: wgpu::RenderPipeline,
    pub(crate) group: wgpu::BindGroup,
    pub(crate) light: wgpu::BindGroup,
    pub(crate) depth: wgpu::TextureView,
    pub(crate) encoded: bool,
    pub(crate) vertices: u32,
    pub(crate) instances: u32,
    publication: u64,
    projection: [f32; 16],
    lighting: render_model::HandRigLight,
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
/// Only immutable opaque poses without model layers or flipbook writes can reuse their bindings.
pub(crate) fn replay(
    world: &World,
    scene: &crate::scene_target::SceneTarget,
) -> Option<Option<ReplayHand>> {
    if !permits_direct(world, 1, scene.format()) {
        return None;
    }
    let Some(frame) = world
        .get_resource::<render_scene::HandRigScene>()
        .and_then(|s| s.frame())
    else {
        return Some(None);
    };
    let gpu = world.get_resource::<HandRigGpu>()?;
    let depth = gpu.depth.as_ref()?;
    let extent = scene.texture.size();
    if gpu.maximum_vertex_count == 0
        || depth.samples != 1
        || depth.size != [extent.width, extent.height]
        || gpu.atlases.iter().flatten().any(|a| a.playback.is_some())
    {
        return None;
    }
    let (projection, light) = gpu.uniforms.as_ref()?;
    let encoded =
        super::bindings::hand_uses_encoded_color(light, !scene.format().has_srgb_suffix());
    let id = gpu.pair(1, scene.format(), encoded).0?;
    Some(Some(ReplayHand {
        pipeline: (**world
            .get_resource::<PipelineCache>()?
            .get_render_pipeline(id)?)
        .clone(),
        group: (**gpu.bind_group.as_ref()?).clone(),
        light: (*world
            .get_resource::<crate::lighting::LightmapGpu>()?
            .bind_group)
            .clone(),
        depth: (*depth.view).clone(),
        encoded,
        vertices: gpu.maximum_vertex_count,
        instances: gpu.instance_count.max(1),
        publication: frame.publication,
        projection: *projection,
        lighting: *light,
    }))
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
/// The native draw discards private depth instead of encoding the optional erase.
pub(crate) fn replayed(world: &World) {
    if let Some(depth) = world
        .get_resource::<HandRigGpu>()
        .and_then(|gpu| gpu.depth.as_ref())
    {
        depth.cleared.record(false);
    }
}

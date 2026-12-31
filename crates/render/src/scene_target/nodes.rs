use super::SceneTarget;
use bevy::render::diagnostic::RecordDiagnostics;
use bevy::{
    camera::{MainPassResolutionOverride, Viewport},
    core_pipeline::core_3d::{AlphaMask3d, Opaque3d},
    prelude::*,
    render::{
        camera::ExtractedCamera,
        render_phase::ViewBinnedRenderPhases,
        render_resource::{LoadOp, RenderPassDescriptor, StoreOp},
        renderer::RenderContext,
        view::{ExtractedView, ViewDepthStencilTexture, ViewTarget},
    },
};

type SceneOpaqueQuery = (
    &'static ExtractedCamera,
    &'static ExtractedView,
    &'static ViewTarget,
    Option<&'static SceneTarget>,
    &'static ViewDepthStencilTexture,
    Option<&'static MainPassResolutionOverride>,
    Option<&'static bevy::core_pipeline::skybox::SkyboxPipelineId>,
    Option<&'static bevy::core_pipeline::skybox::SkyboxBindGroup>,
    Option<&'static bevy::render::view::ViewUniformOffset>,
);

/// Draws opaque and cutout geometry and, when this pass hosts it, the sky (after the geometry
/// unless a pack skybox or an opaque actor needs it first), retaining the samples for later
/// world passes.
pub(crate) fn scene_opaque<const AFTER_PACK: bool>(
    world: &World,
    query: bevy::render::renderer::ViewQuery<SceneOpaqueQuery>,
    mut context: RenderContext,
) {
    let entity = query.entity();
    if super::unavailable(world, entity) {
        return;
    }
    let draw_native = crate::shaderpack::native_pass_enabled(world, entity, AFTER_PACK);
    if AFTER_PACK && !draw_native {
        return;
    }
    let (camera, view, target, scene, depth, resolution, sky_pipeline, sky_group, offset) =
        query.into_inner();
    use crate::atmosphere_render::sky_pass;
    let draws_sky =
        !AFTER_PACK && draw_native && sky_pass::host(world, entity) == sky_pass::SkyHost::Opaque;
    let phases = world
        .get_resource::<ViewBinnedRenderPhases<Opaque3d>>()
        .zip(world.get_resource::<ViewBinnedRenderPhases<AlphaMask3d>>())
        .and_then(|(opaque, cutout)| {
            opaque
                .get(&view.retained_view_entity)
                .zip(cutout.get(&view.retained_view_entity))
        });
    if phases.is_none() && !draws_sky {
        return;
    }
    let (color, depth) = scene.map_or_else(
        || {
            (
                target.get_color_attachment(),
                depth.get_attachment(StoreOp::Store),
            )
        },
        |scene| scene.world_attachments(target, depth, false, super::WorldPass::Opaque),
    );
    let viewport = Viewport::from_viewport_and_override(camera.viewport.as_ref(), resolution).map(
        |viewport| {
            crate::render_bounds::viewport(&viewport, crate::render_bounds::extent(color.view))
        },
    );
    let sky = scene.is_none() && (sky_pipeline.is_some() || sky_group.is_some());
    if draw_native
        && let Some((opaque, cutout)) = phases
        && crate::gpu_timing::draw_categories(
            world,
            &mut context,
            entity,
            opaque,
            cutout,
            sky,
            color.clone(),
            depth.clone(),
            viewport.clone(),
        )
    {
        return;
    }
    let sky_first = draws_sky && sky_pass::precedes_geometry(world);
    let mut color = color;
    let opaque_sky = draws_sky
        && scene.is_some()
        && super::clear::skips_clear(
            world,
            entity,
            &super::clear::OpaqueSkyPass {
                colour: &color.ops.load,
                depth: &depth
                    .depth_ops
                    .as_ref()
                    .map_or(LoadOp::Load, |ops| ops.load),
                full_target: viewport.is_none(),
                sky_first,
                phases,
            },
        );
    if let Some(scene) = scene {
        scene
            .skipped_clear
            .store(opaque_sky, std::sync::atomic::Ordering::Relaxed);
    }
    if opaque_sky {
        // SAFETY: `skips_clear` admitted this pass, so the stock sky with opaque alpha and the
        // queued geometry write every colour sample before anything reads or stores it.
        color.ops.load = LoadOp::DontCare(unsafe { wgpu::LoadOpDontCare::enabled() });
    }
    // Acquiring attachments can schedule a first-use clear or a final resolve even when
    // a pack replaced the native draws. Only load-and-store passes are disposable.
    if (!draw_native
        || matches!(viewport, Some(None))
        || (!sky && !draws_sky && phases.is_none_or(|(a, b)| a.is_empty() && b.is_empty())))
        && color.resolve_target.is_none()
        && matches!(color.ops.load, LoadOp::Load)
        && color.ops.store == StoreOp::Store
        && depth
            .depth_ops
            .as_ref()
            .is_none_or(|ops| matches!(ops.load, LoadOp::Load) && ops.store == StoreOp::Store)
        && depth
            .stencil_ops
            .as_ref()
            .is_none_or(|ops| matches!(ops.load, LoadOp::Load) && ops.store == StoreOp::Store)
    {
        return;
    }
    let diagnostics = context.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let colors = [Some(color)];
    let mut pass = context.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("main opaque and cutout scene"),
        color_attachments: &colors,
        depth_stencil_attachment: Some(depth),
        timestamp_writes: crate::gpu_timing::render_pass_timestamps(
            world,
            render_scene::RuntimeStage::GpuOpaque,
        ),
        occlusion_query_set: None,
        multiview_mask: None,
    });
    let span = diagnostics.pass_span(&mut pass, "main_opaque_pass_3d");
    if !draw_native {
        span.end(&mut pass);
        return;
    }
    match &viewport {
        Some(Some(viewport)) => pass.set_camera_viewport(viewport),
        Some(None) => {
            span.end(&mut pass);
            return;
        }
        None => {}
    }
    // Opaque and cutout draws write depth and replace colour on the samples they cover (portal
    // layers blend only over their own first layer), so a sky at the far plane drawn after them
    // shades only the pixels they leave uncovered. `precedes_geometry` keeps the sky first for
    // the pack skybox and for actors that break that assumption.
    if sky_first {
        sky_pass::draw_with_alpha(world, entity, &mut pass, opaque_sky);
    }
    let Some((opaque, cutout)) = phases else {
        if draws_sky && !sky_first {
            sky_pass::draw_with_alpha(world, entity, &mut pass, opaque_sky);
        }
        span.end(&mut pass);
        return;
    };
    if !opaque.is_empty()
        && let Err(error) = opaque.render(&mut pass, world, entity)
    {
        bevy::log::error!("Error rendering the opaque scene: {error:?}");
    }
    if !cutout.is_empty()
        && let Err(error) = cutout.render(&mut pass, world, entity)
    {
        bevy::log::error!("Error rendering the cutout scene: {error:?}");
    }
    if draws_sky && !sky_first {
        sky_pass::draw_with_alpha(world, entity, &mut pass, opaque_sky);
    }
    if scene.is_none()
        && let (Some(pipeline), Some(group), Some(offset)) = (sky_pipeline, sky_group, offset)
        && let Some(pipeline) = world
            .resource::<bevy::render::render_resource::PipelineCache>()
            .get_render_pipeline(pipeline.0)
    {
        pass.set_render_pipeline(pipeline);
        pass.set_bind_group(0, &group.0.0, &[offset.offset, group.0.1]);
        pass.draw(0..3, 0..1);
    }
    span.end(&mut pass);
}

type SceneFinishQuery = (&'static ViewTarget, &'static SceneTarget);

/// A direct single-sample draw already writes the output. A multisample draw can fold the
/// resolve into its colour attachment. Neither needs a finish pass or its timestamp pair.
pub(super) fn needs_finish(view: bevy::render::renderer::ViewQuery<Option<&SceneTarget>>) -> bool {
    view.into_inner().is_some_and(|scene| {
        !scene.resolved.load(std::sync::atomic::Ordering::Relaxed)
            && (scene.direct_output().is_none() || scene.texture.sample_count() != 1)
    })
}

/// Resolves the final scene samples before single-sample post-processing.
pub(crate) fn scene_finish(
    world: &World,
    query: bevy::render::renderer::ViewQuery<SceneFinishQuery>,
    mut context: RenderContext,
) -> bevy::ecs::error::Result {
    let view = query.entity();
    let (target, scene) = query.into_inner();
    let context = &mut context;
    let lazy = scene.texture.sample_count() == 2
        && scene.direct_output().is_none()
        && resolves_lazily(world, view);
    scene.finish_lazily(context, world, target, lazy);
    Ok(())
}

/// Whether `view`'s final resolve may wait for the first consumer of the resolved scene. Every
/// Cinnabar pass after [`super::ScenePass::Finish`] calls `scene_target::ensure_resolved` before
/// touching the main texture, and the UI output composite can resolve two samples itself through
/// [`super::resolve_lut`]. Stock Bevy passes cannot ask, so views that run one keep the eager
/// resolve: tonemapping and bloom only run for HDR cameras, and FXAA when enabled. Shader packs
/// and render scale keep it too.
pub(super) fn resolves_lazily(world: &World, view: Entity) -> bool {
    let format = world
        .get::<SceneTarget>(view)
        .map_or(render_scene::SCENE_COLOR_FORMAT, SceneTarget::format);
    world
        .get_resource::<super::resolve_lut::ResolveLut>()
        .and_then(|lut| lut.get(format))
        .is_some()
        && world
            .get::<crate::render_scale::RenderScaleOutput>(view)
            .is_none()
        && sdr_output(world, view)
}

/// The scene and the upscaler can share the SDR output when no colour transform follows.
pub(super) fn sdr_output(world: &World, view: Entity) -> bool {
    world.contains_resource::<crate::ui_render::composite::output::UiPresentInstalled>()
        && world
            .get::<ExtractedCamera>(view)
            .is_some_and(|camera| !camera.hdr)
        && !world
            .get::<bevy::anti_alias::fxaa::Fxaa>(view)
            .is_some_and(|fxaa| fxaa.enabled)
        && world
            .get::<render_scene::shaderpack::ShaderPackRendering>(view)
            .is_none()
}

//! The sky draws in the first pass that opens scene colour. The terrain and dedicated sky passes
//! draw it before geometry; the opaque pass draws it after its opaque geometry, so covered
//! pixels skip it, unless [`precedes_geometry`] requires it first.

use super::{AtmosphereGpu, AtmospherePipelineKey};
use bevy::prelude::IntoScheduleConfigs;
use bevy::{
    camera::{MainPassResolutionOverride, Viewport},
    core_pipeline::{Core3d, Core3dSystems},
    prelude::{Entity, Msaa, Resource, World},
    render::{
        camera::ExtractedCamera,
        render_phase::TrackedRenderPass,
        render_resource::{PipelineCache, RenderPassDescriptor, StoreOp},
        renderer::{RenderContext, ViewQuery},
        view::{ViewDepthStencilTexture, ViewTarget, ViewUniformOffset},
    },
};

#[derive(Resource)]
struct SkyPassInstalled;

/// Places the sky's own pass, when it needs one, after prepasses and before any terrain.
pub(super) fn install(world: &mut World) {
    if world.contains_resource::<SkyPassInstalled>() {
        return;
    }
    if world
        .try_schedule_scope(Core3d, |_, schedule| {
            schedule.add_systems(
                crate::gpu_timing::profiled(
                    atmosphere,
                    Some(render_scene::RuntimeStage::GpuSky),
                    "AtmospherePass",
                )
                .after(Core3dSystems::Prepass)
                .before(Core3dSystems::MainPass),
            );
        })
        .is_ok()
    {
        world.insert_resource(SkyPassInstalled);
    }
}

type AtmosphereQuery = (
    &'static ExtractedCamera,
    &'static ViewTarget,
    Option<&'static crate::scene_target::SceneTarget>,
    &'static ViewDepthStencilTexture,
    Option<&'static MainPassResolutionOverride>,
);

/// The render pass that draws a view's sky layers this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SkyHost {
    /// The sky opens its own pass, ahead of world geometry.
    Own,
    /// The direct terrain pass, which opens the scene colour before the opaque pass.
    Terrain,
    /// The ordinary opaque scene pass.
    Opaque,
}

/// Picks the first pass that opens `view`'s scene colour, so the sky draws there without
/// paying for a render pass of its own. Opaque-category GPU profiling splits the opaque pass
/// and keeps the sky's own timed pass.
pub(crate) fn host(world: &World, view: Entity) -> SkyHost {
    if crate::chunk::terrain_pass_draws_color(world, view) {
        SkyHost::Terrain
    } else if crate::scene_target::opaque_pass_installed(world)
        && !crate::gpu_timing::splits_opaque_pass(world)
    {
        SkyHost::Opaque
    } else {
        SkyHost::Own
    }
}

/// Whether the sky must be drawn before world geometry. The pack skybox tests a fragment depth
/// nearer than the far plane without writing it, so drawn later it would cover farther
/// geometry; opaque actors that skip depth or colour writes would also change under a later
/// sky. Otherwise every sky layer sits at the far plane and its depth test leaves pixels
/// covered by opaque geometry unshaded.
pub(crate) fn precedes_geometry(world: &World) -> bool {
    world
        .get_resource::<AtmosphereGpu>()
        .is_none_or(|gpu| gpu.skybox_active)
        || actor_first(world)
}

/// Actor materials that require a backdrop remain on the tracked path.
fn actor_first(world: &World) -> bool {
    world
        .get_resource::<crate::actor_render::ActorGpu>()
        .is_some_and(crate::actor_render::ActorGpu::opaque_draw_needs_sky_first)
}

/// Opens the sky's own pass only for views whose sky no scene pass hosts.
fn atmosphere(world: &World, query: ViewQuery<AtmosphereQuery>, mut context: RenderContext) {
    let view = query.entity();
    if host(world, view) != SkyHost::Own || !drawn(world, view) {
        return;
    }
    let (camera, target, scene, depth, resolution) = query.into_inner();
    let colour = scene.map_or_else(
        || target.get_color_attachment(),
        |scene| scene.color_attachment(target, false),
    );
    let extent = crate::render_bounds::extent(colour.view);
    let viewport = Viewport::from_viewport_and_override(camera.viewport.as_ref(), resolution)
        .map(|viewport| crate::render_bounds::viewport(&viewport, extent));
    let mut pass = context.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("sky before world geometry"),
        color_attachments: &[Some(colour)],
        depth_stencil_attachment: Some(depth.get_attachment(StoreOp::Store)),
        timestamp_writes: crate::gpu_timing::render_pass_timestamps(
            world,
            render_scene::RuntimeStage::GpuSky,
        ),
        occlusion_query_set: None,
        multiview_mask: None,
    });
    match viewport {
        Some(Some(viewport)) => pass.set_camera_viewport(&viewport),
        Some(None) => return,
        None => {}
    }
    draw(world, view, &mut pass);
}

/// Whether `view` shows a sky this frame: not while the panorama hides the game, nor under a
/// shader pack that draws the view's sky and world itself.
fn drawn(world: &World, view: Entity) -> bool {
    !crate::scene_target::unavailable(world, view)
        && !world
            .get_resource::<render_scene::PanoramaScene>()
            .is_some_and(|scene| !scene.game_visible())
        && !crate::shaderpack::plugin::draws_world(world, view)
}

/// Draws the stock sky, stars and finite pack cube into `pass`, which targets `view`'s scene
/// colour and depth with its viewport set. Callers draw it before world geometry, or after the
/// opaque phases when [`precedes_geometry`] allows.
pub(crate) fn draw<'w>(world: &'w World, view: Entity, pass: &mut TrackedRenderPass<'w>) {
    draw_layers(world, view, pass, false);
}

/// Like [`draw`]; with `opaque_alpha` the stock sky also writes its opaque alpha, so together
/// with geometry that replaces whole samples it defines every sample of the pass. Callers that
/// rely on that first check [`covers_with_opaque_alpha`].
pub(crate) fn draw_with_alpha<'w>(
    world: &'w World,
    view: Entity,
    pass: &mut TrackedRenderPass<'w>,
    opaque_alpha: bool,
) {
    draw_layers(world, view, pass, opaque_alpha);
}

/// Whether [`draw_with_alpha`] with opaque alpha would draw `view`'s full-screen stock sky this frame.
pub(crate) fn covers_with_opaque_alpha(world: &World, view: Entity) -> bool {
    stock(world, view, true).is_some()
}

/// The stock sky pipeline, its bind group and view offset, when `view` draws a sky now.
fn stock(
    world: &World,
    view: Entity,
    opaque_alpha: bool,
) -> Option<(
    &bevy::render::render_resource::RenderPipeline,
    &bevy::render::render_resource::BindGroup,
    u32,
    AtmospherePipelineKey,
)> {
    if !drawn(world, view) {
        return None;
    }
    let target = world.get::<ViewTarget>(view)?;
    let msaa = world.get::<Msaa>(view)?;
    let offset = world.get::<ViewUniformOffset>(view)?;
    let gpu = world.get_resource::<AtmosphereGpu>()?;
    let bind_group = gpu.bind_group.as_ref()?;
    let key = AtmospherePipelineKey {
        msaa: *msaa,
        format: target.main_texture_format(),
        stars: false,
        skybox: false,
        opaque_alpha,
    };
    let pipeline = gpu
        .pipelines
        .get(&key)
        .and_then(|id| world.resource::<PipelineCache>().get_render_pipeline(*id))?;
    Some((pipeline, bind_group, offset.offset, key))
}

/// The variants share a single view binding and dynamic offset.
#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
#[derive(PartialEq)]
pub(crate) struct ReplaySky<P> {
    pub(crate) stock: P,
    pub(crate) stars: Option<(P, u32)>,
    pub(crate) skybox: Option<P>,
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
impl<P> ReplaySky<P> {
    /// A finite skybox precedes early terrain. Otherwise sky fills holes before late terrain.
    pub(crate) fn before_phase(&self, late: bool) -> bool {
        self.skybox.is_some() != late
    }

    /// Emit the tracked vertex ranges in layer order.
    pub(crate) fn draws(&self) -> impl Iterator<Item = (&P, u32, u32)> {
        std::iter::once((&self.stock, 0, 3))
            .chain(self.stars.as_ref().map(|(pipeline, n)| (pipeline, 3, *n)))
            .chain(self.skybox.as_ref().map(|pipeline| (pipeline, 0, 3)))
    }
}

/// Resolve the last tracked alpha mode and require each active overlay to be ready.
#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
pub(crate) fn replay_sky(
    world: &World,
    view: Entity,
    opaque_alpha: bool,
) -> Result<(ReplaySky<wgpu::RenderPipeline>, &wgpu::BindGroup, u32), render_scene::RawHalMiss> {
    use render_scene::RawHalMiss as Miss;
    if actor_first(world) {
        return Err(Miss::SkyActorFirst);
    }
    let gpu = world
        .get_resource::<AtmosphereGpu>()
        .ok_or(Miss::SkyNotUploaded)?;
    let (frame, _) = gpu.uploaded.as_ref().ok_or(Miss::SkyNotUploaded)?;
    if !drawn(world, view) {
        return Err(Miss::SkyHidden);
    }
    if gpu.bind_group.is_none() || world.get::<ViewUniformOffset>(view).is_none() {
        return Err(Miss::SkyBindingMissing);
    }
    let (pipeline, group, offset, key) = stock(world, view, opaque_alpha)
        .or_else(|| stock(world, view, !opaque_alpha))
        .ok_or(Miss::SkyPipelineMissing)?;
    let mut layers = ReplaySky {
        stock: (**pipeline).clone(),
        stars: None,
        skybox: None,
    };
    let cache = world.resource::<PipelineCache>();
    for (stars, skybox) in sky_overlays(Some(frame), gpu.skybox_active) {
        let pipeline = overlay_pipeline(gpu, cache, key, stars, skybox).ok_or(if stars {
            Miss::SkyStarsMissing
        } else {
            Miss::SkyboxMissing
        })?;
        if stars {
            layers.stars = Some(((**pipeline).clone(), gpu.star_vertex_count));
        } else {
            layers.skybox = Some((**pipeline).clone());
        }
    }
    Ok((layers, group, offset))
}

/// Both paths select RGB-only overlay variants from the stock target key.
fn overlay_pipeline<'a>(
    gpu: &AtmosphereGpu,
    cache: &'a PipelineCache,
    key: AtmospherePipelineKey,
    stars: bool,
    skybox: bool,
) -> Option<&'a bevy::render::render_resource::RenderPipeline> {
    let key = AtmospherePipelineKey {
        stars,
        skybox,
        opaque_alpha: false,
        ..key
    };
    cache.get_render_pipeline(*gpu.pipelines.get(&key)?)
}

/// Draws the stock sky, then the stars and finite pack cube when they are ready.
fn draw_layers<'w>(
    world: &'w World,
    view: Entity,
    pass: &mut TrackedRenderPass<'w>,
    opaque_alpha: bool,
) {
    let Some((stock, bind_group, offset, key)) = stock(world, view, opaque_alpha) else {
        return;
    };
    let gpu = world.resource::<AtmosphereGpu>();
    let cache = world.resource::<PipelineCache>();
    pass.set_render_pipeline(stock);
    pass.set_bind_group(0, bind_group, &[offset]);
    pass.draw(0..3, 0..1);
    #[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
    crate::fast_replay::native::sky_drawn(world, view, stock, opaque_alpha);
    let frame = gpu.uploaded.as_ref().map(|(frame, _)| frame);
    for (stars, skybox) in sky_overlays(frame, gpu.skybox_active) {
        if let Some(pipeline) = overlay_pipeline(gpu, cache, key, stars, skybox) {
            pass.set_render_pipeline(pipeline);
            if stars {
                pass.draw(3..3 + gpu.star_vertex_count, 0..1);
            } else {
                pass.draw(0..3, 0..1);
            }
        }
    }
}

/// Omit the star mesh when the uploaded brightness discards every fragment.
fn sky_overlays(
    frame: Option<&render_scene::AtmosphereFrame>,
    skybox_active: bool,
) -> impl Iterator<Item = (bool, bool)> {
    let invisible = frame.is_some_and(|frame| frame.star_brightness() <= 0.0);
    (!invisible)
        .then_some((true, false))
        .into_iter()
        .chain(skybox_active.then_some((false, true)))
}

#[cfg(test)]
mod tests {
    use super::sky_overlays;
    use render_scene::AtmosphereFrame;

    #[test]
    fn daylight_skips_only_the_stars_and_night_keeps_draw_order() {
        let noon = AtmosphereFrame::from_bedrock_time(6_000.0, 0.0, 0.0);
        let night = AtmosphereFrame::from_bedrock_time(18_000.0, 0.0, 0.0);
        assert!(sky_overlays(Some(&noon), false).next().is_none());
        assert!(sky_overlays(Some(&noon), true).eq([(false, true)]));
        assert!(sky_overlays(Some(&night), false).eq([(true, false)]));
        assert!(sky_overlays(Some(&night), true).eq([(true, false), (false, true)]));
        assert!(sky_overlays(None, false).eq([(true, false)]));
    }
}

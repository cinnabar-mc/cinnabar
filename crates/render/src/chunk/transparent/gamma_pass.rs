//! Ordinary world transparency blends encoded colour while retaining sorted draw order.

#[cfg(test)]
mod encoding_tests;
#[cfg(test)]
mod tests;

use crate::chunk::*;
use crate::scene_target::{SceneTarget, WorldPass};
use bevy::{
    camera::{MainPassResolutionOverride, Viewport},
    core_pipeline::Core3d,
    render::{
        render_phase::DrawFunctionId, render_resource::RenderPassDescriptor,
        renderer::RenderContext, view::ViewDepthStencilTexture,
    },
};

/// Encoded blending applies to ordinary LDR views at every sample count.
pub(crate) fn admitted(hdr: bool, _msaa: Msaa) -> bool {
    !hdr
}

/// Shares the main colour attachment with opaque geometry and later hand passes.
pub(in crate::chunk) fn install(app: &mut App) {
    crate::scene_target::install(app);
    crate::transparent_phase::install(app.sub_app_mut(RenderApp));
}

/// Preserves graph dependencies while selecting the blend colour space per sorted range.
pub(crate) fn install_graph(world: &mut World) {
    crate::scene_target::install_graph(world);
    if world.contains_resource::<TransparentInstalled>() {
        return;
    }
    let installed = world
        .try_schedule_scope(Core3d, |world, schedule| {
            schedule
                .remove_systems_in_set(
                    bevy::core_pipeline::core_3d::main_transparent_pass_3d,
                    world,
                    bevy::ecs::schedule::ScheduleCleanupPolicy::RemoveSystemsOnly,
                )
                .expect("replace the stock transparent pass");
            schedule.add_systems(
                crate::gpu_timing::profiled(
                    gamma_transparent::<false, false>,
                    Some(render_scene::RuntimeStage::GpuTransparent),
                    "MainTransparentPass",
                )
                .in_set(crate::scene_target::ScenePass::Transparent),
            );
        })
        .is_ok();
    if installed {
        world.insert_resource(TransparentInstalled);
    }
}

#[derive(Resource)]
pub(crate) struct TransparentInstalled;

type GammaView = (
    &'static ExtractedCamera,
    &'static ExtractedView,
    &'static ViewTarget,
    &'static ViewDepthStencilTexture,
    Option<&'static MainPassResolutionOverride>,
    &'static Msaa,
    &'static SceneTarget,
    Option<&'static bevy::anti_alias::smaa::Smaa>,
    Option<&'static render_scene::shaderpack::ShaderPackRendering>,
);

type GammaTransparentQuery = GammaView;

/// Draw commands are registered during plugin setup and retain their IDs for the render world.
pub(crate) struct NativeDraws {
    encoded: [Option<DrawFunctionId>; 8],
    retained: Option<DrawFunctionId>,
    nametag: Option<DrawFunctionId>,
}

impl NativeDraws {
    /// Native material shaders already encode their output for the UNORM view.
    pub(crate) fn encoded(&self, draw: DrawFunctionId) -> bool {
        self.retained == Some(draw) || self.encoded.contains(&Some(draw))
    }
}

/// Keeps sorted transparency in its native blend colour space.
pub(crate) fn gamma_transparent<const NAMETAGS_ONLY: bool, const AFTER_PACK: bool>(
    world: &World,
    query: bevy::render::renderer::ViewQuery<GammaTransparentQuery>,
    mut render_context: RenderContext,
    mut commands: Local<Option<NativeDraws>>,
) -> bevy::ecs::error::Result {
    let view_entity = query.entity();
    if !crate::shaderpack::native_pass_enabled(world, view_entity, AFTER_PACK) {
        return Ok(());
    }
    let (camera, view, target, depth, resolution, msaa, scene, smaa, pack) = query.into_inner();
    let overlay = pack.is_some();
    let render_context = &mut render_context;
    let blur = crate::motion_blur::applies(world, view_entity);
    if NAMETAGS_ONLY && (!blur || overlay) {
        return Ok(());
    }
    let Some(phases) = world.get_resource::<ViewSortedRenderPhases<Transparent3d>>() else {
        return Ok(());
    };
    let Some(phase) = phases.get(&view.retained_view_entity) else {
        return Ok(());
    };
    if phase.items.is_empty() {
        return Ok(());
    }
    // A deferred-only pass cannot draw without a registered nametag command.
    let filtered = blur || smaa.is_some() || overlay;
    let draws = if admitted(camera.hdr, *msaa) {
        Some(&*commands.get_or_insert_with(|| native_draws(world)))
    } else {
        None
    };
    let nametag = match (filtered, draws) {
        (false, _) => None,
        (true, Some(draws)) => draws.nametag,
        (true, None) => crate::nametag_render::draw_function(world),
    };
    if NAMETAGS_ONLY && nametag.is_none() {
        return Ok(());
    }
    let nametags_only = NAMETAGS_ONLY;
    // Each drawn range of equal colour space, in sorted order.
    let ranges = move || {
        contiguous_ranges(phase.items.values(), move |item| {
            (
                draws.is_some_and(|draws| draws.encoded(item.draw_function())),
                crate::nametag_render::deferred_by_world_filter(
                    filtered,
                    nametag,
                    item.draw_function(),
                ),
            )
        })
        .filter(move |(_, (_, deferred))| *deferred == nametags_only)
        .map(|(range, (gamma, _))| (range, gamma))
    };
    #[cfg(feature = "tracy")]
    if !nametags_only && let Some(client) = tracy_client::Client::running() {
        use tracy_client::plot_name;
        let mut counts = [0_usize; 3];
        let mut previous = None;
        for (range, gamma) in ranges() {
            counts[usize::from(gamma)] += range.len();
            counts[2] += usize::from(previous != Some(gamma));
            previous = Some(gamma);
        }
        let switches = phase
            .items
            .values()
            .zip(phase.items.values().skip(1))
            .filter(|(left, right)| left.pipeline != right.pipeline)
            .count();
        client.plot(plot_name!("transparent linear items"), counts[0] as f64);
        client.plot(plot_name!("transparent gamma items"), counts[1] as f64);
        client.plot(plot_name!("transparent passes"), counts[2] as f64);
        client.plot(plot_name!("transparent pipeline switches"), switches as f64);
    }
    let mut ranges = ranges().peekable();
    if ranges.peek().is_none() {
        return Ok(());
    }
    // `None` keeps the full target; `Some(None)` is a camera viewport outside the attachment.
    let viewport = Viewport::from_viewport_and_override(camera.viewport.as_ref(), resolution).map(
        |viewport| {
            crate::render_bounds::viewport(
                &viewport,
                crate::render_bounds::extent(scene.color_view(false)),
            )
        },
    );
    // Phase encoding holds the shared draw-functions lock, so worker ranges cannot draw
    // concurrently. Keep their ordered colour-space passes in one encoder without a worker wait.
    while let Some((range, gamma)) = ranges.peek() {
        let gamma = *gamma;
        let stage = if range.end == phase.items.len() {
            WorldPass::Transparent
        } else {
            WorldPass::Intermediate
        };
        let (color, depth) = scene.world_attachments(target, depth, gamma, stage);
        let attachments = [Some(color)];
        let mut pass = render_context.begin_tracked_render_pass(RenderPassDescriptor {
            label: Some("sorted ordinary transparent colour-space range"),
            color_attachments: &attachments,
            depth_stencil_attachment: Some(depth),
            timestamp_writes: crate::gpu_timing::render_pass_timestamps(
                world,
                render_scene::RuntimeStage::GpuTransparent,
            ),
            occlusion_query_set: None,
            multiview_mask: None,
        });
        let draw = match &viewport {
            Some(Some(viewport)) => {
                pass.set_camera_viewport(viewport);
                true
            }
            Some(None) => false,
            None => true,
        };
        // Even an empty viewport begins one pass so the target's first use still clears it.
        if !draw {
            break;
        }
        // Deferred names leave gaps in the phase, but do not change this pass's attachments.
        while let Some((range, _)) = ranges.next_if(|(_, next_gamma)| *next_gamma == gamma) {
            if let Err(error) = phase.render_range(&mut pass, world, view_entity, range) {
                bevy::log::error!("Error rendering sorted transparency: {error:?}");
            }
        }
    }
    Ok(())
}

/// Native transparent families output encoded colour and blend through the compatible UNORM view.
pub(crate) fn native_draws(world: &World) -> NativeDraws {
    use crate::chunk::transparent::mixed::DrawMixedTerrainCommands;
    let nametags = crate::nametag_render::draw_function(world);
    let primitives = crate::primitive_shapes::draw_function(world);
    let draws = world.resource::<DrawFunctions<Transparent3d>>().read();
    NativeDraws {
        retained: draws.get_id::<crate::chunk::blocks::transparent::DrawCommands>(),
        nametag: nametags,
        encoded: [
            Some(draws.id::<DrawTransparentLiquidCommands>()),
            Some(draws.id::<DrawTransparentLiquidDirectCommands>()),
            Some(draws.id::<DrawTransparentLiquidIndirectCommands>()),
            Some(draws.id::<DrawTransparentModelCommands>()),
            Some(draws.id::<DrawMixedTerrainCommands>()),
            draws.get_id::<crate::actor_render::phase::DrawTransparentActorCommands>(),
            nametags,
            primitives,
        ],
    }
}

/// Keeps sorted items contiguous without auxiliary per-item storage or crossing colour spaces.
pub(crate) fn contiguous_ranges<'a, T: 'a, M: Copy + PartialEq + 'a>(
    mut items: impl Iterator<Item = &'a T> + 'a,
    mut classify: impl FnMut(&T) -> M + 'a,
) -> impl Iterator<Item = (Range<usize>, M)> + 'a {
    let mut pending = items.next().map(&mut classify);
    let mut start = 0;
    std::iter::from_fn(move || {
        let mode = pending.take()?;
        let mut end = start + 1;
        for item in items.by_ref() {
            let next = classify(item);
            if next != mode {
                pending = Some(next);
                break;
            }
            end += 1;
        }
        let range = start..end;
        start = end;
        Some((range, mode))
    })
}

/// Registers the native material commands needed by isolated transparency raster fixtures.
#[cfg(test)]
pub(crate) fn register_fixture_commands(app: &mut App) {
    use bevy::render::render_phase::AddRenderCommand;
    app.sub_app_mut(RenderApp)
        .add_render_command::<Transparent3d, DrawTransparentLiquidCommands>()
        .add_render_command::<Transparent3d, DrawTransparentLiquidDirectCommands>()
        .add_render_command::<Transparent3d, DrawTransparentLiquidIndirectCommands>()
        .add_render_command::<Transparent3d, DrawTransparentModelCommands>()
        .add_render_command::<Transparent3d, crate::chunk::transparent::mixed::DrawMixedTerrainCommands>();
}

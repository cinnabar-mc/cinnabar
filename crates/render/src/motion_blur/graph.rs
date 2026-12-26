use super::{CameraMotionBlur, prepare::BlurView};
use bevy::{
    core_pipeline::{Core3d, Core3dSystems},
    prelude::*,
    render::{
        render_resource::*,
        renderer::RenderContext,
        view::{ViewDepthStencilTexture, ViewTarget},
    },
};

#[derive(Debug, Hash, PartialEq, Eq, Clone, SystemSet)]
pub(crate) struct MotionBlurLabel;
#[derive(Debug, Hash, PartialEq, Eq, Clone, SystemSet)]
pub(super) struct SharpNametagsLabel;

/// Removes exposure passes when no view requests them; unchanged settings do no work.
pub(crate) fn sync_graph(
    world: &mut World,
    mut views: Local<Option<QueryState<&CameraMotionBlur>>>,
) {
    let enabled = views
        .get_or_insert_with(|| world.query())
        .iter(world)
        .next()
        .is_some();
    configure_graph(world, enabled);
}

/// Adds or removes exposure systems only when the requested state changes.
pub(super) fn configure_graph(world: &mut World, enabled: bool) {
    if world
        .get_resource::<BlurPassesInstalled>()
        .is_some_and(|state| state.0 == enabled)
    {
        return;
    }
    let configured = world
        .try_schedule_scope(Core3d, |world, schedule| {
            use bevy::ecs::schedule::ScheduleCleanupPolicy;
            let _ = schedule.remove_systems_in_set(
                MotionBlurLabel,
                world,
                ScheduleCleanupPolicy::RemoveSystemsOnly,
            );
            let _ = schedule.remove_systems_in_set(
                SharpNametagsLabel,
                world,
                ScheduleCleanupPolicy::RemoveSystemsOnly,
            );
            if enabled {
                schedule.add_systems(
                    (
                        crate::gpu_timing::profiled(motion_blur::<false>, None, "MotionBlurLabel")
                            .in_set(MotionBlurLabel)
                            .before(crate::depth_smaa::DepthSmaaLabel),
                        crate::gpu_timing::profiled(
                            crate::chunk::transparent::gamma_pass::gamma_transparent::<true, false>,
                            None,
                            "SharpNametagsLabel",
                        )
                        .in_set(SharpNametagsLabel)
                        .after(MotionBlurLabel)
                        .after(crate::depth_smaa::DepthSmaaLabel),
                    )
                        .after(crate::scene_target::ScenePass::Transparent)
                        .before(crate::ui_render::UiWorldLabel)
                        .in_set(Core3dSystems::MainPass),
                );
            }
        })
        .is_ok();
    if configured {
        world.insert_resource(BlurPassesInstalled(enabled));
    }
}

#[derive(Resource)]
struct BlurPassesInstalled(bool);

type MotionBlurQuery = (
    Entity,
    &'static CameraMotionBlur,
    &'static BlurView,
    &'static ViewTarget,
    &'static crate::scene_target::SceneTarget,
    &'static ViewDepthStencilTexture,
);

/// Applies camera exposure to scene colour before sharp text and hands.
pub(crate) fn motion_blur<const AFTER_PACK: bool>(
    world: &World,
    query: bevy::render::renderer::ViewQuery<MotionBlurQuery>,
    mut context: RenderContext,
) -> bevy::ecs::error::Result {
    if !crate::shaderpack::native_pass_enabled(world, query.entity(), AFTER_PACK) {
        return Ok(());
    }
    let (entity, _, state, target, scene, depth) = query.into_inner();
    let context = &mut context;
    if !state.active {
        return Ok(());
    }
    let cache = world.resource::<PipelineCache>();
    let Some(pipeline) = cache.get_render_pipeline(state.pipeline) else {
        return Ok(());
    };
    let Some(footprint_pipeline) = cache.get_render_pipeline(state.footprint_pipeline) else {
        return Ok(());
    };
    let (Some(row_pipeline), Some(dilate_pipeline)) = (
        cache.get_render_pipeline(state.row_pipeline),
        cache.get_render_pipeline(state.dilate_pipeline),
    ) else {
        return Ok(());
    };
    let Some(footprint) = &state.footprint else {
        return Ok(());
    };
    let Some(binding) = state.binding(
        target.main_texture_view().id(),
        crate::scene_sampling::view_depth(depth).id(),
    ) else {
        return Ok(());
    };
    if let Some(actors) = &state.actors
        && !crate::actor_render::motion::draw(
            world,
            actors,
            entity,
            depth,
            state.viewport(),
            context,
        )
    {
        return Ok(());
    }
    if let Some(resolved) = &state.resolved {
        let Some(resolve_pipeline) = cache.get_render_pipeline(state.resolve_pipeline) else {
            return Ok(());
        };
        let attachments = [&resolved.motion, &resolved.depth].map(|view| {
            Some(RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })
        });
        let mut pass = context.begin_tracked_render_pass(RenderPassDescriptor {
            label: Some("resolve exposure surface"),
            color_attachments: &attachments,
            depth_stencil_attachment: None,
            timestamp_writes: crate::gpu_timing::render_pass_timestamps(
                world,
                render_scene::RuntimeStage::GpuPost,
            ),
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_render_pipeline(resolve_pipeline);
        pass.set_bind_group(0, &resolved.binding, &[]);
        pass.draw(0..3, 0..1);
    }
    if state.actors.is_some() {
        for (view, binding, pipeline) in [
            (&footprint.row_view, &footprint.bindings[0], row_pipeline),
            (
                &footprint.tile_view,
                &footprint.bindings[1],
                footprint_pipeline,
            ),
            (&footprint.view, &footprint.bindings[2], dilate_pipeline),
        ] {
            let attachments = [Some(RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })];
            let mut pass = context.begin_tracked_render_pass(RenderPassDescriptor {
                label: Some("actor motion reduction"),
                color_attachments: &attachments,
                depth_stencil_attachment: None,
                timestamp_writes: crate::gpu_timing::render_pass_timestamps(
                    world,
                    render_scene::RuntimeStage::GpuPost,
                ),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_render_pipeline(pipeline);
            pass.set_bind_group(0, binding, &[]);
            pass.draw(0..3, 0..1);
        }
    }
    let viewport = state.viewport();
    let extent = crate::render_bounds::extent(scene.color_view(false));
    let Some(rect) = crate::render_bounds::scissor(
        render_model::UiScissor::new(viewport.x, viewport.y, viewport.z, viewport.w),
        extent,
    ) else {
        return Ok(());
    };
    let full = full_target(&rect, extent);
    // Resolve only world colour, then write exposure back before sharp projected UI and hands.
    if scene.texture.sample_count() == 1 {
        scene.copy_to_main(context, target);
    } else {
        let attachments = [Some(scene.resolve_attachment(
            target.main_texture_view(),
            if full {
                StoreOp::Discard
            } else {
                StoreOp::Store
            },
        ))];
        context
            .command_encoder()
            .begin_render_pass(&RenderPassDescriptor {
                label: Some("camera exposure scene resolve"),
                color_attachments: &attachments,
                depth_stencil_attachment: None,
                timestamp_writes: crate::gpu_timing::render_pass_timestamps(
                    world,
                    render_scene::RuntimeStage::GpuPost,
                ),
                occlusion_query_set: None,
                multiview_mask: None,
            });
    }
    let mut color = scene.color_attachment(target, false);
    if full && !crate::strict_webgpu::enabled() {
        // SAFETY: the unblended triangle writes every sample, even on early shader returns.
        color.ops.load = LoadOp::DontCare(unsafe { wgpu::LoadOpDontCare::enabled() });
    }
    let attachments = [Some(color)];
    let mut pass = context.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("camera motion blur"),
        color_attachments: &attachments,
        depth_stencil_attachment: None,
        timestamp_writes: crate::gpu_timing::render_pass_timestamps(
            world,
            render_scene::RuntimeStage::GpuPost,
        ),
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_viewport(
        rect.x as f32,
        rect.y as f32,
        rect.width as f32,
        rect.height as f32,
        0.0,
        1.0,
    );
    pass.set_render_pipeline(pipeline);
    pass.set_bind_group(0, binding, &[]);
    pass.draw(0..3, 0..1);
    Ok(())
}

/// Partial views must preserve every sample outside their clipped rectangle.
fn full_target(rect: &render_model::UiScissor, extent: [u32; 2]) -> bool {
    rect.x == 0 && rect.y == 0 && [rect.width, rect.height] == extent
}

#[test]
fn only_a_full_exposure_can_retire_the_resolved_samples() {
    use render_model::UiScissor;
    let extent = [800, 600];
    assert!(full_target(&UiScissor::new(0, 0, 800, 600), extent));
    for rect in [
        UiScissor::new(0, 0, 799, 600),
        UiScissor::new(1, 0, 799, 600),
        UiScissor::new(0, 1, 800, 599),
        UiScissor::new(0, 0, 800, 599),
    ] {
        assert!(!full_target(&rect, extent));
    }
}

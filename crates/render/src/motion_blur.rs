//! Optional exposure with depth-derived world motion and rendered actor velocities.

use render_scene::CameraMotionBlur;

pub(crate) mod actor_history;
#[cfg(test)]
mod extraction_tests;
mod footprint;
pub(crate) mod graph;
pub(crate) mod history;
mod pipeline;
mod prepare;
#[cfg(test)]
mod raster_tests;
mod resolve;
#[cfg(test)]
mod resource_tests;
mod shader;
#[cfg(test)]
mod tests;

use bevy::{
    asset::{load_internal_asset, uuid_handle},
    prelude::*,
    render::{
        Extract, ExtractSchedule, Render, RenderApp, RenderStartup, RenderSystems,
        sync_world::RenderEntity,
    },
};

const SHADER: Handle<Shader> = uuid_handle!("084d4ee2-222c-4990-9c05-e303b8e8081a");
const MSAA_SHADER: Handle<Shader> = uuid_handle!("935fcd71-f7d0-43b9-9b70-374366e0b3c3");

/// Installs the effect's pipelines; graph nodes and per-view allocations exist only while enabled.
pub struct CameraMotionBlurPlugin;

impl Plugin for CameraMotionBlurPlugin {
    fn build(&self, app: &mut App) {
        if app.get_sub_app(RenderApp).is_none() {
            return;
        }
        load_internal_asset!(app, SHADER, "motion_blur.wgsl", |source, path| {
            crate::shader_safety::from_wgsl(shader::source(source, false), path)
        });
        load_internal_asset!(app, MSAA_SHADER, "motion_blur.wgsl", |source, path| {
            crate::shader_safety::from_wgsl(shader::source(source, true), path)
        });
        crate::pipeline_warmup::register::<pipeline::BlurPipeline>(app);
        app.sub_app_mut(RenderApp)
            .add_systems(ExtractSchedule, extract_settings)
            .add_systems(RenderStartup, pipeline::init)
            .add_systems(
                Render,
                (
                    graph::sync_graph.in_set(RenderSystems::Prepare),
                    prepare::prepare_views
                        .run_if(motion_blur_prepare_due)
                        .in_set(RenderSystems::PrepareBindGroups)
                        .after(crate::actor_render::bindings::prepare_actor_bind_group),
                ),
            );
    }
}

/// Runs motion-blur view preparation only while enabled or retiring an existing blur view.
fn motion_blur_prepare_due(
    settings: Query<(), With<CameraMotionBlur>>,
    views: Query<(), With<prepare::BlurView>>,
) -> bool {
    !settings.is_empty() || !views.is_empty()
}

/// All transparent passes use the same readiness decision, including stationary and reset frames.
pub(crate) fn applies(world: &World, entity: Entity) -> bool {
    use bevy::render::{
        render_resource::PipelineCache,
        view::{ViewDepthStencilTexture, ViewTarget},
    };
    let (Some(state), Some(target), Some(depth), Some(cache)) = (
        world.get::<prepare::BlurView>(entity),
        world.get::<ViewTarget>(entity),
        world.get::<ViewDepthStencilTexture>(entity),
        world.get_resource::<PipelineCache>(),
    ) else {
        return false;
    };
    state.active
        && cache.get_render_pipeline(state.pipeline).is_some()
        && [
            state.row_pipeline,
            state.footprint_pipeline,
            state.resolve_pipeline,
        ]
        .into_iter()
        .all(|id| cache.get_render_pipeline(id).is_some())
        && state
            .binding(
                target.main_texture_view().id(),
                crate::scene_sampling::view_depth(depth).id(),
            )
            .is_some()
}

type MainCameras<'w, 's> = (
    Query<'w, 's, (RenderEntity, &'static CameraMotionBlur), With<Camera3d>>,
    Query<'w, 's, RenderEntity, (With<Camera3d>, Without<CameraMotionBlur>)>,
);

/// Camera entities are already synchronized; setting changes retain their scene and depth targets.
fn extract_settings(
    mut commands: Commands,
    cameras: Extract<MainCameras>,
    mut settings: Query<&mut CameraMotionBlur>,
) {
    let (enabled, disabled) = &*cameras;
    if !settings.is_empty() {
        for entity in disabled {
            if settings.contains(entity) {
                commands.entity(entity).remove::<CameraMotionBlur>();
            }
        }
    }
    for (entity, desired) in enabled {
        if let Ok(mut current) = settings.get_mut(entity) {
            current.set_if_neq(*desired);
        } else {
            commands.entity(entity).insert(*desired);
        }
    }
}

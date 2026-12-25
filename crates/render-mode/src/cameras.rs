//! The per-camera shader-pack opt-in that follows the requested render mode.

use bevy::{
    camera::Camera3dDepthTextureUsage,
    ecs::system::lifetimeless::{Read, Write},
    prelude::*,
    render::render_resource::TextureUsages,
};
use client_presentation::camera::FlyCamera;
use client_state::RuntimeSettings;
use render_scene::shaderpack::{ShaderPackRendering, ShaderPackStatus};
use ui::RenderMode;

/// Original depth usage, restored once no shader pack samples the depth texture.
#[derive(Component)]
pub(crate) struct VanillaDepthUsage(Camera3dDepthTextureUsage);

/// Camera state needed to apply or restore the shader-pack mode.
type RenderModeCameraQuery = (
    Entity,
    Write<Camera3d>,
    Has<ShaderPackRendering>,
    Option<Read<VanillaDepthUsage>>,
);

/// The mode the renderer actually draws: Shader pack only while its pack has not failed.
fn effective_render_mode(
    requested: RenderMode,
    shader_pack: Option<&ShaderPackStatus>,
) -> RenderMode {
    match requested {
        RenderMode::ShaderPack if matches!(shader_pack, Some(ShaderPackStatus::Failed { .. })) => {
            RenderMode::Vanilla
        }
        mode => mode,
    }
}

/// Opts gameplay cameras into a shader pack once it is ready; while it loads they draw Vanilla.
pub(crate) fn apply_render_mode_to_cameras(
    mut commands: Commands,
    settings: Res<RuntimeSettings>,
    status: Option<Res<ShaderPackStatus>>,
    mut cameras: Query<RenderModeCameraQuery, With<FlyCamera>>,
) {
    let mode = effective_render_mode(
        settings.user_settings_update().1.video.render_mode,
        status.as_deref(),
    );
    let shader_pack =
        mode == RenderMode::ShaderPack && status.as_deref().is_some_and(ShaderPackStatus::is_ready);
    for (entity, mut camera, has_shader_pack, vanilla_depth) in &mut cameras {
        let mut entity_commands = commands.entity(entity);
        if shader_pack && !has_shader_pack {
            entity_commands.insert((ShaderPackRendering, Msaa::Off));
        } else if !shader_pack && has_shader_pack {
            entity_commands.remove::<ShaderPackRendering>();
        }
        // Shader packs sample the depth texture.
        match (shader_pack, vanilla_depth) {
            (true, None) => {
                let original = camera.depth_texture_usages;
                camera.depth_texture_usages =
                    (TextureUsages::from(original) | TextureUsages::TEXTURE_BINDING).into();
                entity_commands.insert(VanillaDepthUsage(original));
            }
            (false, Some(VanillaDepthUsage(original))) => {
                camera.depth_texture_usages = *original;
                entity_commands.remove::<VanillaDepthUsage>();
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::set_render_mode;

    fn depth_usage(app: &App, camera: Entity) -> TextureUsages {
        TextureUsages::from(
            app.world()
                .get::<Camera3d>(camera)
                .unwrap()
                .depth_texture_usages,
        )
    }

    fn shader_pack_status_ready() -> ShaderPackStatus {
        ShaderPackStatus::Ready(PathBuf::from("Dusk.zip"))
    }

    /// A pack opts cameras in only once ready, a failure falls back, and Vanilla restores depth.
    #[test]
    fn shader_pack_cameras_wait_for_a_ready_pack_and_restore_vanilla() {
        let mut app = App::new();
        app.init_resource::<RuntimeSettings>()
            .add_systems(Update, apply_render_mode_to_cameras);
        let original = TextureUsages::from(Camera3d::default().depth_texture_usages);
        let camera = app
            .world_mut()
            .spawn((Camera3d::default(), FlyCamera::default(), Msaa::Sample4))
            .id();
        let opted_in = |app: &App| app.world().get::<ShaderPackRendering>(camera).is_some();
        set_render_mode(
            &mut app.world_mut().resource_mut::<RuntimeSettings>(),
            RenderMode::ShaderPack,
        );
        app.world_mut()
            .insert_resource(ShaderPackStatus::Loading(PathBuf::from("Dusk.zip")));
        app.update();
        assert!(!opted_in(&app));
        assert_eq!(depth_usage(&app, camera), original);

        app.world_mut().insert_resource(shader_pack_status_ready());
        app.update();
        assert!(opted_in(&app));
        assert_eq!(*app.world().get::<Msaa>(camera).unwrap(), Msaa::Off);
        assert_eq!(
            depth_usage(&app, camera),
            original | TextureUsages::TEXTURE_BINDING
        );

        app.world_mut().insert_resource(ShaderPackStatus::Failed {
            pack: PathBuf::from("Dusk.zip"),
            reason: "no shaders folder".to_owned(),
        });
        app.update();
        assert!(!opted_in(&app));
        assert_eq!(depth_usage(&app, camera), original);

        app.world_mut().insert_resource(shader_pack_status_ready());
        app.update();
        assert!(opted_in(&app));
        set_render_mode(
            &mut app.world_mut().resource_mut::<RuntimeSettings>(),
            RenderMode::Vanilla,
        );
        app.update();
        assert!(!opted_in(&app));
        assert!(app.world().get::<VanillaDepthUsage>(camera).is_none());
        assert_eq!(depth_usage(&app, camera), original);
    }

    #[test]
    fn a_failed_shader_pack_draws_vanilla() {
        let failed = ShaderPackStatus::Failed {
            pack: PathBuf::from("Dusk.zip"),
            reason: "no shaders folder".to_owned(),
        };
        assert_eq!(
            effective_render_mode(RenderMode::ShaderPack, Some(&failed)),
            RenderMode::Vanilla
        );
        let loading = ShaderPackStatus::Loading(PathBuf::from("Dusk.zip"));
        assert_eq!(
            effective_render_mode(RenderMode::ShaderPack, Some(&loading)),
            RenderMode::ShaderPack
        );
        assert_eq!(
            effective_render_mode(RenderMode::ShaderPack, None),
            RenderMode::ShaderPack
        );
    }
}

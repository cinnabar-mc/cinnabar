//! The per-camera Enhanced and shader-pack opt-ins that follow the requested render mode.

use bevy::{
    camera::{Camera3dDepthTextureUsage, Hdr},
    ecs::system::lifetimeless::{Read, Write},
    post_process::bloom::Bloom,
    prelude::*,
    render::render_resource::TextureUsages,
};
use client_presentation::camera::FlyCamera;
use client_state::RuntimeSettings;
use render_model::enhanced_rendering_enabled;
use render_scene::{
    EnhancedRendering,
    shaderpack::{ShaderPackRendering, ShaderPackStatus},
};
use ui::RenderMode;

use crate::compiled_render_mode;

/// Original depth usage, restored once neither optional renderer samples the depth texture.
#[derive(Component)]
pub(crate) struct VanillaDepthUsage(Camera3dDepthTextureUsage);

/// Camera state needed to apply or restore the optional modes.
type RenderModeCameraQuery = (
    Entity,
    Write<Camera3d>,
    Has<EnhancedRendering>,
    Has<ShaderPackRendering>,
    Option<Read<VanillaDepthUsage>>,
);

/// The mode the renderer actually draws: an optional mode only when compiled in, and Shader
/// pack only while its pack has not failed, so every optional resource follows the same
/// fallback as the cameras.
fn effective_render_mode(
    requested: RenderMode,
    shader_pack: Option<&ShaderPackStatus>,
) -> RenderMode {
    match compiled_render_mode(requested) {
        RenderMode::ShaderPack if matches!(shader_pack, Some(ShaderPackStatus::Failed { .. })) => {
            RenderMode::Vanilla
        }
        mode => mode,
    }
}

/// Keep the opt-in effects on gameplay cameras only, never both at once. A shader pack
/// opts in only once it is ready; while it loads the camera draws Vanilla.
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
    let enhanced = mode == RenderMode::Enhanced;
    let shader_pack =
        mode == RenderMode::ShaderPack && status.as_deref().is_some_and(ShaderPackStatus::is_ready);
    for (entity, mut camera, has_enhanced, has_shader_pack, vanilla_depth) in &mut cameras {
        let mut entity_commands = commands.entity(entity);
        if enhanced != has_enhanced {
            if enhanced {
                let enhanced_settings = EnhancedRendering::default();
                #[cfg(feature = "enhanced-diagnostics")]
                let enhanced_settings = if render_model::enhanced_diagnostics_enabled() {
                    EnhancedRendering::bounded_diagnostic()
                } else {
                    enhanced_settings
                };
                entity_commands.insert((enhanced_settings, Hdr));
            } else {
                entity_commands.remove::<(EnhancedRendering, Hdr, Bloom)>();
            }
        }
        if shader_pack && !has_shader_pack {
            entity_commands.insert((ShaderPackRendering, Msaa::Off));
        } else if !shader_pack && has_shader_pack {
            entity_commands.remove::<ShaderPackRendering>();
        }
        // Both optional renderers sample the depth texture.
        match (enhanced || shader_pack, vanilla_depth) {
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

/// Apply the per-camera bloom quality switch without changing other effects.
pub(crate) fn sync_enhanced_bloom(
    mut commands: Commands,
    cameras: Query<(Entity, &EnhancedRendering, Has<Bloom>), With<FlyCamera>>,
) {
    for (entity, enhanced, has_bloom) in &cameras {
        let bloom = enhanced_rendering_enabled() && enhanced.bloom;
        if bloom == has_bloom {
            continue;
        }
        if bloom {
            commands.entity(entity).insert(Bloom {
                intensity: 0.12,
                ..default()
            });
        } else {
            commands.entity(entity).remove::<Bloom>();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::set_render_mode;

    /// Stale settings and camera components cannot enable the disabled renderer.
    #[test]
    fn disabled_enhanced_clears_camera_effects_and_rejects_runtime_requests() {
        let mut app = App::new();
        app.init_resource::<RuntimeSettings>().add_systems(
            Update,
            (apply_render_mode_to_cameras, sync_enhanced_bloom).chain(),
        );
        let original = Camera3d::default().depth_texture_usages;
        let camera = app
            .world_mut()
            .spawn((
                Camera3d {
                    depth_texture_usages: (TextureUsages::from(original)
                        | TextureUsages::TEXTURE_BINDING)
                        .into(),
                    ..default()
                },
                FlyCamera::default(),
                EnhancedRendering::default(),
                Hdr,
                Bloom::default(),
                VanillaDepthUsage(original),
            ))
            .id();
        // Bypass the normal setting setter to simulate stale in-memory state.
        let mut stale = ui::UserSettings::default();
        stale.video.render_mode = RenderMode::Enhanced;
        app.world_mut()
            .resource_mut::<RuntimeSettings>()
            .replace_user_settings(stale);
        app.update();
        assert!(app.world().get::<EnhancedRendering>(camera).is_none());
        assert!(app.world().get::<Hdr>(camera).is_none());
        assert!(app.world().get::<Bloom>(camera).is_none());
        assert!(app.world().get::<VanillaDepthUsage>(camera).is_none());
        assert_eq!(
            TextureUsages::from(
                app.world()
                    .get::<Camera3d>(camera)
                    .unwrap()
                    .depth_texture_usages
            ),
            TextureUsages::from(original),
        );
        set_render_mode(
            &mut app.world_mut().resource_mut::<RuntimeSettings>(),
            RenderMode::Enhanced,
        );
        app.update();
        assert_eq!(
            app.world()
                .resource::<RuntimeSettings>()
                .user_settings_update()
                .1
                .video
                .render_mode,
            RenderMode::Vanilla
        );
        assert!(app.world().get::<EnhancedRendering>(camera).is_none());
        assert!(app.world().get::<Hdr>(camera).is_none());
        assert!(app.world().get::<Bloom>(camera).is_none());
    }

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
        assert!(app.world().get::<EnhancedRendering>(camera).is_none());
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
        let compiled = RenderMode::ShaderPack;
        assert_eq!(
            effective_render_mode(RenderMode::ShaderPack, Some(&loading)),
            compiled
        );
        assert_eq!(
            effective_render_mode(RenderMode::ShaderPack, None),
            compiled
        );
    }
}

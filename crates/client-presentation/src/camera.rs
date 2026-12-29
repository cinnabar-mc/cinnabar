use std::f32::consts::PI;

use bevy::{
    anti_alias::smaa::Smaa,
    core_pipeline::tonemapping::Tonemapping,
    input::{
        mouse::{AccumulatedMouseMotion, AccumulatedMouseScroll},
        touch::Touches,
    },
    prelude::*,
    render::render_resource::TextureUsages,
    window::{PrimaryWindow, Window},
};
use session_scope::SessionScopeExt;
use ui::UserSettings;

use crate::local_player::{
    CameraPose, InteractionOriginSnapshot, LocalAvatarPresentation, LocalAvatarVisibilityCarrier,
    LocalPlayerFrameCarrier, LocalViewPose,
};

pub mod actor_effects;
pub mod antialiasing;
mod bob;
mod controls;
#[cfg(test)]
mod death_view_tests;
mod easing;
pub mod facts;
pub mod fov;
#[cfg(test)]
mod freelook_tests;
mod hurt;
pub mod java;
pub mod legacy;
pub mod look;
pub mod motion_blur;
mod overlay;
pub mod overlay_publish;
mod placement;
pub mod portal_diagnostics;
mod portal_projection;
pub mod presentation;
mod rig;
mod server_view;
mod settings;
mod shake;
#[cfg(test)]
mod spawn_tests;
mod spectator;
mod vehicle_look;

pub use bob::{ViewEffect, WalkBobState, walk_bob_effect};
pub use controls::{
    AutoFly, LocalPlayerDeath, input_is_active, look_angles, look_at_target, update_look,
    update_perspective,
};
#[cfg(feature = "developer-control")]
pub use controls::{auto_fly_offset, update_movement};
pub use fov::{CameraFovInputs, CameraFovState, SPYGLASS_FOV_MODIFIER};
pub use hurt::{CameraHurtState, LocalHurtEvent};
pub use overlay::{
    HeadMedium, HeadMediumCache, OverlayKind, OverlayLayer, PortalProgress, ScreenEffectInputs,
    ScreenOverlays, VisionEffects, compute_overlays,
};
pub use placement::{CameraAim, PlacedCamera};
pub use portal_projection::{
    UnhiddenView, first_person_hand_fov, hand_point_to_world_view, perspective_ref,
    set_camera_projection_fov, update_camera_fov,
};
pub use presentation::{FirstPersonHandMotion, ScreenEffectFacts};
pub use rig::{
    CameraBoom, collision_safe_perspective_pose, collision_safe_rig_pose, perspective_pose,
    rig_pose, unavailable_world_perspective_pose,
};
pub use server_view::{ActorView, ServerCameraSkips, ServerCameraView, ViewContext};
pub use settings::{
    CameraFeelSettings, CameraRig, CameraSettingsAuthority, CameraSettingsError, FREELOOK_FEATURE,
    HandMotion, PresentedView, ViewTilt, next_perspective,
};
pub use spectator::{SpectatorCamera, spectated_player_pose, spectated_player_remainder};
pub use vehicle_look::{VehicleLookFollow, predicted_heading};

pub const PITCH_LIMIT: f32 = 89.9_f32.to_radians();
/// Radius declared by the pinned `minecraft:camera_orbit` vanilla presets.
pub const THIRD_PERSON_RADIUS_BLOCKS: f32 = 4.0;
pub const THIRD_PERSON_COLLISION_RADIUS_BLOCKS: f32 = 0.1;
const MIN_FOV_RADIANS: f32 = PI / 180.0;
const MAX_FOV_RADIANS: f32 = PI - MIN_FOV_RADIANS;
const DEFAULT_ASPECT_RATIO: f32 = 16.0 / 9.0;

#[cfg(feature = "developer-control")]
pub const AUTO_FLY_PERIOD_SECONDS: f32 = 24.0;
#[cfg(feature = "developer-control")]
pub const AUTO_FLY_MAX_HORIZONTAL_BLOCKS: f32 = 128.0;

/// Marks and configures the app's player-attached camera rig.
#[derive(Component, Debug, Clone, Copy)]
#[require(render_scene::CameraPositionRemainder, CameraAim)]
pub struct FlyCamera {
    pub speed: f32,
}

/// Completes cursor, look, and movement updates before systems sample the
/// camera's final transform for the current frame.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FlyCameraUpdateSet;

impl Default for FlyCamera {
    fn default() -> Self {
        Self { speed: 24.0 }
    }
}

/// Converts the full-window FOV to vertical radians; the projection handles pixel aspect.
#[must_use]
pub fn projection_fov_radians(fov_degrees: f32) -> f32 {
    let degrees = if fov_degrees.is_finite() {
        fov_degrees
    } else {
        UserSettings::default().video.horizontal_fov_degrees
    };
    degrees.to_radians().clamp(MIN_FOV_RADIANS, MAX_FOV_RADIANS)
}

/// Returns a finite positive projection aspect, including minimized windows.
fn window_aspect(window: &Window) -> f32 {
    let aspect = window.resolution.width() / window.resolution.height();
    if aspect.is_finite() && aspect > 0.0 {
        aspect
    } else {
        DEFAULT_ASPECT_RATIO
    }
}

/// Spawns the camera with the selected perspective and portable anti-aliasing.
pub fn spawn_fly_camera(
    mut commands: Commands,
    window: Single<&Window, With<PrimaryWindow>>,
    settings: Res<CameraSettingsAuthority>,
    view: Res<LocalViewPose>,
    support: Res<antialiasing::CameraAntiAliasingSupport>,
) {
    let camera = FlyCamera::default();
    let mut entity = commands.spawn((
        Camera3d {
            depth_texture_usages: (TextureUsages::RENDER_ATTACHMENT
                | TextureUsages::TEXTURE_BINDING)
                .into(),
            ..default()
        },
        support.msaa(settings.anti_aliasing_samples()),
        Projection::Perspective(PerspectiveProjection {
            fov: projection_fov_radians(settings.horizontal_fov_degrees()),
            aspect_ratio: window_aspect(&window),
            near: render_api::CAMERA_NEAR_PLANE_BLOCKS,
            near_clip_plane: Vec4::new(0.0, 0.0, -1.0, -render_api::CAMERA_NEAR_PLANE_BLOCKS),
            ..default()
        }),
        Tonemapping::Linear,
        camera,
        perspective_pose(
            view.eye_translation(),
            view.rotation(),
            settings.perspective(),
        ),
    ));
    if settings.smaa_mode() == ui::SmaaMode::Smaa {
        entity.insert(Smaa::default());
    }
}

/// Owns camera presentation state; callers retain their input and frame scheduling.
pub struct CameraPresentationPlugin {
    pub auto_fly: bool,
    pub capture_on_start: bool,
}
impl Plugin for CameraPresentationPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<AccumulatedMouseMotion>()
            .init_resource::<AccumulatedMouseScroll>()
            .init_resource::<Touches>()
            .insert_resource(AutoFly::with_startup_capture(
                self.auto_fly,
                self.capture_on_start,
            ))
            .init_session_resource::<CameraSettingsAuthority>()
            .init_resource::<antialiasing::CameraAntiAliasingSupport>()
            .init_session_resource::<CameraFovInputs>()
            .init_session_resource::<CameraFovState>()
            .init_resource::<look::LookSmoother>()
            .init_resource::<facts::ItemUseClock>()
            .init_resource::<WalkBobState>()
            .init_resource::<java::JavaCameraState>()
            .init_resource::<legacy::LegacyCameraMotion>()
            .init_resource::<CameraHurtState>()
            .init_session_resource::<ServerCameraView>()
            .init_resource::<PortalProgress>()
            .init_resource::<HeadMedium>()
            .init_resource::<VisionEffects>()
            .init_resource::<ScreenOverlays>()
            .init_resource::<ScreenEffectFacts>()
            .init_session_resource::<FirstPersonHandMotion>()
            .init_resource::<actor_effects::PresentedDamageShake>()
            .init_resource::<LocalViewPose>()
            .init_resource::<CameraPose>()
            .init_resource::<InteractionOriginSnapshot>()
            .init_resource::<LocalPlayerFrameCarrier>()
            .init_resource::<LocalAvatarPresentation>()
            .init_resource::<LocalAvatarVisibilityCarrier>();
    }
    fn finish(&self, app: &mut App) {
        antialiasing::install_device_support(app);
    }
}

#[cfg(test)]
#[path = "camera/rig_tests.rs"]
mod rig_tests;
#[cfg(test)]
#[path = "camera/yaw_offset_tests.rs"]
mod yaw_offset_tests;

/// Whether first-person hands draw: the rendered perspective is first person and no server camera
/// takes the view. The animated hand rig, the CPU hand carriers and hand particles all read this one
/// decision, so they never disagree. Off-axis mod views also hide the body-aligned hand.
/// Without settings, first person is assumed.
pub fn hand_first_person(
    settings: Option<&CameraSettingsAuthority>,
    server: Option<&ServerCameraView>,
) -> bool {
    let fallback = settings.map_or(
        semantic_input::PerspectiveMode::FirstPerson,
        CameraSettingsAuthority::rendered_perspective,
    ) == semantic_input::PerspectiveMode::FirstPerson;
    settings.is_none_or(CameraSettingsAuthority::view_aligned)
        && server.map_or(fallback, |camera| camera.renders_first_person(fallback))
}

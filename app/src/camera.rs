//! Composition and observations for the presentation-owned camera.
use crate::local_player::resolve_camera_pose;
use bevy::prelude::*;
use client_state::ClientFrameSet;
use client_state::RuntimeSettings;
use session_scope::SessionScopeExt;
use {
    crate::semantic_controls::{
        PendingDeviceFrame, SemanticInputRuntime, SemanticRouteState, SemanticTouchTargets,
    },
    client_state::SemanticInputSnapshot,
};

use client_presentation::camera::{
    CameraPresentationPlugin, FlyCameraUpdateSet, spawn_fly_camera, update_camera_fov,
};
use client_presentation::camera::{antialiasing, motion_blur, overlay_publish};
pub(crate) mod aim_assist;
pub(crate) mod aim_highlight;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod dynamic_resolution;
mod facts;
mod focus;
pub(crate) mod freeform_pick;
mod presentation;
mod render_scale;
mod spectator;

/// Spawns and drives one [`Camera3d`] fly camera.
pub struct FlyCameraPlugin {
    auto_fly: bool,
    capture_on_start: bool,
}

impl FlyCameraPlugin {
    #[must_use]
    pub const fn new(auto_fly: bool) -> Self {
        Self::with_startup_capture(auto_fly, auto_fly)
    }

    #[must_use]
    pub const fn with_startup_capture(auto_fly: bool, capture_on_start: bool) -> Self {
        Self {
            auto_fly,
            capture_on_start,
        }
    }
}

impl Default for FlyCameraPlugin {
    fn default() -> Self {
        Self::new(false)
    }
}

impl Plugin for FlyCameraPlugin {
    fn build(&self, app: &mut App) {
        #[cfg(not(target_arch = "wasm32"))]
        focus::install(app);
        app.add_plugins(client_interaction::camera::CameraInputPlugin);
        render_scale::install(app);
        app.add_plugins(CameraPresentationPlugin {
            auto_fly: self.auto_fly,
            capture_on_start: self.capture_on_start,
        })
        .init_session_resource::<client_presentation::aim_assist::ServerAimAssist>()
        .init_session_resource::<client_presentation::aim_assist::AimAssistFrame>()
        .init_resource::<SemanticInputRuntime>()
        .init_resource::<SemanticInputSnapshot>()
        .init_resource::<client_state::ScreenFocus>()
        .init_resource::<client_state::GameplayScreenControls>()
        .init_resource::<PendingDeviceFrame>()
        .init_resource::<SemanticRouteState>()
        .init_session_resource::<SemanticTouchTargets>()
        .init_resource::<freeform_pick::FreeformPickPoint>()
        .init_resource::<RuntimeSettings>()
        .init_resource::<client_presentation::camera::SpectatorCamera>()
        .init_resource::<client_presentation::camera::LocalPlayerDeath>()
        .add_systems(
            Startup,
            (
                spawn_fly_camera,
                overlay_publish::load_overlay_textures,
                #[cfg(not(target_arch = "wasm32"))]
                aim_highlight::load_base_textures,
            ),
        )
        .configure_sets(
            Update,
            FlyCameraUpdateSet
                .after(ClientFrameSet::SemanticFinalize)
                .before(ClientFrameSet::Physics),
        )
        .add_systems(
            Update,
            (
                presentation::collect_fov_inputs
                    .after(client_interaction::camera::apply_runtime_camera_settings)
                    .after(ClientFrameSet::SemanticFinalize)
                    .before(FlyCameraUpdateSet),
                (
                    antialiasing::apply_camera_antialiasing
                        .after(client_interaction::camera::apply_runtime_camera_settings)
                        .before(presentation::collect_fov_inputs),
                    facts::collect_screen_effect_facts.after(presentation::collect_fov_inputs),
                )
                    .chain()
                    .after(ClientFrameSet::SemanticFinalize)
                    .before(FlyCameraUpdateSet),
                (
                    presentation::collect_late_fov_inputs,
                    update_camera_fov,
                    presentation::apply_actor_damage_camera_rotation
                        .in_set(client_presentation::camera::actor_effects::ActorCameraEffects),
                    spectator::present
                        .before(crate::runtime::world::camera_environment::update_camera_medium),
                    motion_blur::apply_camera_motion_blur,
                    overlay_publish::publish_screen_overlays,
                )
                    .chain()
                    .after(FlyCameraUpdateSet)
                    .after(ClientFrameSet::Camera)
                    .after(ClientFrameSet::ActorPreparation)
                    .before(ClientFrameSet::UiPreparation),
                spectator::select
                    .after(ClientFrameSet::WorldPublication)
                    .before(ClientFrameSet::ActorPreparation),
                #[cfg(not(target_arch = "wasm32"))]
                update_cursor_capture
                    .before(client_interaction::camera::update_perspective)
                    .in_set(FlyCameraUpdateSet),
                publish_server_camera_facts
                    .after(ClientFrameSet::SemanticFinalize)
                    .before(FlyCameraUpdateSet),
                (
                    facts::collect_portal_contact,
                    presentation::advance_presentation_state,
                    presentation::update_screen_overlays,
                    presentation::apply_camera_presentation,
                    facts::diagnose_portal,
                )
                    .chain()
                    .after(resolve_camera_pose)
                    .in_set(ClientFrameSet::Camera),
            ),
        );
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use focus::warp_pending;
pub(crate) use focus::{mouse_input_active, update_cursor_capture};

#[cfg(test)]
pub(crate) fn movement_axes(keys: &ButtonInput<KeyCode>) -> Vec3 {
    let right = axis(keys.pressed(KeyCode::KeyD), keys.pressed(KeyCode::KeyA));
    let up = axis(
        keys.pressed(KeyCode::Space),
        keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight),
    );
    let forward = axis(keys.pressed(KeyCode::KeyW), keys.pressed(KeyCode::KeyS));
    Vec3::new(right, up, forward)
}

#[cfg(test)]
fn axis(positive: bool, negative: bool) -> f32 {
    f32::from(u8::from(positive)) - f32::from(u8::from(negative))
}

#[cfg(test)]
mod tests;

/// Publishes the connected world's camera facts: whether the local player is dead, for the
/// death view, and whether the server denies Freelook. Both clear when there is no connection.
fn publish_server_camera_facts(
    world: Option<Res<session_world::ClientWorld>>,
    mut death: ResMut<client_presentation::camera::LocalPlayerDeath>,
    mut settings: ResMut<client_presentation::camera::CameraSettingsAuthority>,
) {
    let authority = world
        .as_deref()
        .and_then(|world| world.stream())
        .map(|stream| (stream.authority(), stream.local_player_runtime_id()));
    let dead = authority
        .and_then(|(authority, local_player)| authority.actor(local_player))
        .is_some_and(|actor| actor.status.dead);
    death.set_if_neq(client_presentation::camera::LocalPlayerDeath(dead));
    let denied = authority.is_some_and(|(authority, _)| {
        authority
            .server_policy()
            .disabled_features
            .contains(client_presentation::camera::FREELOOK_FEATURE)
    });
    if settings.freelook_denied() != denied {
        settings.set_freelook_denied(denied);
    }
}

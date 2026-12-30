//! Camera input routing and deterministic acceptance movement.

use bevy::{
    prelude::{EulerRot, Quat, Res, ResMut, Resource, Time, Transform, Vec2, Vec3},
    window::{CursorGrabMode, CursorOptions, Window},
};
use semantic_input::Action;
#[cfg(feature = "developer-control")]
use {bevy::prelude::Single, std::f32::consts::TAU};

#[cfg(feature = "developer-control")]
use super::{AUTO_FLY_MAX_HORIZONTAL_BLOCKS, AUTO_FLY_PERIOD_SECONDS, FlyCamera};
use super::{CameraSettingsAuthority, PITCH_LIMIT, ServerCameraView, fov, look};
use crate::local_player::LocalViewPose;

#[cfg(feature = "developer-control")]
const AUTO_FLY_RADIUS_BLOCKS: f32 = AUTO_FLY_MAX_HORIZONTAL_BLOCKS * 0.5;
#[cfg(feature = "developer-control")]
const AUTO_FLY_VERTICAL_BLOCKS: f32 = 8.0;

/// Enables deterministic camera movement for `--auto-fly` acceptance runs.
#[derive(Resource, Debug, Clone, Copy)]
pub struct AutoFly {
    enabled: bool,
    capture_pending: bool,
    presentation_paused: bool,
    #[cfg(feature = "developer-control")]
    path_anchor: Option<Vec3>,
    #[cfg(feature = "developer-control")]
    last_path_position: Option<Vec3>,
    look_target: Option<Vec3>,
    #[cfg(feature = "developer-control")]
    elapsed_seconds: f32,
}

impl AutoFly {
    #[must_use]
    /// Enables the deterministic acceptance path and its startup capture request.
    pub const fn new(enabled: bool) -> Self {
        Self::with_startup_capture(enabled, enabled)
    }

    #[must_use]
    /// Configures acceptance movement independently of pointer capture.
    pub const fn with_startup_capture(enabled: bool, capture_pending: bool) -> Self {
        Self {
            enabled,
            capture_pending,
            presentation_paused: false,
            #[cfg(feature = "developer-control")]
            path_anchor: None,
            #[cfg(feature = "developer-control")]
            last_path_position: None,
            look_target: None,
            #[cfg(feature = "developer-control")]
            elapsed_seconds: 0.0,
        }
    }

    #[must_use]
    /// Reports whether a capture has suspended automatic camera movement.
    const fn presentation_paused(&self) -> bool {
        self.presentation_paused
    }
    #[must_use]
    /// Reports whether the acceptance path currently advances.
    pub const fn enabled(&self) -> bool {
        self.enabled
    }
    #[must_use]
    /// Retains camera ownership while acceptance movement is paused.
    pub const fn controls_acceptance_camera(&self) -> bool {
        self.enabled || self.presentation_paused
    }

    /// Points acceptance movement toward a fixed world position.
    pub fn set_look_target(&mut self, target: Vec3) {
        self.look_target = Some(target);
    }

    /// Suspends movement while preserving acceptance-camera ownership.
    pub fn pause_for_stable_presentation(&mut self) {
        if self.enabled {
            self.enabled = false;
            self.presentation_paused = true;
        }
    }

    /// Resumes movement only after an acceptance presentation pause.
    pub fn resume_after_stable_presentation(&mut self) {
        if self.presentation_paused {
            self.enabled = true;
            self.presentation_paused = false;
        }
    }

    /// Whether a startup or acceptance pointer capture is still requested.
    pub const fn capture_pending(&self) -> bool {
        self.capture_pending
    }

    /// Retires the pending capture request once capture is granted or refused.
    pub fn clear_capture_request(&mut self) {
        self.capture_pending = false;
    }
}

#[must_use]
/// Samples the deterministic closed acceptance path.
#[cfg(feature = "developer-control")]
pub fn auto_fly_offset(seconds: f32) -> Vec3 {
    let phase = seconds.rem_euclid(AUTO_FLY_PERIOD_SECONDS) / AUTO_FLY_PERIOD_SECONDS;
    let angle = phase * TAU;
    Vec3::new(
        AUTO_FLY_RADIUS_BLOCKS * (angle.cos() - 1.0),
        AUTO_FLY_VERTICAL_BLOCKS * (angle * 2.0).sin(),
        AUTO_FLY_RADIUS_BLOCKS * angle.sin(),
    )
}

#[must_use]
/// Resolves a world look direction, retaining identity for coincident positions.
pub fn look_at_target(position: Vec3, target: Vec3) -> Quat {
    if position.distance_squared(target) <= f32::EPSILON {
        return Quat::IDENTITY;
    }
    Transform::from_translation(position)
        .looking_at(target, Vec3::Y)
        .rotation
}

/// Whether the local player is dead, as the world's actor store last reported.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Resource)]
pub struct LocalPlayerDeath(pub bool);

/// Shows the local death in third person, except in the Java 1.7 animation mode, which keeps
/// Java's first-person death roll. Then cycles perspective when the routed action is pressed
/// outside freelook and the death view.
pub fn update_perspective(
    input: crate::observations::InputObservation<'_>,
    local_player_dead: bool,
    body_rotation: Quat,
    mut settings: ResMut<CameraSettingsAuthority>,
) {
    let death_view = local_player_dead && !settings.feel().java_animations;
    if settings.death_view() != death_view {
        settings.set_death_view(death_view.then_some(body_rotation));
    }
    if !input.phase(Action::CyclePerspective).pressed
        || (input.phase(Action::Freelook).held && !settings.freelook_denied)
        || settings.death_view()
    {
        return;
    }
    settings.cycle_perspective();
}

/// Applies routed look deltas with the camera pitch bounds.
pub fn look_angles(yaw: f32, pitch: f32, mouse_delta: Vec2, sensitivity: Vec2) -> (f32, f32) {
    let yaw = yaw - mouse_delta.x * sensitivity.x;
    let pitch = (pitch - mouse_delta.y * sensitivity.y).clamp(-PITCH_LIMIT, PITCH_LIMIT);
    (yaw, pitch)
}

/// Requires focused and captured gameplay input.
pub fn input_is_active(window: &Window, cursor: &CursorOptions) -> bool {
    window.focused && cursor.grab_mode == CursorGrabMode::Locked && !cursor.visible
}

/// Routes device-scaled look input through freelook and the selected server rig.
///
/// `window_width` is the primary window's width in physical pixels, which scales mouse look.
#[allow(clippy::too_many_arguments)]
pub fn update_look(
    gyro: Vec2,
    gyro_damping: f32,
    spyglass: (f32, Option<Res<fov::CameraFovInputs>>),
    window_width: u32,
    input: crate::observations::InputObservation<'_>,
    input_locks: protocol::ClientInputLocks,
    auto_fly: Res<AutoFly>,
    mut settings: ResMut<CameraSettingsAuthority>,
    time: Res<Time>,
    mut smoother: ResMut<look::LookSmoother>,
    mut view: ResMut<LocalViewPose>,
    mut server: Option<ResMut<ServerCameraView>>,
) {
    let death_view = settings.death_view();
    let camera_locked = input_locks.blocks(protocol::ClientInputLock::Camera);
    let user_held = input.phase(Action::Freelook).held && !settings.freelook_denied;
    let held = (user_held || settings.captures_look())
        && (!camera_locked || settings.freelook)
        && !auto_fly.presentation_paused()
        && !death_view;
    if settings.freelook != held {
        smoother.reset();
    }
    settings.freelook = held;
    view.set_freelook(held);
    if death_view {
        smoother.reset();
        return;
    }
    if camera_locked || auto_fly.presentation_paused() {
        return;
    }
    let mode = input
        .snapshot()
        .map_or(semantic_input::InputMode::KeyboardMouse, |snapshot| {
            snapshot.input_mode
        });
    let dt = time.delta_secs();
    let look_delta = Vec2::from_array(input.look_delta());
    let turned = match mode {
        semantic_input::InputMode::KeyboardMouse => {
            look::mouse_turn_degrees(look_delta, window_width, settings.game_sensitivity())
        }
        semantic_input::InputMode::GamePad => {
            look::gamepad_turn_degrees(look_delta, dt, settings.gamepad_game_sensitivity())
        }
        semantic_input::InputMode::Touch => {
            look_delta * look::touch_degrees_per_routed_unit(settings.feel().touch_look_sensitivity)
        }
    };
    let degrees = if settings.feel().cinematic_camera {
        smoother.filter(turned, dt)
    } else {
        smoother.reset();
        turned
    };
    if degrees == Vec2::ZERO && gyro == Vec2::ZERO {
        return;
    }

    let (yaw, pitch, roll) = view.look_rotation().to_euler(EulerRot::YXZ);
    let degrees = degrees * settings.look_scale();
    let (damping, facts) = spyglass;
    let scoped = facts.as_ref().is_some_and(|facts| facts.spyglass_scoping);
    let degrees = look::spyglass_turn_delta(degrees, scoped, damping)
        + look::spyglass_turn_delta(gyro * settings.look_scale(), scoped, gyro_damping);
    let turn = Vec2::new(degrees.x.to_radians(), degrees.y.to_radians());
    // Front-camera polar inversion and reversed forward cancel in actor space;
    // LocalViewPose retains actor yaw.
    let server_rotation = server
        .as_deref_mut()
        .and_then(|server| server.apply_look_delta(-turn));
    let (yaw, pitch) = look_angles(yaw, pitch, turn, Vec2::ONE);
    if let Some(rotation) = server_rotation {
        view.set_look_rotation(rotation);
    } else {
        view.turn_look_rotation(Quat::from_euler(EulerRot::YXZ, yaw, pitch, roll), -turn.x);
    }
}

/// Advances acceptance movement or the local non-physics fly camera.
#[cfg(feature = "developer-control")]
#[allow(
    clippy::too_many_arguments,
    reason = "Input permissions and independently scheduled resources have separate owners."
)]
pub fn update_movement(
    input: crate::observations::InputObservation<'_>,
    input_locks: protocol::ClientInputLocks,
    time: Res<Time>,
    mut auto_fly: ResMut<AutoFly>,
    local_physics: Option<&dyn crate::observations::PhysicsObservation>,
    camera: Single<&FlyCamera>,
    settings: Res<CameraSettingsAuthority>,
    mut view: ResMut<LocalViewPose>,
) {
    if auto_fly.presentation_paused() {
        return;
    }
    if auto_fly.enabled() {
        let externally_moved = auto_fly
            .last_path_position
            .is_some_and(|last| last.distance_squared(view.eye_translation()) > 0.01);
        if externally_moved || auto_fly.path_anchor.is_none() {
            auto_fly.path_anchor = Some(view.eye_translation());
            auto_fly.elapsed_seconds = 0.0;
        }
        auto_fly.elapsed_seconds =
            (auto_fly.elapsed_seconds + time.delta_secs()).rem_euclid(AUTO_FLY_PERIOD_SECONDS);
        let next = auto_fly.path_anchor.expect("auto-fly anchor initialized")
            + auto_fly_offset(auto_fly.elapsed_seconds);
        view.set_eye_translation(next);
        if let Some(target) = auto_fly.look_target {
            view.set_rotation(look_at_target(next, target));
        }
        auto_fly.last_path_position = Some(next);
        return;
    }

    if local_physics.is_some_and(|physics| physics.is_active()) || settings.captures_movement() {
        return;
    }

    let movement = input_locks.movement(input.movement());
    let axes = Vec3::new(
        movement[0],
        f32::from(u8::from(
            input.phase(Action::Jump).held && !input_locks.blocks(protocol::ClientInputLock::Jump),
        )) - f32::from(u8::from(
            input.phase(Action::Sneak).held
                && !input_locks.blocks(protocol::ClientInputLock::Sneak),
        )),
        movement[1],
    );
    let axes = axes.normalize_or_zero();
    if axes == Vec3::ZERO {
        return;
    }

    let (yaw, _, _) = view.rotation().to_euler(EulerRot::YXZ);
    let yaw_rotation = Quat::from_rotation_y(yaw);
    let right = yaw_rotation * Vec3::X;
    let forward = yaw_rotation * Vec3::NEG_Z;
    let direction = (right * axes.x + Vec3::Y * axes.y + forward * axes.z).normalize_or_zero();
    let next = view.eye_translation() + direction * camera.speed * time.delta_secs();
    view.set_eye_translation(next);
}

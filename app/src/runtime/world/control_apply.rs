use bevy::log::info;
use client_world::CommittedControlEvent;

use client_presentation::camera::CameraSettingsAuthority;
use client_presentation::local_player::LocalViewPose;
use session_world::bedrock_camera_rotation;

/// A local-player MovePlayer rotation offered to granted mods, in Bedrock degrees.
pub(crate) struct MovePlayerRotation {
    pub mode: protocol::MovePlayerMode,
    pub server: [f32; 2],
    pub presented: [f32; 2],
}

/// Builds the rotation handler shared by aim-only and spatial controls.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn rotation_filter(
    mut mods: Option<&mut crate::modding::ModRuntime>,
) -> impl FnMut(MovePlayerRotation) -> Option<[f32; 2]> + '_ {
    move |rotation| crate::modding::handle_move_player_rotation(mods.as_deref_mut(), rotation)
}

/// Supplies the rotation handler when mods are unavailable.
#[cfg(target_arch = "wasm32")]
pub(super) fn rotation_filter() -> impl FnMut(MovePlayerRotation) -> Option<[f32; 2]> {
    |_| None
}

/// How far a corrected boat may sit from the rider's eye, horizontally, for the view to stay
/// continuous through the correction.
const VEHICLE_CORRECTION_CONTINUOUS_BLOCKS: f32 = 2.0;

/// Applies one committed local-player control event to the view pose, camera
/// authority, and pending spawn anchor.
///
/// MovePlayer owns rotation, which `rotation_filter` may replace; position follows the
/// server except for rotation-only moves, which take [`apply_committed_aim`].
/// Prediction corrections only reconcile movement.
pub(crate) fn apply_committed_control(
    control: CommittedControlEvent,
    view: &mut LocalViewPose,
    camera_settings: &mut CameraSettingsAuthority,
    pending_surface_spawn: &mut Option<[i32; 2]>,
    rotation_filter: &mut dyn FnMut(MovePlayerRotation) -> Option<[f32; 2]>,
) {
    let resolved = match control {
        CommittedControlEvent::LocalActorMove {
            aim: [yaw, pitch],
            resolved,
            ..
        } => {
            view.set_rotation(bedrock_camera_rotation(yaw, pitch));
            resolved
        }
        CommittedControlEvent::MovePlayer {
            movement, resolved, ..
        } => {
            info!(
                runtime_id = movement.runtime_id,
                position = ?movement.position,
                "applying committed local MovePlayer"
            );
            apply_move_player_rotation(&movement, view, rotation_filter);
            resolved
        }
        CommittedControlEvent::PlayerMovementCorrection {
            correction,
            resolved,
            ..
        } => {
            info!(
                tick = correction.tick,
                position = ?correction.position,
                "applying committed server-authoritative movement correction"
            );
            resolved
        }
        CommittedControlEvent::ChangeDimension { resolved, .. } => {
            camera_settings.reset_perspective();
            view.set_freelook(false);
            resolved
        }
        CommittedControlEvent::Respawn {
            respawn, resolved, ..
        } => {
            gameplay::respawn::log_respawn(respawn);
            if !respawn.ready_to_spawn() {
                return;
            }
            resolved
        }
        // The rider snapped to its corrected seat; the view keeps its position source. A boat
        // the server nudges a little leaves the view continuous, so its motion history, such as
        // the hand's sway, carries on; one it moves far restarts that history.
        CommittedControlEvent::VehicleMovementCorrection { correction, .. } => {
            let eye = view.eye_translation();
            let apart = (correction.position[0] - eye.x).hypot(correction.position[2] - eye.z);
            if apart.is_nan() || apart > VEHICLE_CORRECTION_CONTINUOUS_BLOCKS {
                view.reanchor_camera();
            }
            return;
        }
        CommittedControlEvent::SetTime { .. }
        | CommittedControlEvent::DimensionChangeAck { .. }
        | CommittedControlEvent::WorldClocks { .. }
        | CommittedControlEvent::DaylightCycle { .. }
        | CommittedControlEvent::WeatherCycle { .. }
        | CommittedControlEvent::Weather { .. }
        | CommittedControlEvent::LocalMovementEffect { .. }
        | CommittedControlEvent::LocalMovementSpeed { .. }
        | CommittedControlEvent::LocalMovementFlags { .. }
        | CommittedControlEvent::LocalGameMode { .. }
        | CommittedControlEvent::NetworkStackLatency { .. }
        | CommittedControlEvent::LocalActorMotion { .. }
        | CommittedControlEvent::LocalMovementBoost { .. }
        | CommittedControlEvent::LocalDeath { .. }
        | CommittedControlEvent::LocalHurt { .. }
        | CommittedControlEvent::PlayerListChanged { .. }
        | CommittedControlEvent::ClientInputLocks { .. } => return,
    };
    view.reanchor_camera();
    view.set_eye_translation(bevy::prelude::Vec3::from_array(resolved.position));
    *pending_surface_spawn = resolved.surface_anchor;
}

/// Applies the aim of a server move that keeps the eye and camera history.
///
/// An eased actor move gives physics its unfiltered aim.
/// A Normal move gives physics the target and leaves the view continuous. A rotation-only
/// move turns the view at once. As in Bedrock, an in-flight ease keeps its own target and
/// overrides that turn; only a replacement from `rotation_filter` retargets it.
pub(crate) fn apply_committed_aim(
    control: CommittedControlEvent,
    view: &mut LocalViewPose,
    physics: &mut gameplay::movement::LocalPhysicsController,
    rotation_filter: &mut dyn FnMut(MovePlayerRotation) -> Option<[f32; 2]>,
) {
    let movement = match control {
        CommittedControlEvent::MovePlayer { movement, .. } => movement,
        CommittedControlEvent::LocalActorMove { aim, .. } => {
            physics.set_server_movement_lerp_rotation(aim);
            return;
        }
        _ => return,
    };
    let target = if movement.mode.is_rotation_only() {
        apply_move_player_rotation(&movement, view, rotation_filter)
            .filter(|applied| *applied != [movement.yaw, movement.pitch])
    } else {
        filtered_move_player_rotation(&movement, view, rotation_filter)
    };
    if let Some(target) = target {
        physics.set_server_movement_lerp_rotation(target);
    }
}

/// MovePlayer owns the view rotation, which `rotation_filter` may replace; returns the
/// rotation the view took.
fn apply_move_player_rotation(
    movement: &protocol::MovePlayerEvent,
    view: &mut LocalViewPose,
    rotation_filter: &mut dyn FnMut(MovePlayerRotation) -> Option<[f32; 2]>,
) -> Option<[f32; 2]> {
    let applied = filtered_move_player_rotation(movement, view, rotation_filter)?;
    if applied != bedrock_view_degrees(view.rotation()) {
        view.set_rotation(bedrock_camera_rotation(applied[0], applied[1]));
    }
    Some(applied)
}

/// Offers valid server aim to mods and returns the selected target in Bedrock degrees.
fn filtered_move_player_rotation(
    movement: &protocol::MovePlayerEvent,
    view: &LocalViewPose,
    rotation_filter: &mut dyn FnMut(MovePlayerRotation) -> Option<[f32; 2]>,
) -> Option<[f32; 2]> {
    if movement.yaw.is_finite() && movement.pitch.is_finite() {
        // Vanilla levels the view on a reset, whatever pitch the packet carries.
        let pitch = if movement.mode == protocol::MovePlayerMode::Reset {
            0.0
        } else {
            movement.pitch
        };
        let presented = bedrock_view_degrees(view.rotation());
        let applied = rotation_filter(MovePlayerRotation {
            mode: movement.mode,
            server: [movement.yaw, pitch],
            presented,
        })
        .unwrap_or([movement.yaw, pitch]);
        Some(applied)
    } else {
        None
    }
}

/// Bedrock yaw and pitch degrees of a view rotation; the inverse of [`bedrock_camera_rotation`].
fn bedrock_view_degrees(rotation: bevy::prelude::Quat) -> [f32; 2] {
    let (yaw, pitch, _) = rotation.to_euler(bevy::prelude::EulerRot::YXZ);
    [
        (180.0 - yaw.to_degrees()).rem_euclid(360.0),
        -pitch.to_degrees(),
    ]
}

#[cfg(test)]
mod tests {
    use bevy::prelude::{EulerRot, Quat, Vec3};
    use {
        super::*, client_presentation::camera::CameraSettingsAuthority,
        client_presentation::local_player::LocalViewPose,
    };

    /// Passes every control through unchanged, as a client without teleport filters does.
    fn server_rotation(_: MovePlayerRotation) -> Option<[f32; 2]> {
        None
    }

    /// Empty resident terrain keeps the aim test independent of chunk fixtures.
    struct Air;

    impl sim::CollisionWorld for Air {
        fn collision_boxes(
            &self,
            _: sim::Aabb,
        ) -> Result<sim::CollisionQuery<Vec<sim::Aabb>>, sim::WorldQueryError> {
            Ok(sim::CollisionQuery::synthetic(Vec::new()))
        }
    }

    #[test]
    fn aim_only_control_keeps_the_view_and_eases_the_filtered_target() {
        for replacement in [None, Some([60.0, 15.0])] {
            let position = [0.5, 2.620_01, 0.5];
            let mut view = LocalViewPose::new(
                Vec3::from_array(position),
                bedrock_camera_rotation(0.0, 0.0),
            );
            let mut physics = gameplay::movement::LocalPhysicsController::default();
            physics.reanchor_network_position(position, 100, true);
            assert!(physics.start_server_movement_lerp(position, true, Default::default(), &Air));
            let before_rotation = view.rotation();
            let before_epoch = view.camera_reanchor_epoch();
            let mut offered = None;
            apply_committed_aim(
                CommittedControlEvent::MovePlayer {
                    sequence: 1,
                    riding_actor_resolved: false,
                    source_cohort: None,
                    movement: protocol::MovePlayerEvent {
                        position,
                        yaw: 90.0,
                        pitch: 30.0,
                        mode: protocol::MovePlayerMode::Normal,
                        ..Default::default()
                    },
                    resolved: client_world::ResolvedServerPosition {
                        position,
                        surface_anchor: None,
                    },
                },
                &mut view,
                &mut physics,
                &mut |rotation| {
                    offered = Some(rotation.server);
                    replacement
                },
            );
            assert_eq!(offered, Some([90.0, 30.0]));
            assert_eq!(view.rotation(), before_rotation);
            assert_eq!(view.camera_reanchor_epoch(), before_epoch);
            assert_eq!(view.eye_translation(), Vec3::from_array(position));
            let frame = physics.advance(
                simulation_clock::TICK_DURATION,
                sim::MovementInput::default(),
                &Air,
            );
            assert!(frame.blocked.is_none(), "{:?}", frame.blocked);
            let target = replacement.unwrap_or([90.0, 30.0]);
            assert_eq!(frame.samples[0].yaw, target[0] / 3.0);
            assert_eq!(frame.samples[0].pitch, target[1] / 3.0);
        }
    }

    #[test]
    fn rotation_filter_replaces_only_rotation_and_always_reconciles_position() {
        use protocol::MovePlayerMode::*;
        let aim = Quat::from_euler(EulerRot::YXZ, 0.35, -0.2, 0.0);
        for enabled in [false, true] {
            for mode in [Normal, Reset, Teleport, Unknown(9)] {
                let server_pitch = if mode == Reset { 0.0 } else { 15.0 };
                let mut view = LocalViewPose::new(Vec3::ZERO, aim);
                let mut settings = CameraSettingsAuthority::default();
                let mut offered = None;
                let mut keep_teleport_aim = |rotation: MovePlayerRotation| {
                    offered = Some((rotation.mode, rotation.server));
                    (enabled && rotation.mode == Teleport).then_some(rotation.presented)
                };
                let previous_epoch = view.camera_reanchor_epoch();
                let mut anchor = None;
                apply_committed_control(
                    CommittedControlEvent::MovePlayer {
                        sequence: 1,
                        riding_actor_resolved: false,
                        source_cohort: None,
                        movement: protocol::MovePlayerEvent {
                            yaw: 90.0,
                            pitch: 15.0,
                            mode,
                            ..Default::default()
                        },
                        resolved: client_world::ResolvedServerPosition {
                            position: [3.0, 64.0, 8.0],
                            surface_anchor: Some([3, 8]),
                        },
                    },
                    &mut view,
                    &mut settings,
                    &mut anchor,
                    &mut keep_teleport_aim,
                );
                assert_eq!(offered, Some((mode, [90.0, server_pitch])));
                assert_ne!(view.camera_reanchor_epoch(), previous_epoch);
                assert_eq!(view.eye_translation(), Vec3::new(3.0, 64.0, 8.0));
                assert_eq!(anchor, Some([3, 8]));
                let expected = if enabled && mode == Teleport {
                    aim
                } else {
                    bedrock_camera_rotation(90.0, server_pitch)
                };
                assert!(view.rotation().abs_diff_eq(expected, 0.0001));
            }
        }
    }

    #[test]
    fn an_actor_move_turns_the_view_when_placed_and_the_physical_aim_when_eased() {
        let position = [0.5, 2.620_01, 0.5];
        let control = CommittedControlEvent::LocalActorMove {
            sequence: 1,
            movement: protocol::ActorMoveEvent {
                dimension: 0,
                runtime_id: 1,
                position: [None; 3],
                position_origin: protocol::ActorPositionOrigin::NetworkOffset,
                pitch: None,
                yaw: None,
                head_yaw: None,
                on_ground: Some(true),
                teleported: false,
                force_local_move: true,
                player_mode: None,
                source_tick: None,
                interpolation: Default::default(),
            },
            aim: [90.0, 30.0],
            resolved: client_world::ResolvedServerPosition {
                position,
                surface_anchor: None,
            },
        };
        let facing = bedrock_camera_rotation(0.0, 0.0);
        let mut view = LocalViewPose::new(Vec3::from_array(position), facing);
        let mut physics = gameplay::movement::LocalPhysicsController::default();
        physics.reanchor_network_position(position, 100, true);
        assert!(physics.start_server_movement_lerp(position, true, Default::default(), &Air));
        apply_committed_aim(control, &mut view, &mut physics, &mut server_rotation);
        assert_eq!(view.rotation(), facing);
        let frame = physics.advance(
            simulation_clock::TICK_DURATION,
            sim::MovementInput::default(),
            &Air,
        );
        assert_eq!([frame.samples[0].yaw, frame.samples[0].pitch], [30.0, 10.0]);
        apply_committed_control(
            control,
            &mut view,
            &mut CameraSettingsAuthority::default(),
            &mut None,
            &mut server_rotation,
        );
        assert!(
            view.rotation()
                .abs_diff_eq(bedrock_camera_rotation(90.0, 30.0), 0.0001)
        );
    }

    #[test]
    fn a_rotation_only_move_turns_the_filtered_view_without_moving_the_eye() {
        for replacement in [None, Some([120.0, 45.0])] {
            let eye = Vec3::new(1.0, 2.0, 3.0);
            let mut view = LocalViewPose::new(eye, bedrock_camera_rotation(30.0, -10.0));
            let previous_epoch = view.camera_reanchor_epoch();
            let mut physics = gameplay::movement::LocalPhysicsController::default();
            physics.reanchor_network_position(eye.to_array(), 100, true);
            assert!(physics.start_server_movement_lerp(
                eye.to_array(),
                true,
                Default::default(),
                &Air
            ));
            let ease_target = [60.0, 20.0];
            physics.set_server_movement_lerp_rotation(ease_target);
            let mut offered = None;
            apply_committed_aim(
                CommittedControlEvent::MovePlayer {
                    sequence: 1,
                    riding_actor_resolved: false,
                    source_cohort: None,
                    movement: protocol::MovePlayerEvent {
                        yaw: 90.0,
                        pitch: 15.0,
                        mode: protocol::MovePlayerMode::Rotation,
                        ..Default::default()
                    },
                    resolved: client_world::ResolvedServerPosition {
                        position: [40.0, 64.0, 40.0],
                        surface_anchor: Some([40, 40]),
                    },
                },
                &mut view,
                &mut physics,
                &mut |rotation| {
                    offered = Some((rotation.mode, rotation.server));
                    replacement
                },
            );
            assert_eq!(
                offered,
                Some((protocol::MovePlayerMode::Rotation, [90.0, 15.0]))
            );
            let [yaw, pitch] = replacement.unwrap_or([90.0, 15.0]);
            assert!(
                view.rotation()
                    .abs_diff_eq(bedrock_camera_rotation(yaw, pitch), 0.0001)
            );
            assert_eq!(view.eye_translation(), eye);
            assert_eq!(view.camera_reanchor_epoch(), previous_epoch);
            // The running ease lands on its own target unless a filter chose the rotation.
            let frame = physics.advance(
                simulation_clock::TICK_DURATION * client_world::ACTOR_INTERPOLATION_TICKS,
                sim::MovementInput::default(),
                &Air,
            );
            assert!(frame.blocked.is_none(), "{:?}", frame.blocked);
            let landed = frame.samples.last().unwrap();
            assert_eq!(
                [landed.yaw, landed.pitch],
                replacement.unwrap_or(ease_target)
            );
        }
    }

    #[test]
    fn a_replacement_rotation_turns_the_view_and_presented_matches_the_server_convention() {
        let mut view = LocalViewPose::new(Vec3::ZERO, bedrock_camera_rotation(30.0, -10.0));
        let mut settings = CameraSettingsAuthority::default();
        let mut presented = None;
        apply_committed_control(
            CommittedControlEvent::MovePlayer {
                sequence: 1,
                riding_actor_resolved: false,
                source_cohort: None,
                movement: protocol::MovePlayerEvent {
                    yaw: 90.0,
                    pitch: 15.0,
                    mode: protocol::MovePlayerMode::Teleport,
                    ..Default::default()
                },
                resolved: client_world::ResolvedServerPosition {
                    position: [3.0, 64.0, 8.0],
                    surface_anchor: None,
                },
            },
            &mut view,
            &mut settings,
            &mut None,
            &mut |rotation| {
                presented = Some(rotation.presented);
                Some([200.0, 45.0])
            },
        );
        let [yaw, pitch] = presented.unwrap();
        assert!((yaw - 30.0).abs() < 0.001 && (pitch + 10.0).abs() < 0.001);
        assert!(
            view.rotation()
                .abs_diff_eq(bedrock_camera_rotation(200.0, 45.0), 0.0001)
        );
    }

    #[test]
    fn a_dimension_change_reanchors_the_camera_at_the_resolved_position() {
        let mut settings = CameraSettingsAuthority::default();
        let mut view = LocalViewPose::default();
        let previous_epoch = view.camera_reanchor_epoch();
        let mut anchor = None;
        apply_committed_control(
            CommittedControlEvent::ChangeDimension {
                sequence: 1,
                change: protocol::ChangeDimensionEvent {
                    dimension: 1,
                    ..Default::default()
                },
                resolved: client_world::ResolvedServerPosition {
                    position: [3.0, 64.0, 8.0],
                    surface_anchor: Some([3, 8]),
                },
            },
            &mut view,
            &mut settings,
            &mut anchor,
            &mut server_rotation,
        );
        assert_ne!(view.camera_reanchor_epoch(), previous_epoch);
        assert_eq!(view.eye_translation(), Vec3::new(3.0, 64.0, 8.0));
        assert_eq!(anchor, Some([3, 8]));
    }
    #[test]
    fn a_vehicle_snap_reanchors_camera_history_without_moving_the_eye() {
        let mut settings = CameraSettingsAuthority::default();
        let mut view = LocalViewPose::new(Vec3::new(1.0, 2.0, 3.0), Quat::IDENTITY);
        let previous_epoch = view.camera_reanchor_epoch();
        let mut anchor = None;
        apply_committed_control(
            CommittedControlEvent::VehicleMovementCorrection {
                sequence: 1,
                correction: protocol::PlayerMovementCorrectionEvent {
                    position: [40.0, 64.0, 40.0],
                    delta: [0.0; 3],
                    pitch: 0.0,
                    yaw: 0.0,
                    subject: protocol::MovementCorrectionSubject::Vehicle,
                    on_ground: false,
                    tick: 5,
                    vehicle_angular_velocity: None,
                },
                vehicle_runtime_id: 7,
                vehicle_revision: client_world::VehicleRevision { pose: 0, motion: 0 },
            },
            &mut view,
            &mut settings,
            &mut anchor,
            &mut server_rotation,
        );
        assert_ne!(view.camera_reanchor_epoch(), previous_epoch);
        assert_eq!(view.eye_translation(), Vec3::new(1.0, 2.0, 3.0));
        assert_eq!(anchor, None);
    }

    /// A boat the server nudges leaves the view continuous, so the hand's sway and the camera's
    /// motion history are not restarted at every correction.
    #[test]
    fn a_small_vehicle_correction_keeps_the_camera_motion_history() {
        let mut settings = CameraSettingsAuthority::default();
        let mut view = LocalViewPose::new(Vec3::new(1.0, 2.0, 3.0), Quat::IDENTITY);
        let previous_epoch = view.camera_reanchor_epoch();
        let mut anchor = None;
        apply_committed_control(
            CommittedControlEvent::VehicleMovementCorrection {
                sequence: 1,
                correction: protocol::PlayerMovementCorrectionEvent {
                    position: [1.3, 0.6, 3.2],
                    delta: [0.0; 3],
                    pitch: 0.0,
                    yaw: 0.0,
                    subject: protocol::MovementCorrectionSubject::Vehicle,
                    on_ground: false,
                    tick: 5,
                    vehicle_angular_velocity: None,
                },
                vehicle_runtime_id: 7,
                vehicle_revision: client_world::VehicleRevision { pose: 0, motion: 0 },
            },
            &mut view,
            &mut settings,
            &mut anchor,
            &mut server_rotation,
        );
        assert_eq!(view.camera_reanchor_epoch(), previous_epoch);
    }

    #[test]
    fn only_ready_respawn_reanchors_camera_motion_history() {
        let mut settings = CameraSettingsAuthority::default();
        let mut view = LocalViewPose::default();
        let mut anchor = None;
        for state in [0, 1] {
            let previous_epoch = view.camera_reanchor_epoch();
            apply_committed_control(
                CommittedControlEvent::Respawn {
                    sequence: u64::from(state) + 1,
                    respawn: protocol::RespawnEvent {
                        state,
                        position: [3.0, 64.0, 8.0],
                        runtime_entity_id: 1,
                    },
                    resolved: client_world::ResolvedServerPosition {
                        position: [3.0, 64.0, 8.0],
                        surface_anchor: None,
                    },
                },
                &mut view,
                &mut settings,
                &mut anchor,
                &mut server_rotation,
            );
            assert_eq!(view.camera_reanchor_epoch() != previous_epoch, state == 1);
        }
    }
}

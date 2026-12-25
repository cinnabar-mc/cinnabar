#[test]
fn frozen_local_player_frame_samples_pose_and_interaction_identity_atomically() {
    let sample = frozen_local_player_sample();
    let expected = sample.clone();
    let mut carrier = LocalPlayerFrameCarrier::default();

    carrier.publish(sample).unwrap();

    let frozen = carrier.snapshot().expect("one frozen local-player frame");
    assert_eq!(frozen.session_generation(), expected.session_generation);
    assert_eq!(frozen.fifo_sequence(), expected.fifo_sequence);
    assert_eq!(frozen.physics_tick(), expected.physics_tick);
    assert_eq!(frozen.pose_generation().get(), 1);
    assert_eq!(frozen.perspective(), expected.perspective);
    assert_eq!(
        frozen.world_collision_identity(),
        &expected.world_collision_identity
    );
    assert_eq!(frozen.pose(), &expected.pose);
    assert_eq!(frozen.eye(), expected.eye);
    assert_eq!(frozen.rotation(), expected.rotation);
    // One step of the look vector's sine table turns the view by under 1e-4 radians.
    assert!(
        frozen
            .direction()
            .abs_diff_eq(expected.rotation * Vec3::NEG_Z, 2.0e-4)
    );
}

#[test]
fn correction_session_and_dimension_resets_invalidate_the_frozen_frame_generation() {
    for reset in [
        LocalPlayerFrameReset::Correction,
        LocalPlayerFrameReset::Session,
        LocalPlayerFrameReset::Dimension,
    ] {
        let mut carrier = LocalPlayerFrameCarrier::default();
        let sample = frozen_local_player_sample();
        carrier.publish(sample.clone()).unwrap();
        let stale_generation = carrier.snapshot().unwrap().pose_generation();

        carrier.reset(reset);

        assert!(carrier.snapshot().is_none());
        let mut replacement = sample;
        replacement.session_generation = SessionGeneration::new(
            replacement.session_generation.get()
                + u64::from(reset == LocalPlayerFrameReset::Session),
        );
        replacement.fifo_sequence = FifoSequence::new(replacement.fifo_sequence.get() + 1);
        replacement.physics_tick = PhysicsTick::new(replacement.physics_tick.get() + 1);
        carrier.publish(replacement).unwrap();
        assert!(carrier.snapshot().unwrap().pose_generation() > stale_generation);
    }
}

#[test]
fn committed_movement_correction_preserves_local_rotation() {
    let correction = PlayerMovementCorrectionEvent {
        position: [27.5, 111.0, 91.5],
        delta: [0.25, -0.5, 0.75],
        pitch: -15.0,
        yaw: 90.0,
        subject: protocol::MovementCorrectionSubject::Player,
        on_ground: true,
        tick: 55,
        vehicle_angular_velocity: None,
    };
    let local_rotation = Quat::from_euler(bevy::math::EulerRot::YXZ, 0.35, -0.2, 0.0);
    let mut view = LocalViewPose::new(Vec3::ZERO, local_rotation);
    let mut settings = CameraSettingsAuthority::default();
    let mut pending_surface_spawn = Some([3, 4]);

    apply_committed_control(
        CommittedControlEvent::PlayerMovementCorrection {
            sequence: 7,
            correction,
            resolved: client_world::ResolvedServerPosition {
                position: correction.position,
                surface_anchor: None,
            },
        },
        &mut view,
        &mut settings,
        &mut pending_surface_spawn,
        &mut |_| None,
    );

    assert_eq!(view.eye_translation(), Vec3::new(27.5, 111.0, 91.5));
    assert!(view.rotation().abs_diff_eq(local_rotation, 0.0001));
    assert_eq!(pending_surface_spawn, None);
}

#[test]
fn committed_correction_ignores_non_finite_rotation_defensively() {
    let correction = PlayerMovementCorrectionEvent {
        position: [1.0, 2.0, 3.0],
        delta: [0.0; 3],
        pitch: f32::NAN,
        yaw: 45.0,
        subject: protocol::MovementCorrectionSubject::Player,
        on_ground: true,
        tick: 9,
        vehicle_angular_velocity: None,
    };
    let local_rotation = Quat::from_euler(bevy::math::EulerRot::YXZ, 0.35, -0.2, 0.0);
    let mut view = LocalViewPose::new(Vec3::ZERO, local_rotation);
    let mut settings = CameraSettingsAuthority::default();
    let mut pending_surface_spawn = None;

    apply_committed_control(
        CommittedControlEvent::PlayerMovementCorrection {
            sequence: 8,
            correction,
            resolved: client_world::ResolvedServerPosition {
                position: correction.position,
                surface_anchor: None,
            },
        },
        &mut view,
        &mut settings,
        &mut pending_surface_spawn,
        &mut |_| None,
    );

    assert!(view.rotation().abs_diff_eq(local_rotation, 0.0001));
}

#[test]
fn committed_correction_offsets_only_the_third_person_view() {
    let correction = PlayerMovementCorrectionEvent {
        position: [12.0, 72.62, -8.0],
        delta: [0.0; 3],
        pitch: 10.0,
        yaw: 135.0,
        subject: protocol::MovementCorrectionSubject::Player,
        on_ground: true,
        tick: 91,
        vehicle_angular_velocity: None,
    };
    let mut view = LocalViewPose::default();
    let mut settings = CameraSettingsAuthority::default();
    let mut pending_surface_spawn = None;

    apply_committed_control(
        CommittedControlEvent::PlayerMovementCorrection {
            sequence: 12,
            correction,
            resolved: client_world::ResolvedServerPosition {
                position: correction.position,
                surface_anchor: None,
            },
        },
        &mut view,
        &mut settings,
        &mut pending_surface_spawn,
        &mut |_| None,
    );

    let subject = Vec3::from_array(correction.position);
    let camera = perspective_pose(
        view.eye_translation(),
        view.rotation(),
        semantic_input::PerspectiveMode::ThirdPersonBack,
    );
    assert_eq!(view.eye_translation(), subject);
    assert!((camera.translation.distance(subject) - 4.0).abs() < 1.0e-5);
    assert_eq!(pending_surface_spawn, None);
}

#[test]
fn interaction_origin_consumes_and_invalidates_with_the_atomic_local_player_frame() {
    for perspective in [
        semantic_input::PerspectiveMode::FirstPerson,
        semantic_input::PerspectiveMode::ThirdPersonBack,
        semantic_input::PerspectiveMode::ThirdPersonFront,
    ] {
        let sample = frozen_local_player_sample_for(perspective);
        let mut frame = LocalPlayerFrameCarrier::default();
        frame.publish(sample.clone()).unwrap();
        let frozen = frame.snapshot().unwrap();
        let camera = CameraPose::new(sample.pose);
        let mut interaction = InteractionOriginSnapshot::default();

        assert!(interaction.outbound_ray().is_none());
        interaction.publish_from_local_player_frame(&frame);

        let outbound = interaction
            .outbound_ray()
            .expect("one atomic interaction/outbound ray");
        assert_eq!(outbound.session_generation(), frozen.session_generation());
        assert_eq!(outbound.fifo_sequence(), frozen.fifo_sequence());
        assert_eq!(outbound.physics_tick(), frozen.physics_tick());
        assert_eq!(outbound.pose_generation(), frozen.pose_generation());
        assert_eq!(outbound.perspective(), frozen.perspective());
        assert_eq!(
            outbound.world_collision_identity(),
            frozen.world_collision_identity()
        );
        assert_eq!(outbound.origin(), frozen.eye());
        assert!(outbound.direction().abs_diff_eq(frozen.direction(), 1.0e-6));
        assert!(
            interaction
                .outbound_ray_for_authority(
                    frozen.session_generation(),
                    frozen.fifo_sequence(),
                    frozen.physics_tick(),
                    frozen.pose_generation(),
                    frozen.world_collision_identity(),
                )
                .is_some()
        );
        assert!(
            interaction
                .outbound_ray_for_authority(
                    SessionGeneration::new(frozen.session_generation().get() + 1),
                    frozen.fifo_sequence(),
                    frozen.physics_tick(),
                    frozen.pose_generation(),
                    frozen.world_collision_identity(),
                )
                .is_none()
        );
        assert!(
            interaction
                .outbound_ray_for_authority(
                    frozen.session_generation(),
                    FifoSequence::new(frozen.fifo_sequence().get() + 1),
                    frozen.physics_tick(),
                    frozen.pose_generation(),
                    frozen.world_collision_identity(),
                )
                .is_none()
        );
        assert!(
            interaction
                .outbound_ray_for_authority(
                    frozen.session_generation(),
                    frozen.fifo_sequence(),
                    PhysicsTick::new(frozen.physics_tick().get() + 1),
                    frozen.pose_generation(),
                    frozen.world_collision_identity(),
                )
                .is_none()
        );
        assert!(
            interaction
                .outbound_ray_for_authority(
                    frozen.session_generation(),
                    frozen.fifo_sequence(),
                    frozen.physics_tick(),
                    PoseGeneration::new(frozen.pose_generation().get() + 1),
                    frozen.world_collision_identity(),
                )
                .is_none()
        );
        let mismatched_world = sim::WorldCollisionIdentity::new(
            sim::CollisionRegistryIdentity {
                protocol: 1001,
                id_space: sim::CollisionIdSpace::Sequential,
                preg_sha256: [0x4b; 32],
            },
            [],
        )
        .unwrap();
        assert!(
            interaction
                .outbound_ray_for_authority(
                    frozen.session_generation(),
                    frozen.fifo_sequence(),
                    frozen.physics_tick(),
                    frozen.pose_generation(),
                    &mismatched_world,
                )
                .is_none()
        );
        if perspective != semantic_input::PerspectiveMode::FirstPerson {
            assert_ne!(outbound.origin(), camera.transform().translation);
        }

        for reset in [
            LocalPlayerFrameReset::Correction,
            LocalPlayerFrameReset::Session,
            LocalPlayerFrameReset::Dimension,
        ] {
            frame.reset(reset);
            interaction.publish_from_local_player_frame(&frame);
            assert!(
                interaction.outbound_ray().is_none(),
                "{reset:?} must invalidate the interaction/outbound ray"
            );
            frame.publish(sample.clone()).unwrap();
            interaction.publish_from_local_player_frame(&frame);
            assert!(interaction.outbound_ray().is_some());
        }
        interaction.invalidate();
        assert!(interaction.outbound_ray().is_none());
    }
}

include!("zeqa_corrections.rs");

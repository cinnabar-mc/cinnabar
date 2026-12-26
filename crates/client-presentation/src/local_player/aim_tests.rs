use super::*;

fn aim(rotation: Quat) -> Vec3 {
    let mut carrier = LocalPlayerFrameCarrier::default();
    carrier
        .publish(LocalPlayerFrameSample {
            session_generation: SessionGeneration::new(1),
            actor_session_id: 1,
            fifo_sequence: FifoSequence::new(1),
            physics_tick: PhysicsTick::new(1),
            perspective: PerspectiveMode::FirstPerson,
            world_collision_identity: sim::CollisionQuery::synthetic(()).identity,
            pose: Transform::default(),
            eye: Vec3::ZERO,
            feet: Vec3::ZERO,
            rotation,
        })
        .unwrap();
    carrier.snapshot().unwrap().direction()
}

#[test]
fn picks_follow_the_quantized_look_vector_of_the_reported_angles() {
    // Sent rotation and the look angles vanilla resolves from it, both (pitch, yaw).
    let (sent, resolved) = ([20.438_202_f32, 0.798_873_9_f32], [20.435_22, 0.796_501_16]);
    let direction = aim(Quat::from_euler(
        EulerRot::YXZ,
        (180.0 - sent[1]).to_radians(),
        -sent[0].to_radians(),
        0.0,
    ));
    let pitch = -direction
        .y
        .atan2(direction.x.hypot(direction.z))
        .to_degrees();
    let yaw = (-direction.x).atan2(direction.z).to_degrees();
    assert!((pitch - resolved[0]).abs() < 1e-4, "{pitch}");
    assert!((yaw - resolved[1]).abs() < 1e-4, "{yaw}");
}

/// An unnormalized pose aims where its published rotation points.
#[test]
fn picks_ignore_the_length_of_the_rotation() {
    let rotation = Quat::from_euler(EulerRot::YXZ, 0.5, -0.4, 0.0);
    assert!(aim(rotation * 1.5).abs_diff_eq(aim(rotation), 1e-5));
}

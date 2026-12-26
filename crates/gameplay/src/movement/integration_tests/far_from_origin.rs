use super::*;

/// Level ground wherever the player stands.
struct EndlessFloor;

impl CollisionWorld for EndlessFloor {
    fn collision_boxes(&self, query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        let floor = Aabb::new(
            Vec3::new(query.min.x - 1.0, 0.0, query.min.z - 1.0),
            Vec3::new(query.max.x + 1.0, 1.0, query.max.z + 1.0),
        );
        Ok(CollisionQuery::synthetic(
            floor
                .intersects(query)
                .then_some(floor)
                .into_iter()
                .collect(),
        ))
    }
}

/// Frames divide a tick's step evenly however far out the player walks. The rounded position
/// can't, because its values out there lie further apart than one frame's step.
#[test]
fn frames_far_from_the_origin_divide_each_tick_evenly_in_the_exact_position() {
    const FRAMES_PER_TICK: u32 = 8;
    let frame = Duration::from_millis(50) / FRAMES_PER_TICK;
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position(
        [150_000.5, 1.0 + protocol::PLAYER_NETWORK_OFFSET, -150_000.5],
        0,
        true,
    );
    let walk = MovementInput {
        forward: 1.0,
        yaw_degrees: 30.0,
        ..MovementInput::default()
    };
    for _ in 0..20 {
        physics.advance(Duration::from_millis(50), walk, &EndlessFloor);
    }
    let mut rounded_unevenness: f64 = 0.0;
    for _ in 0..10 {
        physics.advance(frame, walk, &EndlessFloor);
        let mut exact = vec![physics.exact_render_feet_position().unwrap()];
        let mut rounded = vec![physics.render_feet_position().unwrap().map(f64::from)];
        for _ in 1..FRAMES_PER_TICK - 1 {
            let advanced = physics.advance(frame, walk, &EndlessFloor);
            assert_eq!(advanced.completed_ticks, 0);
            exact.push(physics.exact_render_feet_position().unwrap());
            rounded.push(physics.render_feet_position().unwrap().map(f64::from));
        }
        for (exact, rounded) in exact.iter().zip(&rounded) {
            for axis in 0..3 {
                assert!((exact[axis] - rounded[axis]).abs() <= 1.0 / 64.0);
            }
        }
        assert!(unevenness(&exact) < 1.0e-6, "{exact:?}");
        assert!(exact[1][2] != exact[0][2], "the player walks");
        rounded_unevenness = rounded_unevenness.max(unevenness(&rounded));
        physics.advance(frame, walk, &EndlessFloor);
    }
    assert!(
        rounded_unevenness > 0.01,
        "the rounded position alone must be visibly uneven, {rounded_unevenness}"
    );
}

/// The largest difference between two neighbouring steps, in blocks.
fn unevenness(positions: &[[f64; 3]]) -> f64 {
    positions
        .windows(3)
        .flat_map(|step| (0..3).map(|axis| step[0][axis] - 2.0 * step[1][axis] + step[2][axis]))
        .fold(0.0, |largest, difference| largest.max(difference.abs()))
}

/// The exact eye stands at the drawn eye's height above the exact feet, crouched or not.
#[test]
fn the_exact_eye_keeps_the_rounded_eyes_height() {
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.5, 1.0 + protocol::PLAYER_NETWORK_OFFSET, 0.5], 0, true);
    for sneaking in [false, true, true, false] {
        let input = MovementInput {
            sneaking,
            ..MovementInput::default()
        };
        physics.advance(Duration::from_millis(70), input, &EndlessFloor);
        let exact = physics.exact_render_eye_position().unwrap();
        let rounded = physics.render_eye_position().unwrap();
        for axis in 0..3 {
            assert!((exact[axis] - f64::from(rounded[axis])).abs() < 1.0e-6);
        }
    }
    physics.deactivate();
    assert_eq!(physics.exact_render_eye_position(), None);
}

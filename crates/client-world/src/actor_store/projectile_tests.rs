use super::*;

/// Spawns a projectile with the motion and angles supplied at creation.
fn projectile_store(identifier: &str, velocity: [f32; 3], yaw: f32, pitch: f32) -> ActorStore {
    let ActorEvent::Spawn(mut spawn) = super::tests::entity_spawn(77, 77, identifier, [].into())
    else {
        unreachable!()
    };
    spawn.position = [1.0, 64.0, 2.0];
    spawn.velocity = velocity;
    spawn.yaw = yaw;
    spawn.pitch = pitch;
    let mut store = ActorStore::new(1, 0);
    store.apply(1, 1, ActorEvent::Spawn(spawn));
    store
}

#[test]
fn arrow_faces_spawn_velocity_before_the_first_motion_update() {
    for direction in [1.0, -1.0] {
        let velocity = [direction, direction, 0.0];
        let mut store = projectile_store("minecraft:arrow", velocity, 0.0, 0.0);
        let actor = store.get(77).unwrap();
        let expected = (90.0 * direction, 45.0 * direction);
        assert_eq!((actor.yaw, actor.pitch), expected);
        assert_eq!(actor.previous_pose, actor.current_pose());
        assert_eq!(actor.received_pose, actor.current_pose());
        assert_eq!(actor.position, [1.0, 64.0, 2.0]);
        assert_eq!(actor.velocity, velocity);

        store.advance_interpolation_ticks(1);
        let actor = store.get(77).unwrap();
        assert_eq!((actor.yaw, actor.pitch), expected);
    }
}

#[test]
fn spawn_velocity_preserves_explicit_arrow_angles_and_other_projectiles() {
    for (identifier, yaw, pitch) in [
        ("minecraft:arrow", 30.0, 0.0),
        ("minecraft:arrow", 0.0, -15.0),
        ("minecraft:snowball", 0.0, 0.0),
    ] {
        let store = projectile_store(identifier, [1.0, 1.0, 0.0], yaw, pitch);
        let actor = store.get(77).unwrap();
        assert_eq!((actor.yaw, actor.pitch), (yaw, pitch));
    }
}

#[test]
fn first_arrow_motion_initializes_rotation_without_moving_the_actor() {
    let mut store = projectile_store("minecraft:arrow", [0.0, 0.0, -0.0], 0.0, 0.0);
    let actor = store.get(77).unwrap();
    assert_eq!((actor.yaw, actor.pitch), (0.0, 0.0));
    store.apply_motion(
        2,
        protocol::ActorMotionEvent {
            actor_runtime_id: 77,
            motion: [1.0, 1.0, 0.0],
            tick: 1,
        },
    );
    let actor = store.get(77).unwrap();
    assert_eq!(actor.yaw, 90.0);
    assert_eq!(actor.pitch, 45.0);
    assert_eq!(actor.previous_pose.yaw, actor.yaw);
    assert_eq!(actor.previous_pose.pitch, actor.pitch);
    assert_eq!(actor.position, [1.0, 64.0, 2.0]);
    store.advance_interpolation_ticks(1);
    let actor = store.get(77).unwrap();
    assert_eq!(actor.yaw, 90.0);
    assert_eq!(actor.pitch, 45.0);
}

#[test]
fn later_arrow_motion_keeps_the_existing_rotation() {
    let mut store = projectile_store("minecraft:arrow", [0.0; 3], 0.0, 0.0);
    store.apply_motion(
        2,
        protocol::ActorMotionEvent {
            actor_runtime_id: 77,
            motion: [1.0, 1.0, 0.0],
            tick: 1,
        },
    );
    store.apply_motion(
        3,
        protocol::ActorMotionEvent {
            actor_runtime_id: 77,
            motion: [-1.0, -1.0, 0.0],
            tick: 2,
        },
    );
    let actor = store.get(77).unwrap();
    assert_eq!((actor.yaw, actor.pitch), (90.0, 45.0));
    assert_eq!(actor.velocity, [-1.0, -1.0, 0.0]);
}

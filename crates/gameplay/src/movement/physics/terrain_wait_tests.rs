use std::cell::Cell;

use super::*;
use protocol::PlayerInputFlags;
use semantic_input::{ActionPhase, MovementButtons};

/// Flat ground at y = 0 whose chunks can be missing.
#[derive(Default)]
struct Ground {
    missing: Cell<bool>,
}

impl CollisionWorld for Ground {
    fn collision_boxes(
        &self,
        query: sim::Aabb,
    ) -> Result<sim::CollisionQuery<Vec<sim::Aabb>>, sim::WorldQueryError> {
        if self.missing.get() {
            return Err(sim::WorldQueryError::UnloadedChunk(world::ChunkKey::new(
                0, 0, 0,
            )));
        }
        let floor = sim::Aabb::new(Vec3::new(-64.0, -1.0, -64.0), Vec3::new(64.0, 0.0, 64.0));
        Ok(sim::CollisionQuery {
            value: query
                .intersects(floor)
                .then_some(floor)
                .into_iter()
                .collect(),
            identity: WorldCollisionIdentity::new(sim::CollisionRegistry::new().identity(), [])
                .unwrap(),
        })
    }
}

const HELD: ActionPhase = ActionPhase {
    pressed: false,
    held: true,
    released: false,
};

fn walking(yaw: f32) -> (MovementInput, PhysicsSampleContext) {
    (
        MovementInput {
            forward: 1.0,
            yaw_degrees: f64::from(yaw),
            ..MovementInput::default()
        },
        PhysicsSampleContext {
            raw_move_vector: [0.0, 1.0],
            head_yaw: yaw,
            input: super::super::super::TickInput {
                movement_buttons: MovementButtons {
                    forward: true,
                    ..Default::default()
                },
                ..Default::default()
            },
            ..PhysicsSampleContext::default()
        },
    )
}

fn tick(
    physics: &mut LocalPhysicsController,
    (input, context): (MovementInput, PhysicsSampleContext),
    world: &Ground,
) -> Option<PhysicsMovementSample> {
    physics
        .advance_with_context_and_effects(
            Duration::from_millis(50),
            input,
            context,
            world,
            &mut NoMovementEffects,
        )
        .samples
        .pop()
}

/// Walks forward on the ground, then teleports above terrain that has not arrived.
fn teleported() -> (LocalPhysicsController, Ground) {
    let world = Ground::default();
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.5, PLAYER_NETWORK_OFFSET, 0.5], 100, true);
    for _ in 0..5 {
        tick(&mut physics, walking(0.0), &world).unwrap();
    }
    let collisions = physics.state().unwrap().collisions;
    physics.reanchor_network_position([8.5, 4.0 + PLAYER_NETWORK_OFFSET, 8.5], 105, false);
    physics.finish_distant_teleport(Some(collisions));
    world.missing.set(true);
    (physics, world)
}

/// Vanilla sends every tick from the held position, with the controls of its last simulated
/// tick, while the head, the raw stick and the raw buttons keep following the device.
#[test]
fn missing_terrain_keeps_sending_held_controls() {
    let (mut physics, world) = teleported();
    let mut input = PhysicsSampleContext {
        head_yaw: 35.0,
        ..PhysicsSampleContext::default()
    };
    input.input.jump = HELD;
    let turned = MovementInput {
        yaw_degrees: 35.0,
        jumping: true,
        ..MovementInput::default()
    };
    for expected in 106..126 {
        let sample = tick(&mut physics, (turned, input), &world).unwrap();
        assert_eq!(sample.tick, expected);
        assert_eq!(sample.position, [8.5, 4.0 + PLAYER_NETWORK_OFFSET, 8.5]);
        assert_eq!((sample.movement, sample.velocity), ([0.0; 3], [0.0; 3]));
        assert!(sample.vertical_collision);
        assert_eq!((sample.yaw, sample.head_yaw), (0.0, 35.0));
        assert_eq!(sample.move_vector, [0.0, 1.0]);
        assert_eq!(sample.raw_move_vector, [0.0; 2]);
        let flags = super::super::super::encoding::input_flags(&sample, (&sample).into());
        let expected = PlayerInputFlags::UP
            | PlayerInputFlags::VERTICAL_COLLISION
            | PlayerInputFlags::JUMP_CURRENT_RAW;
        assert_eq!(flags.bits(), expected.bits());
    }
}

/// The first tick with terrain reads the controls in place, and the next one travels.
#[test]
fn returning_terrain_resumes_one_tick_before_travel() {
    let (mut physics, world) = teleported();
    let idle = || (MovementInput::default(), PhysicsSampleContext::default());
    tick(&mut physics, idle(), &world).unwrap();
    world.missing.set(false);
    let resumed = tick(&mut physics, idle(), &world).unwrap();
    assert_eq!(resumed.position[1], 4.0 + PLAYER_NETWORK_OFFSET);
    assert_eq!(
        (resumed.velocity, resumed.move_vector),
        ([0.0; 3], [0.0; 2])
    );
    assert!(resumed.vertical_collision);
    let falling = tick(&mut physics, idle(), &world).unwrap();
    assert_eq!(falling.velocity[1], -0.0784);
    assert!(!falling.vertical_collision);
}

/// Knockback taken while waiting is reported at once and moves the player only afterwards.
#[test]
fn knockback_waits_for_terrain() {
    let (mut physics, world) = teleported();
    let idle = || (MovementInput::default(), PhysicsSampleContext::default());
    for motion in [[0.4, 0.4, 0.0], [0.0, 0.3, 0.4]] {
        physics.queue_server_motion(motion, 0);
        for _ in 0..3 {
            let sample = tick(&mut physics, idle(), &world).unwrap();
            assert_eq!(sample.velocity, motion);
            assert_eq!(sample.position[2], 8.5);
        }
    }
    world.missing.set(false);
    tick(&mut physics, idle(), &world).unwrap();
    let launched = tick(&mut physics, idle(), &world).unwrap();
    assert!((launched.position[2] - 8.9).abs() < 1.0e-5);
    assert!((launched.velocity[2] - 0.364).abs() < 1.0e-6);
}

/// A correction inside the wait replays its ticks in place.
#[test]
fn corrections_replay_waiting_ticks_in_place() {
    let (mut physics, world) = teleported();
    let idle = || (MovementInput::default(), PhysicsSampleContext::default());
    for _ in 0..6 {
        tick(&mut physics, idle(), &world).unwrap();
    }
    let position = [8.5, 6.0 + PLAYER_NETWORK_OFFSET, 8.5];
    physics
        .apply_correction(
            crate::movement::PhysicsAnchor {
                network_position: position,
                tick: 108,
                on_ground: false,
                velocity: None,
            },
            PhysicsCorrectionMode::ReplayIfRetained,
            None,
            &world,
        )
        .unwrap();
    assert_eq!(physics.network_position(), Some(position));
    let sample = physics.sample_at(111).unwrap();
    assert_eq!(
        (sample.position, sample.move_vector),
        (position, [0.0, 1.0])
    );
}

/// Before any tick has read its controls there is nothing to hold, so none is sent.
#[test]
fn a_session_without_a_completed_tick_still_waits_silently() {
    let world = Ground::default();
    world.missing.set(true);
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.5, 4.0, 0.5], 100, false);
    assert!(tick(&mut physics, walking(0.0), &world).is_none());
}

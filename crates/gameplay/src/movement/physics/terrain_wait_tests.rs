use std::cell::Cell;

use super::*;
use crate::movement::{MovementSource, MovementTicker, encoding};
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

fn idle() -> (MovementInput, PhysicsSampleContext) {
    (MovementInput::default(), PhysicsSampleContext::default())
}

fn jumping() -> (MovementInput, PhysicsSampleContext) {
    let (mut input, mut context) = idle();
    input.jumping = true;
    context.input.jump = HELD;
    (input, context)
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

/// Walks forward on the ground, then teleports above terrain that has not arrived. Also
/// returns the last sample before the teleport.
fn teleported_after(
    walk: (MovementInput, PhysicsSampleContext),
) -> (LocalPhysicsController, Ground, PhysicsMovementSample) {
    let world = Ground::default();
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.5, PLAYER_NETWORK_OFFSET, 0.5], 100, true);
    let mut walked = tick(&mut physics, walk, &world).unwrap();
    for _ in 1..5 {
        walked = tick(&mut physics, walk, &world).unwrap();
    }
    let collisions = physics.state().unwrap().collisions;
    physics.reanchor_network_position([8.5, 4.0 + PLAYER_NETWORK_OFFSET, 8.5], 105, false);
    physics.finish_distant_teleport(Some(collisions));
    world.missing.set(true);
    (physics, world, walked)
}

fn teleported() -> (LocalPhysicsController, Ground) {
    let (physics, world, _) = teleported_after(walking(0.0));
    (physics, world)
}

/// As `teleported`, landing on the ground with `jump_delay` still to run.
fn teleported_onto_ground(jump_delay: u8) -> (LocalPhysicsController, Ground) {
    let (mut physics, world) = teleported();
    physics.reanchor_network_position([8.5, PLAYER_NETWORK_OFFSET, 8.5], 105, true);
    physics.finish_distant_teleport(None);
    physics.state.as_mut().unwrap().jump_delay = jump_delay;
    (physics, world)
}

/// Vanilla sends every tick from the held position, with the controls of its last simulated
/// tick, while the head, the raw stick and the raw buttons keep following the device.
#[test]
fn missing_terrain_keeps_sending_held_controls() {
    let (mut physics, world, mut previous) = teleported_after(walking(0.0));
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
        let flags = encoding::input_flags(&sample, (&previous).into());
        let expected = PlayerInputFlags::UP
            | PlayerInputFlags::VERTICAL_COLLISION
            | PlayerInputFlags::JUMP_CURRENT_RAW;
        assert_eq!(flags.bits(), expected.bits());
        previous = sample;
    }
}

/// On the wire the analogue vector is held, while the raw stick and the interaction rotation
/// follow the device, with or without an aim policy.
#[test]
fn missing_terrain_holds_the_analogue_vector_and_not_the_aim() {
    let (input, mut context) = walking(0.0);
    context.analogue_move_vector = [0.0, 1.0];
    let (mut physics, world, _) = teleported_after((input, context));
    let mut ticker = MovementTicker::default();
    ticker.reset(7, 105, physics.network_position().unwrap());
    ticker.set_source(MovementSource::Physics);
    let turned = MovementInput {
        yaw_degrees: 35.0,
        ..MovementInput::default()
    };
    for [right, forward] in [[0.5, 0.25], [0.0, 0.0]] {
        let context = PhysicsSampleContext {
            pitch: 30.0,
            head_yaw: 35.0,
            raw_move_vector: [right, forward],
            analogue_move_vector: [right, forward],
            ..PhysicsSampleContext::default()
        };
        let sample = tick(&mut physics, (turned, context), &world).unwrap();
        ticker.enqueue_completed_physics(sample).unwrap();
        let snapshot = *ticker.pending_snapshots().last().unwrap();
        assert_eq!((snapshot.pitch, snapshot.yaw), (0.0, 0.0));
        assert_eq!(snapshot.move_vector, [0.0, 1.0]);
        assert_eq!(snapshot.analogue_move_vector, [0.0, 1.0]);
        assert_eq!(snapshot.raw_move_vector, [-right, forward]);
        let [pitch, yaw] = snapshot.interact_rotation;
        assert!((pitch - 30.0).abs() < 0.05 && (yaw - 35.0).abs() < 0.05);
        assert!(ticker.publish_interaction_aim(snapshot.tick, None));
        let untargeted = *ticker.pending_snapshots().last().unwrap();
        assert_eq!(untargeted.interact_rotation, [30.0, 35.0]);
    }
}

/// A teleport's skipped travel waits for the terrain: the first tick with it reads the controls
/// in place, and the next one travels.
#[test]
fn returning_terrain_skips_the_travel_of_a_teleport() {
    let (mut physics, world) = teleported();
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

/// Only a teleport skips travel, so a walker whose terrain comes back moves at once.
#[test]
fn a_wait_without_a_teleport_travels_on_the_first_tick_with_terrain() {
    let world = Ground::default();
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.5, PLAYER_NETWORK_OFFSET, 0.5], 100, true);
    for _ in 0..5 {
        tick(&mut physics, walking(0.0), &world).unwrap();
    }
    world.missing.set(true);
    let waited = tick(&mut physics, walking(0.0), &world).unwrap();
    assert_eq!(waited.movement, [0.0; 3]);
    world.missing.set(false);
    let resumed = tick(&mut physics, walking(0.0), &world).unwrap();
    assert!(resumed.position[2] > waited.position[2]);
}

/// Skipping a teleport's travel does not stop a held jump, which takes off in place on the
/// first tick with terrain and rises on the next.
#[test]
fn held_jump_takes_off_on_the_first_tick_back_from_a_teleport() {
    let (mut physics, world) = teleported_onto_ground(0);
    for _ in 0..3 {
        let waited = tick(&mut physics, jumping(), &world).unwrap();
        assert!(!waited.processed.jump_initiated && waited.grounded_after_tick);
    }
    world.missing.set(false);
    let launched = tick(&mut physics, jumping(), &world).unwrap();
    assert!(launched.processed.jump_initiated);
    assert_eq!(launched.position, [8.5, PLAYER_NETWORK_OFFSET, 8.5]);
    assert_eq!(launched.velocity, [0.0, 0.42, 0.0]);
    let rising = tick(&mut physics, jumping(), &world).unwrap();
    assert!(rising.position[1] > launched.position[1]);
}

/// The jump delay only runs down with terrain, so waiting brings a held jump no closer.
#[test]
fn the_jump_delay_waits_for_terrain() {
    let (mut physics, world) = teleported_onto_ground(3);
    for _ in 0..5 {
        tick(&mut physics, jumping(), &world).unwrap();
        assert_eq!(physics.state().unwrap().jump_delay, 3);
    }
    world.missing.set(false);
    let takeoff = (1..=10).find(|_| {
        let sample = tick(&mut physics, jumping(), &world).unwrap();
        sample.processed.jump_initiated
    });
    assert_eq!(takeoff, Some(4));
}

/// Knockback taken while waiting is reported at once and moves the player only afterwards.
#[test]
fn knockback_waits_for_terrain() {
    let (mut physics, world) = teleported();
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

/// A correction inside the wait still skips the teleport's travel on the tick after it.
#[test]
fn corrections_replay_the_skipped_travel_after_the_wait() {
    let (mut physics, world) = teleported();
    for _ in 0..3 {
        tick(&mut physics, idle(), &world).unwrap();
    }
    world.missing.set(false);
    for _ in 0..2 {
        tick(&mut physics, idle(), &world).unwrap();
    }
    physics
        .apply_correction(
            crate::movement::PhysicsAnchor {
                network_position: [8.5, 6.0 + PLAYER_NETWORK_OFFSET, 8.5],
                tick: 107,
                on_ground: false,
                velocity: None,
            },
            PhysicsCorrectionMode::ReplayIfRetained,
            None,
            &world,
        )
        .unwrap();
    assert_eq!(physics.sample_at(109).unwrap().velocity, [0.0; 3]);
    assert_eq!(physics.sample_at(110).unwrap().velocity[1], -0.0784);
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

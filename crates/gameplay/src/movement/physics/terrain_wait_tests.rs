use std::cell::Cell;

use super::*;
use crate::movement::integration_tests::evidence_context;
use crate::movement::{MovementSource, MovementTicker, encoding, flush_player_auth_inputs};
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

/// [`Ground`] under still water.
#[derive(Default)]
struct Pool(Ground);

impl CollisionWorld for Pool {
    fn collision_boxes(
        &self,
        query: sim::Aabb,
    ) -> Result<sim::CollisionQuery<Vec<sim::Aabb>>, sim::WorldQueryError> {
        self.0.collision_boxes(query)
    }

    fn block_physics(
        &self,
        block: [i32; 3],
    ) -> Result<sim::BlockPhysicsSample, sim::WorldQueryError> {
        let mut sample = self.0.block_physics(block)?;
        sample.layers[0].fluid_height_blocks = 1.0;
        sample.layers[0].flags = sim::BlockPhysicsFlags::WATER;
        Ok(sample)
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
    world: &impl CollisionWorld,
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

/// Corrects the retained `tick` to `position` and replays the ticks after it.
fn correct(
    physics: &mut LocalPhysicsController,
    position: [f32; 3],
    tick: u64,
    on_ground: bool,
    world: &impl CollisionWorld,
) {
    physics
        .apply_correction(
            crate::movement::PhysicsAnchor {
                network_position: position,
                tick,
                on_ground,
                velocity: None,
            },
            PhysicsCorrectionMode::ReplayIfRetained,
            world,
        )
        .unwrap();
}

/// Corrects `tick` and checks that the ticks replayed after it report the controls they held live,
/// and that the posture the server left stands.
fn assert_correction_keeps_posture(
    physics: &mut LocalPhysicsController,
    tick: u64,
    world: &Ground,
) {
    let observe = |physics: &LocalPhysicsController| {
        let controls: Vec<_> = (tick + 1..=physics.state().unwrap().tick)
            .map(|tick| physics.sample_at(tick).unwrap())
            .map(|sample| (sample.input, sample.processed))
            .collect();
        (
            controls,
            physics.pose_flags(),
            physics.modes.sprinting(),
            physics.latest_movement_speed(),
        )
    };
    let live = observe(physics);
    let [x, y, z] = physics.sample_at(tick).unwrap().position;
    correct(physics, [x, y + 1.0, z], tick, false, world);
    assert_eq!(observe(physics), live);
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
/// follow the device.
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
    }
}

/// Turning while waiting moves aim assist but not the camera orientation on the wire, which
/// follows the device again once a tick has terrain.
#[test]
fn missing_terrain_holds_the_camera_orientation_and_not_the_aim() {
    let held = [0.0, 0.0, 1.0];
    let (input, mut context) = walking(0.0);
    context.camera_orientation = held;
    let (mut physics, world, _) = teleported_after((input, context));
    let mut ticker = MovementTicker::default();
    ticker.reset(7, 105, physics.network_position().unwrap());
    ticker.set_source(MovementSource::Physics);
    let (west, down) = ([-1.0, 0.0, 0.0], [0.0, -1.0, 0.0]);
    for (missing, live, wire) in [(true, west, held), (true, down, held), (false, down, down)] {
        world.missing.set(missing);
        let (input, mut context) = idle();
        context.camera_orientation = live;
        let sample = tick(&mut physics, (input, context), &world).unwrap();
        let aim = physics.aim_poses_after(None, sample.tick).last().unwrap();
        assert_eq!((aim.0, aim.2), (sample.tick, live));
        ticker.enqueue_completed_physics(sample).unwrap();
        let snapshot = *ticker.pending_snapshots().last().unwrap();
        assert_eq!(snapshot.camera_orientation, wire);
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
    correct(&mut physics, position, 108, false, &world);
    assert_eq!(physics.network_position(), Some(position));
    let sample = physics.sample_at(111).unwrap();
    assert_eq!(
        (sample.position, sample.move_vector),
        (position, [0.0, 1.0])
    );
}

#[test]
fn touch_flight_double_tap_window_ages_through_terrain_wait() {
    use client_world::game_mode_capabilities::FlightAuthority;

    for (waiting_ticks, stops) in [(4, true), (5, false)] {
        for replay in [false, true] {
            let world = Ground::default();
            let mut physics = LocalPhysicsController::default();
            let position = [0.5, 4.0 + PLAYER_NETWORK_OFFSET, 0.5];
            physics.reanchor_network_position(position, 100, false);
            let flight = |pressed| {
                (
                    MovementInput {
                        sneaking: pressed,
                        ..Default::default()
                    },
                    PhysicsSampleContext {
                        mode_intent: ModeIntent {
                            can_fly: true,
                            flight: FlightAuthority::Mutable(true),
                            ..Default::default()
                        },
                        input_mode: PlayerInputMode::Touch,
                        input: crate::movement::TickInput {
                            sneak_down: pressed,
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                )
            };
            let first = tick(&mut physics, flight(true), &world).unwrap();
            let released = tick(&mut physics, flight(false), &world).unwrap();
            let history = physics.history_len();
            physics.place_teleport([1.5, position[1], 0.5], released.tick, false);
            assert_eq!(physics.history_len(), history);

            world.missing.set(true);
            for _ in 0..waiting_ticks {
                let waited = tick(&mut physics, flight(false), &world).unwrap();
                assert!(waited.input.terrain_wait.is_some());
            }
            if replay {
                correct(
                    &mut physics,
                    released.position,
                    released.tick,
                    false,
                    &world,
                );
            }
            world.missing.set(false);
            let resumed = tick(&mut physics, flight(true), &world).unwrap();
            assert_eq!(resumed.tick - first.tick, waiting_ticks + 2);
            let flags = encoding::input_flags(&resumed, encoding::HeldInput::default());
            assert!(flags.bits() & PlayerInputFlags::CHANGE_HEIGHT.bits() != 0);
            assert_eq!(
                flags.bits() & PlayerInputFlags::STOP_FLYING.bits() != 0,
                stops,
                "replay={replay}, wait={waiting_ticks}"
            );
        }
    }
}

/// Replayed waiting ticks keep the held sprint and move vector after the device lets go of sprint
/// and presses sneak, so the next tick reports no sprint edge.
#[test]
fn corrections_replay_waiting_ticks_with_their_held_controls() {
    let (mut input, mut context) = walking(0.0);
    input.sprinting = true;
    context.input.sprint_down = true;
    let (mut physics, world, walked) = teleported_after((input, context));
    assert!(walked.processed.sprinting);
    let (mut input, mut context) = walking(0.0);
    input.sneaking = true;
    context.input.sneak = HELD;
    context.input.sneak_down = true;
    for _ in 0..6 {
        let waited = tick(&mut physics, (input, context), &world).unwrap();
        assert!(waited.processed.sprinting);
    }
    let position = [8.5, 6.0 + PLAYER_NETWORK_OFFSET, 8.5];
    correct(&mut physics, position, 108, false, &world);
    for replayed in 109..=111 {
        let sample = physics.sample_at(replayed).unwrap();
        assert!(sample.sprinting && sample.processed.sprinting);
        assert!(!sample.processed.sneaking);
        assert_eq!(sample.move_vector, walked.move_vector);
    }
    let previous = physics.sample_at(111).unwrap().into();
    let next = tick(&mut physics, (input, context), &world).unwrap();
    let edges = PlayerInputFlags::START_SPRINTING | PlayerInputFlags::STOP_SPRINTING;
    let flags = encoding::input_flags(&next, previous);
    assert_eq!(flags.bits() & edges.bits(), 0);
}

/// A glide the server ends during the wait stays ended through a correction, although the waiting
/// ticks still report it.
#[test]
fn corrections_keep_a_glide_the_server_ended_while_waiting() {
    let world = Ground::default();
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.5, 60.0 + PLAYER_NETWORK_OFFSET, 0.5], 100, false);
    let glide = |(input, mut context): (MovementInput, PhysicsSampleContext),
                 physics: &mut LocalPhysicsController| {
        context.mode_intent.elytra_ready = true;
        tick(physics, (input, context), &world).unwrap().processed
    };
    glide(idle(), &mut physics);
    let gliding = glide(jumping(), &mut physics);
    assert_eq!(gliding.mode, sim::MovementMode::Gliding);
    world.missing.set(true);
    glide(idle(), &mut physics);
    let ended = client_world::MovementFlagUpdate {
        gliding: Some(false),
        ..Default::default()
    };
    assert_eq!(physics.apply_server_movement_flags(103, ended), None);
    for _ in 0..2 {
        assert_eq!(glide(idle(), &mut physics).mode, gliding.mode);
    }
    assert_eq!(physics.mode(), sim::MovementMode::Walking);
    assert_correction_keeps_posture(&mut physics, 102, &world);
    world.missing.set(false);
    let resumed = glide(idle(), &mut physics);
    assert_eq!(resumed.mode, sim::MovementMode::Walking);
}

/// An unstamped sprint stop during the wait outlives a correction, with the speed it selected.
#[test]
fn corrections_keep_a_sprint_the_server_stopped_while_waiting() {
    let world = Ground::default();
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.5, PLAYER_NETWORK_OFFSET, 0.5], 100, true);
    let (mut input, mut context) = walking(0.0);
    input.sprinting = true;
    context.input.sprint_down = true;
    for _ in 0..5 {
        tick(&mut physics, (input, context), &world).unwrap();
    }
    assert!(physics.modes.sprinting());
    world.missing.set(true);
    tick(&mut physics, (input, context), &world).unwrap();
    let stopped = client_world::MovementFlagUpdate {
        sprinting: Some(false),
        ..Default::default()
    };
    assert_eq!(physics.apply_server_movement_flags(0, stopped), None);
    context.input.server_sprinting = physics.unrecorded_live_sprinting();
    assert_eq!(context.input.server_sprinting, Some(false));
    for _ in 0..2 {
        let waited = tick(&mut physics, (input, context), &world).unwrap();
        assert!(!waited.processed.sprinting);
        context.input.server_sprinting = None;
    }
    assert!(!physics.modes.sprinting());
    assert_correction_keeps_posture(&mut physics, 105, &world);
}

/// A sprint stop stamped before the terrain went missing also ends the sprint held since. A held
/// sprint key starts a new one on the stopped tick itself, as the replayed decision reads it.
#[test]
fn a_sprint_stop_stamped_before_the_wait_ends_the_held_sprint() {
    let start = PlayerInputFlags::START_SPRINTING.bits();
    let edges = start | PlayerInputFlags::STOP_SPRINTING.bits();
    for key_held in [false, true] {
        let world = Ground::default();
        let mut physics = LocalPhysicsController::default();
        physics.reanchor_network_position([0.5, PLAYER_NETWORK_OFFSET, 0.5], 100, true);
        let (mut input, mut context) = walking(0.0);
        input.sprinting = true;
        context.input.sprint_down = true;
        for _ in 0..5 {
            tick(&mut physics, (input, context), &world).unwrap();
            input.sprinting = key_held;
            context.input.sprint_down = key_held;
        }
        world.missing.set(true);
        for _ in 0..3 {
            let waited = tick(&mut physics, (input, context), &world).unwrap();
            assert!(waited.processed.sprinting);
        }
        let stopped = client_world::MovementFlagUpdate {
            sprinting: Some(false),
            ..Default::default()
        };
        assert_eq!(physics.apply_server_movement_flags(103, stopped), Some(103));
        world.missing.set(false);
        physics.replay_retained_from(103, &world).unwrap();
        world.missing.set(true);
        tick(&mut physics, (input, context), &world).unwrap();
        world.missing.set(false);
        tick(&mut physics, (input, context), &world).unwrap();
        for completed in 104..=110 {
            let previous = physics.sample_at(completed - 1).unwrap().into();
            let sample = physics.sample_at(completed).unwrap();
            let case = format!("key {key_held}, tick {completed}");
            assert_eq!(sample.processed.sprinting, key_held, "{case}");
            let expected = if key_held && completed == 104 {
                start
            } else {
                0
            };
            let flags = encoding::input_flags(sample, previous);
            assert_eq!(flags.bits() & edges, expected, "{case}");
        }
    }
}

/// A respawn lets go of the sprint held at death, and a correction does not bring it back.
#[test]
fn corrections_keep_the_sprint_a_respawn_let_go() {
    let world = Ground::default();
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.5, PLAYER_NETWORK_OFFSET, 0.5], 100, true);
    let (mut input, mut context) = walking(0.0);
    input.sprinting = true;
    context.input.sprint_down = true;
    for _ in 0..5 {
        let alive = tick(&mut physics, (input, context), &world).unwrap();
        assert!(alive.processed.sprinting);
    }
    physics.release_held_controls();
    world.missing.set(true);
    let respawn = crate::movement::PhysicsAnchor {
        network_position: [8.5, 4.0 + PLAYER_NETWORK_OFFSET, 8.5],
        tick: 105,
        on_ground: false,
        velocity: None,
    };
    physics
        .apply_correction(respawn, PhysicsCorrectionMode::Snap, &world)
        .unwrap();
    // The first frame after a snap runs no tick.
    assert!(tick(&mut physics, (input, context), &world).is_none());
    for _ in 0..3 {
        let waited = tick(&mut physics, (input, context), &world).unwrap();
        assert!(!waited.processed.sprinting);
    }
    assert_correction_keeps_posture(&mut physics, 106, &world);
    let waited = tick(&mut physics, (input, context), &world).unwrap();
    assert!(!waited.processed.sprinting);
}

/// A server move's ease and the turn it brings wait for terrain, live and in a replay.
#[test]
fn a_server_ease_waits_for_terrain() {
    let world = Ground::default();
    let mut physics = LocalPhysicsController::default();
    let start = [0.5, PLAYER_NETWORK_OFFSET, 0.5];
    physics.reanchor_network_position(start, 100, true);
    tick(&mut physics, idle(), &world).unwrap();
    let target = [3.5, PLAYER_NETWORK_OFFSET, 0.5];
    assert!(physics.start_server_movement_lerp(target, true, Default::default(), &world));
    physics.set_server_movement_lerp_rotation([90.0, 30.0]);
    world.missing.set(true);
    for _ in 0..3 {
        let waited = tick(&mut physics, idle(), &world).unwrap();
        assert_eq!(waited.position, start);
        assert_eq!((waited.live_facing(), waited.head_yaw), ([0.0; 2], 0.0));
        assert_eq!(physics.render_feet_position(), Some([0.5, 0.0, 0.5]));
    }
    correct(&mut physics, start, 102, true, &world);
    assert_eq!(physics.network_position(), Some(start));
    world.missing.set(false);
    let eased = [(); 3].map(|()| tick(&mut physics, idle(), &world).unwrap().position[0]);
    assert_eq!(eased, [1.5, 2.5, 3.5]);
}

#[test]
fn full_keyboard_turns_live_aim_while_terrain_wait_holds_the_body_and_controls() {
    let (mut physics, world, walked) = teleported_after(walking(0.0));
    let (input, mut context) = idle();
    context.keyboard_look = semantic_input::KeyboardLook::Turn {
        yaw: 15.0,
        pitch: -15.0,
    };
    let frame = physics.advance_with_context(Duration::from_millis(100), input, context, &world);
    assert_eq!(frame.samples.len(), 2);
    for (sample, angle) in frame.samples.iter().zip([15.0, 30.0]) {
        assert_eq!(sample.live_facing(), [-angle, angle]);
        assert_eq!(sample.head_yaw, angle);
        assert_eq!([sample.pitch, sample.yaw], [walked.pitch, walked.yaw]);
        assert_eq!(sample.move_vector, walked.move_vector);
        assert_eq!(sample.camera_orientation, walked.camera_orientation);
    }
    let mut shown = None;
    physics.publish_eased_rotation(|aim| {
        shown = Some(aim);
        aim
    });
    assert_eq!(shown, Some([30.0, -30.0]));
}

#[test]
fn full_keyboard_orbit_keeps_the_physical_pitch_while_a_server_ease_waits_for_terrain() {
    use semantic_input::KeyboardLook;

    // A displayed orbit always faces upright, even while the server turns past vertical.
    struct Orbit([f32; 2]);
    impl KeyboardCamera for Orbit {
        fn preview_turn(&self, look: KeyboardLook, eased: Option<[f32; 2]>) -> Option<[f32; 2]> {
            let KeyboardLook::Turn { yaw, pitch } = look else {
                return None;
            };
            let [heading, tilt] = eased.unwrap_or(self.0);
            Some([heading + yaw, tilt + pitch])
        }

        fn commit_turn(&mut self, aim: [f32; 2]) {
            self.0 = sim::upright_aim(aim);
        }
    }

    let world = Ground::default();
    let mut physics = LocalPhysicsController::default();
    let start = [0.5, PLAYER_NETWORK_OFFSET, 0.5];
    physics.reanchor_network_position(start, 100, true);
    assert!(physics.start_server_movement_lerp(start, true, Default::default(), &world));
    physics.set_server_movement_lerp_rotation([0.0, 170.0]);
    let mut orbit = Orbit([0.0, 80.0]);
    let (mut input, mut context) = idle();
    context.keyboard_look = KeyboardLook::Turn {
        yaw: 4.5,
        pitch: 0.0,
    };
    let pitches = [false, true, false, false].map(|missing| {
        world.missing.set(missing);
        input.yaw_degrees = f64::from(orbit.0[0]);
        context.pitch = orbit.0[1];
        let frame = physics.advance_with_speed_updates(
            simulation_clock::TICK_DURATION,
            input,
            context,
            &[],
            &world,
            &mut NoMovementEffects,
            &mut Some(&mut orbit),
        );
        physics.publish_eased_rotation(sim::upright_aim);
        frame.samples[0].pitch
    });
    assert_eq!(pitches, [110.0, 110.0, 140.0, 170.0]);
}

/// A jump that meets missing terrain is still in progress after a correction inside the wait.
#[test]
fn corrections_keep_the_jump_a_wait_interrupted() {
    let world = Ground::default();
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.5, PLAYER_NETWORK_OFFSET, 0.5], 100, true);
    let takeoff = tick(&mut physics, jumping(), &world).unwrap();
    assert!(takeoff.processed.jump_initiated);
    world.missing.set(true);
    for _ in 0..3 {
        let waited = tick(&mut physics, jumping(), &world).unwrap();
        assert!(waited.processed.jump_arc_active);
    }
    correct(&mut physics, takeoff.position, 102, false, &world);
    assert!(physics.sample_at(104).unwrap().processed.jump_arc_active);
}

/// A correction inside the wait still skips the teleport's travel on the tick after it. It holds
/// the recorded waiting ticks although their chunks are here now, which is provisional.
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
    let position = [8.5, 6.0 + PLAYER_NETWORK_OFFSET, 8.5];
    correct(&mut physics, position, 107, false, &world);
    assert_eq!(physics.sample_at(109).unwrap().velocity, [0.0; 3]);
    assert_eq!(physics.sample_at(110).unwrap().velocity[1], -0.0784);
}

/// The first tick with terrain still knows the water around the body, which exempts its controls
/// from the sneaking slowdown, live and after a correction.
#[test]
fn a_wait_in_water_keeps_the_controls_unslowed() {
    for corrected in [false, true] {
        let world = Pool::default();
        let mut physics = LocalPhysicsController::default();
        physics.reanchor_network_position([0.5, 8.0 + PLAYER_NETWORK_OFFSET, 0.5], 100, false);
        let (mut input, context) = walking(0.0);
        input.sneaking = true;
        tick(&mut physics, (input, context), &world).unwrap();
        let swum = tick(&mut physics, (input, context), &world).unwrap();
        assert_eq!(swum.move_vector, [0.0, 1.0]);
        world.0.missing.set(true);
        for _ in 0..3 {
            tick(&mut physics, (input, context), &world).unwrap();
        }
        if corrected {
            correct(&mut physics, swum.position, swum.tick, false, &world);
        }
        assert!(physics.in_water());
        world.0.missing.set(false);
        let resumed = tick(&mut physics, (input, context), &world).unwrap();
        assert_eq!(resumed.move_vector, [0.0, 1.0], "corrected {corrected}");
    }
}

/// Sprints forward on the ground for five ticks, then loads a dimension for `loading` while its
/// terrain is still missing. Also returns the last sample before the loading.
fn sprinted_into_loading(
    loading: Duration,
) -> (LocalPhysicsController, Ground, PhysicsMovementSample) {
    let world = Ground::default();
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.5, PLAYER_NETWORK_OFFSET, 0.5], 100, true);
    let (mut input, mut context) = walking(0.0);
    input.sprinting = true;
    context.input.sprint_down = true;
    let mut walked = tick(&mut physics, (input, context), &world).unwrap();
    for _ in 1..5 {
        walked = tick(&mut physics, (input, context), &world).unwrap();
    }
    assert!(walked.processed.sprinting);
    physics.advance_dimension_wait(
        loading,
        0.0,
        PhysicsSampleContext::default(),
        sim::CollisionRegistry::new().identity(),
        &mut NoMovementEffects,
    );
    world.missing.set(true);
    (physics, world, walked)
}

/// Loading can end before the terrain arrives. The sprint it kept still lasts until the first
/// tick that reads controls again, which reports the stop.
#[test]
fn a_sprint_kept_while_loading_outlasts_the_wait_for_terrain_behind_it() {
    let stop = PlayerInputFlags::STOP_SPRINTING.bits();
    let edges = stop | PlayerInputFlags::START_SPRINTING.bits();
    let (mut physics, world, _) = sprinted_into_loading(Duration::from_millis(50));
    for (missing, expected) in [(true, 0), (true, 0), (false, stop), (false, 0)] {
        world.missing.set(missing);
        let sample = tick(&mut physics, idle(), &world).unwrap();
        assert_eq!(sample.processed.sprinting, missing, "tick {}", sample.tick);
        assert_eq!(physics.modes.sprinting(), missing, "tick {}", sample.tick);
        let flags = encoding::input_flags(&sample, encoding::HeldInput::default());
        assert_eq!(flags.bits() & edges, expected, "tick {}", sample.tick);
    }
}

/// Only a completed tick of loading lets go of the controls it held.
#[test]
fn a_loading_frame_without_a_tick_keeps_the_held_controls() {
    for (loading, released) in [(Duration::ZERO, false), (Duration::from_millis(50), true)] {
        let (mut physics, world, walked) = sprinted_into_loading(loading);
        assert_ne!(walked.move_vector, [0.0; 2]);
        let waited = tick(&mut physics, idle(), &world).unwrap();
        let expected = if released {
            [0.0; 2]
        } else {
            walked.move_vector
        };
        assert_eq!(waited.move_vector, expected, "loading {loading:?}");
    }
}

/// The receipts of waiting ticks do not retire a released trident's launch, which runs once on
/// the first tick with terrain.
#[test]
fn a_riptide_launch_outlives_the_receipts_of_waiting_ticks() {
    let world = Ground::default();
    let origin = [0.5, 8.0 + PLAYER_NETWORK_OFFSET, 0.5];
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position(origin, 100, false);
    let mut ticker = MovementTicker::default();
    ticker.reset(7, 100, origin);
    ticker.set_source(MovementSource::Physics);
    for (missing, launches) in [
        (false, false),
        (true, false),
        (true, false),
        (false, true),
        (false, false),
    ] {
        world.missing.set(missing);
        ticker.settle_riptide_input(&mut physics);
        let sample = tick(&mut physics, idle(), &world).unwrap();
        let completed = sample.tick;
        assert_eq!(sample.processed.spin_started, launches, "tick {completed}");
        ticker.enqueue_completed_physics(sample).unwrap();
        let mut receipt = None;
        flush_player_auth_inputs(&mut ticker, 1, Some(evidence_context()), |identity, _| {
            receipt = Some(identity);
            Ok::<_, ()>(())
        })
        .unwrap();
        assert!(ticker.acknowledge_physics_send(receipt.unwrap()));
        if completed == 101 {
            ticker.request_riptide(&mut physics, 3, [0.0; 2]);
        }
    }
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

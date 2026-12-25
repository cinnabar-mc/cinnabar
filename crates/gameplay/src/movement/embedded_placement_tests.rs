//! Placements that land inside solids: the first tick's own move ejects the player, as vanilla
//! does, and nothing relocates it beforehand.

use std::time::Duration;

use super::integration_tests::evidence_context;
use super::{
    LocalPhysicsController, MovementSource, MovementTicker, PhysicsCorrectionMode,
    flush_player_auth_inputs, reconcile_candidate_physics_correction,
};
use protocol::PLAYER_NETWORK_OFFSET;
use sim::{Aabb, CollisionQuery, CollisionWorld, MovementInput, Vec3, WorldQueryError};

/// Flat surface whose walkable top is exactly `y = 70`.
struct SurfaceFloor;

impl CollisionWorld for SurfaceFloor {
    fn collision_boxes(&self, query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        let floor = Aabb::new(Vec3::new(-64.0, 69.0, -64.0), Vec3::new(64.0, 70.0, 64.0));
        Ok(CollisionQuery::synthetic(
            floor
                .intersects(query)
                .then_some(floor)
                .into_iter()
                .collect(),
        ))
    }
}

/// Sealed pocket: interior gaps are narrower than the standing player on
/// every axis, so every escape direction collides and no bounded
/// minimal-translation walk can resolve the embedment.
struct SealedRoom;

impl SealedRoom {
    const SOLIDS: [Aabb; 6] = [
        // Floor (top face y=65).
        Aabb::new(Vec3::new(-8.0, 64.0, -8.0), Vec3::new(8.0, 65.0, 8.0)),
        // Ceiling (bottom face y=66.6 leaves a 1.6-block gap < player height).
        Aabb::new(Vec3::new(-8.0, 66.6, -8.0), Vec3::new(8.0, 68.0, 8.0)),
        // West/east walls (0.38-block interior gap < player width).
        Aabb::new(Vec3::new(-8.0, 64.0, -8.0), Vec3::new(0.31, 68.0, 8.0)),
        Aabb::new(Vec3::new(0.69, 64.0, -8.0), Vec3::new(8.0, 68.0, 8.0)),
        // North/south walls (0.5-block interior gap < player depth).
        Aabb::new(Vec3::new(-8.0, 64.0, -8.0), Vec3::new(8.0, 68.0, 0.25)),
        Aabb::new(Vec3::new(-8.0, 64.0, 0.75), Vec3::new(8.0, 68.0, 8.0)),
    ];
}

impl CollisionWorld for SealedRoom {
    fn collision_boxes(&self, query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        Ok(CollisionQuery::synthetic(
            Self::SOLIDS
                .iter()
                .copied()
                .filter(|shape| shape.intersects(query))
                .collect(),
        ))
    }
}

fn feet_of(sample_position: [f32; 3]) -> Vec3 {
    Vec3::new(
        f64::from(sample_position[0]),
        f64::from(sample_position[1] - PLAYER_NETWORK_OFFSET),
        f64::from(sample_position[2]),
    )
}

/// A floor carrying one unit block.
struct BlockOnFloor;

impl CollisionWorld for BlockOnFloor {
    fn collision_boxes(&self, query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        Ok(CollisionQuery::synthetic(
            [
                Aabb::new(Vec3::new(-8.0, -61.0, -8.0), Vec3::new(40.0, -60.0, 8.0)),
                Aabb::new(Vec3::new(20.0, -60.0, -3.0), Vec3::new(21.0, -59.0, -2.0)),
            ]
            .into_iter()
            .filter(|shape| shape.intersects(query))
            .collect(),
        ))
    }
}

#[test]
fn a_teleport_into_a_block_reports_the_collision_of_its_ejection() {
    let mut physics = LocalPhysicsController::default();
    let mut ticker = MovementTicker::default();
    let start = [0.5, -58.379_99, 0.5];
    physics.reanchor_network_position(start, 100, true);
    ticker.reset(1, 100, start);
    ticker.set_source(MovementSource::Physics);
    let target = [20.5, -58.379_99, -2.5];
    super::reconcile_move_player_teleport(
        &mut ticker,
        &mut physics,
        target,
        0,
        false,
        &BlockOnFloor,
    )
    .unwrap();
    let mut tick = || {
        physics
            .advance(
                Duration::from_millis(50),
                MovementInput::default(),
                &BlockOnFloor,
            )
            .samples
            .pop()
            .expect("one sample")
    };
    let placed = tick();
    assert_eq!(placed.position, target);
    assert!(!placed.horizontal_collision);
    let ejected = tick();
    assert_eq!(ejected.position, [21.3, target[1], target[2]]);
    assert!(ejected.horizontal_collision && !ejected.vertical_collision);
    assert!(!tick().horizontal_collision);
}

#[test]
fn spectator_reanchor_inside_solids_preserves_its_position_without_contact() {
    let mut physics = LocalPhysicsController::default();
    let anchor = [0.5, 65.0 + PLAYER_NETWORK_OFFSET, 0.5];
    physics.reanchor_network_position(anchor, 0, true);
    let frame = physics.advance_with_context(
        Duration::from_millis(100),
        MovementInput::default(),
        super::PhysicsSampleContext {
            mode_intent: super::ModeIntent {
                spectator: true,
                ..Default::default()
            },
            ..Default::default()
        },
        &SealedRoom,
    );
    assert!(frame.blocked.is_none());
    assert_eq!(frame.samples.len(), 2);
    for sample in frame.samples {
        assert_eq!(sample.position, anchor);
        assert!(!sample.grounded_after_tick);
        assert!(!sample.horizontal_collision && !sample.vertical_collision);
    }
}

#[test]
fn a_placement_into_the_floor_rests_on_it_after_one_tick() {
    let mut physics = LocalPhysicsController::default();
    let mut ticker = MovementTicker::default();
    ticker.reset(7, 0, [0.5, 71.0, 0.5]);
    ticker.set_source(MovementSource::Physics);
    physics.reanchor_network_position([0.5, 71.0, 0.5], 0, true);

    let frame = physics.advance(
        Duration::from_millis(50),
        MovementInput::default(),
        &SurfaceFloor,
    );
    assert!(frame.blocked.is_none());
    assert_eq!(frame.samples.len(), 1, "exactly one fixed tick completed");

    let sample = frame.samples.into_iter().next().expect("one sample");
    let player = Aabb::player_at(feet_of(sample.position));
    let floor = Aabb::new(Vec3::new(-64.0, 69.0, -64.0), Vec3::new(64.0, 70.0, 64.0));
    assert!(
        !player.intersects(floor),
        "the first produced sample must rest overlap-free, feet {:?}",
        feet_of(sample.position),
    );
    assert!(
        sample.velocity[1] <= 0.0 && sample.velocity[1] > -0.2,
        "no depenetration launch impulse may reach the sample: {:?}",
        sample.velocity,
    );
    assert!(!sample.horizontal_collision);

    ticker.enqueue_completed_physics(sample).unwrap();
    let mut sent = Vec::new();
    flush_player_auth_inputs(
        &mut ticker,
        8,
        Some(evidence_context()),
        |identity, _packet| {
            sent.push(identity.tick.get());
            Ok::<_, ()>(())
        },
    )
    .unwrap();
    assert_eq!(sent, vec![1], "the first sample transmits immediately");
}

#[test]
fn unresolvable_embedment_streams_and_settles_instead_of_freezing() {
    // A sealed pocket cannot be walked clear. Rather than freeze transmission,
    // the tick proceeds: the first tick ejects as vanilla does, and staying
    // embedded then stops further ejection, so the body settles.
    let mut physics = LocalPhysicsController::default();
    let mut ticker = MovementTicker::default();
    ticker.reset(7, 40, [0.5, 66.620_01, 0.5]);
    ticker.set_source(MovementSource::Physics);
    physics.reanchor_network_position([0.5, 66.620_01, 0.5], 40, false);

    let frame = physics.advance(
        Duration::from_millis(50),
        MovementInput::default(),
        &SealedRoom,
    );
    assert!(frame.blocked.is_none());
    assert_eq!(
        frame.samples.len(),
        1,
        "an unresolvable embedment still simulates and transmits"
    );
    let sample = frame.samples.into_iter().next().expect("one sample");
    let mut settling = physics.clone();
    let settled = (0..3)
        .map(|_| {
            settling
                .advance(
                    Duration::from_millis(50),
                    MovementInput::default(),
                    &SealedRoom,
                )
                .samples
                .pop()
                .expect("one sample per tick")
        })
        .last()
        .expect("three ticks ran");
    assert_eq!(
        (settled.movement[0], settled.movement[2]),
        (0.0, 0.0),
        "a body that stays embedded stops being ejected",
    );

    ticker.enqueue_completed_physics(sample).unwrap();
    let mut sent = Vec::new();
    flush_player_auth_inputs(
        &mut ticker,
        16,
        Some(evidence_context()),
        |identity, _packet| {
            sent.push(identity.tick.get());
            Ok::<_, ()>(())
        },
    )
    .unwrap();
    assert_eq!(sent, vec![41], "the embedded tick transmits like any other");

    // The reanchor discards exactly the elapsed time before it.
    let snap_tick = ticker.next_tick();
    reconcile_candidate_physics_correction(
        &mut ticker,
        &mut physics,
        [50.5, 71.620_01, 50.5],
        snap_tick,
        true,
        PhysicsCorrectionMode::Snap,
        &SurfaceFloor,
    )
    .expect("a clear-position snap applies");
    let discarded = physics.advance(Duration::ZERO, MovementInput::default(), &SurfaceFloor);
    assert!(discarded.samples.is_empty());
    let resume = physics.advance(
        Duration::from_millis(50),
        MovementInput::default(),
        &SurfaceFloor,
    );
    assert_eq!(
        resume.samples.len(),
        1,
        "resume within one frame of the snap"
    );
    let resumed = resume
        .samples
        .into_iter()
        .next()
        .expect("one resumed sample");
    let player = Aabb::player_at(feet_of(resumed.position));
    let floor = Aabb::new(Vec3::new(-64.0, 69.0, -64.0), Vec3::new(64.0, 70.0, 64.0));
    assert!(!player.intersects(floor), "the snap rests clear");
}

#[test]
fn a_replay_that_lands_embedded_is_ejected_on_the_next_tick() {
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.5, 71.620_01, 0.5], 100, true);
    let mut ticker = MovementTicker::default();
    ticker.reset(7, 100, [0.5, 71.620_01, 0.5]);
    ticker.set_source(MovementSource::Physics);

    // One clean tick on the surface so a retained tick exists to replay from.
    let mut frame = physics
        .advance(
            Duration::from_millis(50),
            MovementInput::default(),
            &SurfaceFloor,
        )
        .samples;
    let established = frame.pop().expect("one established sample");
    let established_tick = established.tick;
    ticker.enqueue_completed_physics(established).unwrap();

    // A replay of that tick to a feet-embedded network position (feet below the
    // surface top) lands the anchor inside the floor.
    let embedded_position = [0.5, 71.0, 0.5];
    reconcile_candidate_physics_correction(
        &mut ticker,
        &mut physics,
        embedded_position,
        established_tick,
        true,
        PhysicsCorrectionMode::ReplayIfRetained,
        &SurfaceFloor,
    )
    .expect("the replay applies");

    let resume = physics.advance(
        Duration::from_millis(50),
        MovementInput::default(),
        &SurfaceFloor,
    );
    let resumed = resume
        .samples
        .into_iter()
        .next()
        .expect("one resumed sample");
    let player = Aabb::player_at(feet_of(resumed.position));
    let floor = Aabb::new(Vec3::new(-64.0, 69.0, -64.0), Vec3::new(64.0, 70.0, 64.0));
    assert!(
        !player.intersects(floor),
        "the next tick must eject the embedded player, feet {:?}",
        feet_of(resumed.position),
    );
    assert_eq!(
        (resumed.movement[0], resumed.movement[2]),
        (0.0, 0.0),
        "a vertical ejection moves nothing sideways",
    );
}

/// Floor top at `y = 70` with a ceiling edge 1.6 above it: the crouched box
/// clears it while a standing box would overlap its 0.05-wide lip.
struct CrouchCeiling;

impl CrouchCeiling {
    const SOLIDS: [Aabb; 2] = [
        Aabb::new(Vec3::new(-64.0, 69.0, -64.0), Vec3::new(64.0, 70.0, 64.0)),
        Aabb::new(Vec3::new(0.75, 71.6, -64.0), Vec3::new(64.0, 72.6, 64.0)),
    ];
}

impl CollisionWorld for CrouchCeiling {
    fn collision_boxes(&self, query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        Ok(CollisionQuery::synthetic(
            Self::SOLIDS
                .iter()
                .copied()
                .filter(|shape| shape.intersects(query))
                .collect(),
        ))
    }
}

#[test]
fn a_replay_under_a_low_ceiling_keeps_a_crouched_anchor_in_place() {
    let crouching = MovementInput {
        sneaking: true,
        ..MovementInput::default()
    };
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.5, 71.620_01, 0.5], 100, true);
    let mut ticker = MovementTicker::default();
    ticker.reset(7, 100, [0.5, 71.620_01, 0.5]);
    ticker.set_source(MovementSource::Physics);
    let established = physics
        .advance(Duration::from_millis(50), crouching, &CrouchCeiling)
        .samples
        .pop()
        .expect("one crouched sample");
    let established_tick = established.tick;
    let crouched_position = established.position;
    ticker.enqueue_completed_physics(established).unwrap();

    reconcile_candidate_physics_correction(
        &mut ticker,
        &mut physics,
        crouched_position,
        established_tick,
        true,
        PhysicsCorrectionMode::ReplayIfRetained,
        &CrouchCeiling,
    )
    .expect("the replay applies");

    let resumed = physics
        .advance(Duration::from_millis(50), crouching, &CrouchCeiling)
        .samples
        .pop()
        .expect("one resumed sample");
    assert_eq!(
        (resumed.position[0], resumed.position[2]),
        (crouched_position[0], crouched_position[2]),
        "a crouched player that already fits moved",
    );
}

#[test]
fn a_replay_under_a_low_ceiling_keeps_a_spinning_anchor_in_place() {
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.5, 71.620_01, 0.5], 100, true);
    let mut ticker = MovementTicker::default();
    ticker.reset(7, 100, [0.5, 71.620_01, 0.5]);
    ticker.set_source(MovementSource::Physics);
    let crouching = MovementInput {
        sneaking: true,
        ..MovementInput::default()
    };
    let first = physics
        .advance(Duration::from_millis(50), crouching, &CrouchCeiling)
        .samples
        .pop()
        .expect("one crouched sample");
    ticker.enqueue_completed_physics(first).unwrap();
    let spin = client_world::MovementFlagUpdate {
        spinning: Some(true),
        ..Default::default()
    };
    physics.apply_server_movement_flags(0, spin);
    let established = physics
        .advance(
            Duration::from_millis(50),
            MovementInput::default(),
            &CrouchCeiling,
        )
        .samples
        .pop()
        .expect("one spinning sample");
    assert!(physics.state().unwrap().spin_attack_ticks.is_some());
    let established_tick = established.tick;
    let spinning_position = established.position;
    ticker.enqueue_completed_physics(established).unwrap();

    reconcile_candidate_physics_correction(
        &mut ticker,
        &mut physics,
        spinning_position,
        established_tick,
        true,
        PhysicsCorrectionMode::ReplayIfRetained,
        &CrouchCeiling,
    )
    .expect("the replay applies");

    let resumed = physics
        .advance(
            Duration::from_millis(50),
            MovementInput::default(),
            &CrouchCeiling,
        )
        .samples
        .pop()
        .expect("one resumed sample");
    assert_eq!(
        (resumed.position[0], resumed.position[2]),
        (spinning_position[0], spinning_position[2]),
        "a spinning player that already fits moved",
    );
}

#[test]
fn an_embedded_placement_waits_for_its_terrain() {
    struct DeferredRoom {
        available: std::cell::Cell<bool>,
    }
    impl CollisionWorld for DeferredRoom {
        fn collision_boxes(
            &self,
            query: Aabb,
        ) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
            if !self.available.get() {
                return Err(WorldQueryError::UnloadedChunk(world::ChunkKey::new(
                    0, 0, 0,
                )));
            }
            SealedRoom.collision_boxes(query)
        }
    }

    let room = DeferredRoom {
        available: std::cell::Cell::new(false),
    };
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.5, 66.620_01, 0.5], 40, false);

    let blocked = physics.advance(Duration::from_millis(50), MovementInput::default(), &room);
    assert!(
        matches!(
            blocked.blocked,
            Some(sim::SimulationError::World(WorldQueryError::UnloadedChunk(
                _
            )))
        ),
        "unavailable terrain blocks the tick"
    );
    assert_eq!(blocked.dropped_ticks, 0);

    room.available.set(true);
    let resumed = physics.advance(Duration::from_millis(50), MovementInput::default(), &room);
    assert!(resumed.blocked.is_none());
    assert_eq!(resumed.samples.len(), 1);
}

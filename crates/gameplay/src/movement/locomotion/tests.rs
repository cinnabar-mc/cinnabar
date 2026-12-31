use client_world::game_mode_capabilities::FlightAuthority;
use sim::{Aabb, BlockPhysicsFacts, BlockPhysicsSample, CollisionQuery};

use super::*;

mod flight_toggles;

struct Ceiling(Option<f64>);

impl CollisionWorld for Ceiling {
    fn primary_is_air(
        &self,
        block: [i32; 3],
    ) -> Result<Option<CollisionQuery<bool>>, WorldQueryError> {
        Ok(Some(CollisionQuery::synthetic(
            self.0.is_none_or(|height| f64::from(block[1]) < height),
        )))
    }

    fn collision_boxes(&self, query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        Ok(CollisionQuery::synthetic(
            self.0
                .map(|y| Aabb::new(Vec3::new(-8.0, y, -8.0), Vec3::new(8.0, y + 1.0, 8.0)))
                .filter(|shape| shape.intersects(query))
                .into_iter()
                .collect(),
        ))
    }
}

/// Open water up to `surface`.
struct Pool(f64);

impl CollisionWorld for Pool {
    fn primary_is_air(
        &self,
        block: [i32; 3],
    ) -> Result<Option<CollisionQuery<bool>>, WorldQueryError> {
        Ok(Some(CollisionQuery::synthetic(
            f64::from(block[1]) >= self.0,
        )))
    }

    fn collision_boxes(&self, _query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        Ok(CollisionQuery::synthetic(Vec::new()))
    }

    fn block_physics(&self, block: [i32; 3]) -> Result<BlockPhysicsSample, WorldQueryError> {
        let depth = (self.0 - f64::from(block[1])).clamp(0.0, 1.0);
        let mut sample = Ceiling(None).block_physics(block)?;
        sample.layers = Box::new([BlockPhysicsFacts {
            fluid_height_blocks: depth,
            flags: if depth > 0.0 {
                sim::BlockPhysicsFlags::WATER
            } else {
                sim::BlockPhysicsFlags::default()
            },
            ..sample.layers[0]
        }]);
        Ok(sample)
    }
}

/// Every block carries `flags` with no collision.
struct Filled(sim::BlockPhysicsFlags);

impl CollisionWorld for Filled {
    fn collision_boxes(&self, _query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        Ok(CollisionQuery::synthetic(Vec::new()))
    }

    fn block_physics(&self, block: [i32; 3]) -> Result<BlockPhysicsSample, WorldQueryError> {
        let mut sample = Ceiling(None).block_physics(block)?;
        sample.layers = Box::new([BlockPhysicsFacts {
            fluid_height_blocks: if self.0.contains(sim::BlockPhysicsFlags::LAVA) {
                1.0
            } else {
                0.0
            },
            flags: self.0,
            ..sample.layers[0]
        }]);
        Ok(sample)
    }
}

fn airborne() -> ModeObservation {
    ModeObservation {
        feet: Vec3::new(0.0, 10.0, 0.0),
        on_ground: false,
        in_water: false,
        sprinting: false,
        sprint_blinded: false,
        sprint_down: false,
        input_mode: protocol::PlayerInputMode::Mouse,
        requested_movement: Vec3::ZERO,
        move_sideways: 0.0,
        move_forward: 0.0,
        sneaking: false,
        pitch: 0.0,
        yaw: 0.0,
        liquid_attach_height: protocol::STANDING_PLAYER_EYE_HEIGHT,
        liquid_contact_height: None,
        jump_edge: false,
        jump_down: false,
        touch_descend_down: false,
        spinning: false,
    }
}

#[test]
fn spectator_stays_flying_without_mayfly_or_a_flying_ability_edge() {
    let mut tracker = ModeTracker::default();
    let intent = ModeIntent {
        spectator: true,
        ..Default::default()
    };
    let grounded = ModeObservation {
        on_ground: true,
        ..airborne()
    };
    for observed in [grounded, pressed(grounded), pressed(grounded), airborne()] {
        assert_eq!(pick(&mut tracker, intent, observed), MovementMode::Flying);
    }
    assert_eq!(
        pick(&mut tracker, ModeIntent::default(), grounded),
        MovementMode::Walking
    );
}

#[test]
fn spectator_forward_double_tap_starts_and_retains_sprint_without_terrain() {
    let mut tracker = ModeTracker::default();
    let intent = ModeIntent {
        spectator: true,
        ..Default::default()
    };
    for (forward, sprinting) in [
        (1.0, false),
        (0.0, false),
        (1.0, true),
        (1.0, true),
        (0.0, false),
    ] {
        let observed = ModeObservation {
            move_forward: forward,
            ..airborne()
        };
        let choice = tracker.select(intent, observed, &Unavailable).unwrap();
        assert_eq!(choice.mode, MovementMode::Flying);
        assert_eq!(choice.sprinting, sprinting);
        tracker.record_controls(
            sim::MovementInput {
                forward: f64::from(forward),
                mode: choice.mode,
                ..Default::default()
            },
            false,
        );
    }
}

fn pick(tracker: &mut ModeTracker, intent: ModeIntent, observed: ModeObservation) -> MovementMode {
    tracker
        .select(intent, observed, &Ceiling(None))
        .unwrap()
        .mode
}

fn pressed(observed: ModeObservation) -> ModeObservation {
    ModeObservation {
        jump_edge: true,
        jump_down: true,
        ..observed
    }
}

/// Two jump presses on consecutive ticks: the flight double-tap.
fn double_tap(
    tracker: &mut ModeTracker,
    intent: ModeIntent,
    observed: ModeObservation,
) -> MovementMode {
    pick(tracker, intent, pressed(observed));
    pick(tracker, intent, pressed(observed))
}

/// Unavailable world queries make mode selection retryable.
struct Unavailable;

impl CollisionWorld for Unavailable {
    fn collision_boxes(&self, _query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        Err(WorldQueryError::InvalidBounds)
    }
    fn block_physics(&self, _block: [i32; 3]) -> Result<BlockPhysicsSample, WorldQueryError> {
        Err(WorldQueryError::InvalidBounds)
    }
}

#[test]
fn review_failed_mode_selection_retains_the_server_flight_clear() {
    let mut tracker = ModeTracker {
        mode: MovementMode::Flying,
        last_flight: client_world::game_mode_capabilities::FlightAuthority::Mutable(true),
        ..ModeTracker::default()
    };
    let intent = ModeIntent {
        can_fly: true,
        ..Default::default()
    };
    assert!(tracker.select(intent, airborne(), &Unavailable).is_err());
    assert_eq!(
        pick(&mut tracker, intent, airborne()),
        MovementMode::Walking
    );
}

#[test]
fn review_riding_does_not_query_swimming_or_pose_fit() {
    let mut tracker = ModeTracker::default();
    let intent = ModeIntent {
        ride: Some(RideKind::Boat),
        ..Default::default()
    };
    let observed = ModeObservation {
        in_water: true,
        sprinting: true,
        ..airborne()
    };
    assert_eq!(
        tracker.select(intent, observed, &Unavailable).unwrap().mode,
        MovementMode::Riding
    );
}

/// Vanilla keeps flying on the ground; only a double-tap or an ability update ends it.
#[test]
fn flight_toggles_on_and_off_and_survives_the_ground() {
    let mut tracker = ModeTracker::default();
    let intent = ModeIntent {
        can_fly: true,
        ..ModeIntent::default()
    };
    assert_eq!(
        pick(&mut tracker, intent, airborne()),
        MovementMode::Walking
    );
    assert_eq!(
        double_tap(&mut tracker, intent, airborne()),
        MovementMode::Flying
    );
    assert_eq!(pick(&mut tracker, intent, airborne()), MovementMode::Flying);
    let landed = ModeObservation {
        on_ground: true,
        ..airborne()
    };
    assert_eq!(pick(&mut tracker, intent, landed), MovementMode::Flying);
    assert_eq!(
        double_tap(&mut tracker, intent, landed),
        MovementMode::Walking
    );
    assert_eq!(
        double_tap(&mut tracker, intent, airborne()),
        MovementMode::Flying
    );
}

/// A server resync that repeats the previous flying value still overwrites local flight.
#[test]
fn every_ability_update_overwrites_local_flight() {
    let mut tracker = ModeTracker::default();
    let update = |sequence, server_flying| ModeIntent {
        can_fly: true,
        flight: client_world::game_mode_capabilities::FlightAuthority::Mutable(server_flying),
        ability_sequence: Some(sequence),
        ..ModeIntent::default()
    };
    assert_eq!(
        pick(&mut tracker, update(1, true), airborne()),
        MovementMode::Flying
    );
    assert_eq!(
        double_tap(&mut tracker, update(1, true), airborne()),
        MovementMode::Walking
    );
    assert_eq!(
        pick(&mut tracker, update(1, true), airborne()),
        MovementMode::Walking
    );
    assert_eq!(
        pick(&mut tracker, update(2, true), airborne()),
        MovementMode::Flying
    );
    assert_eq!(
        pick(&mut tracker, update(2, true), pressed(airborne())),
        MovementMode::Flying
    );
    // The update lands first, so the second press starts flight instead of stopping it.
    assert_eq!(
        pick(&mut tracker, update(3, false), pressed(airborne())),
        MovementMode::Flying
    );
    assert_eq!(
        pick(&mut tracker, update(4, false), airborne()),
        MovementMode::Walking
    );
}

#[test]
fn server_set_flight_starts_on_its_edge_and_survives_the_ground() {
    let mut tracker = ModeTracker::default();
    let server = ModeIntent {
        can_fly: true,
        flight: client_world::game_mode_capabilities::FlightAuthority::Mutable(true),
        ..ModeIntent::default()
    };
    let landed = ModeObservation {
        on_ground: true,
        ..airborne()
    };
    assert_eq!(pick(&mut tracker, server, landed), MovementMode::Flying);
    assert_eq!(pick(&mut tracker, server, landed), MovementMode::Flying);
    assert_eq!(
        double_tap(&mut tracker, server, landed),
        MovementMode::Walking
    );
    assert_eq!(pick(&mut tracker, server, landed), MovementMode::Walking);
}

#[test]
fn mounting_overrides_every_other_mode_and_dismounting_resumes_walking() {
    let mut tracker = ModeTracker::default();
    let mounted = ModeIntent {
        ride: Some(RideKind::Boat),
        can_fly: true,
        elytra_ready: true,
        ..ModeIntent::default()
    };
    assert_eq!(
        pick(&mut tracker, mounted, airborne()),
        MovementMode::Riding
    );
    assert_eq!(
        pick(&mut tracker, ModeIntent::default(), airborne()),
        MovementMode::Walking
    );
}

/// `intent` while riding the minecart `mount`.
fn riding(mount: i64, intent: ModeIntent) -> ModeIntent {
    ModeIntent {
        ride: Some(RideKind::Minecart),
        mount_unique_id: Some(mount),
        ..intent
    }
}

/// A player that flew onto a mount falls once it is gone, until the server sends flight anew.
#[test]
fn mounting_ends_flight() {
    let mut tracker = ModeTracker::default();
    let flying = ModeIntent {
        can_fly: true,
        flight: FlightAuthority::Mutable(true),
        ..ModeIntent::default()
    };
    let mounted = riding(1, flying);
    assert_eq!(pick(&mut tracker, flying, airborne()), MovementMode::Flying);
    for _ in 0..2 {
        assert_eq!(
            pick(&mut tracker, mounted, airborne()),
            MovementMode::Riding
        );
    }
    assert_eq!(
        pick(&mut tracker, flying, airborne()),
        MovementMode::Walking
    );
    let renewed = ModeIntent {
        ability_sequence: Some(1),
        ..flying
    };
    assert_eq!(
        pick(&mut tracker, renewed, airborne()),
        MovementMode::Flying
    );
}

/// Flight the server renews during a ride lasts on that mount and ends on the next one.
#[test]
fn changing_mounts_ends_flight_renewed_on_the_first() {
    for (next_mount, after) in [(1, MovementMode::Flying), (2, MovementMode::Walking)] {
        let mut tracker = ModeTracker::default();
        let flying = ModeIntent {
            can_fly: true,
            flight: FlightAuthority::Mutable(true),
            ability_sequence: Some(1),
            ..ModeIntent::default()
        };
        pick(&mut tracker, flying, airborne());
        pick(&mut tracker, riding(1, flying), airborne());
        assert!(!tracker.flying());
        let renewed = ModeIntent {
            ability_sequence: Some(2),
            ..flying
        };
        pick(&mut tracker, riding(1, renewed), airborne());
        assert!(tracker.flying());
        assert_eq!(
            pick(&mut tracker, riding(next_mount, renewed), airborne()),
            MovementMode::Riding
        );
        assert_eq!(tracker.flying(), after == MovementMode::Flying);
        assert_eq!(pick(&mut tracker, renewed, airborne()), after);
    }
}

/// Getting on clears only the ordinary flight ability, never one a higher layer fixes.
#[test]
fn mounting_keeps_flight_fixed_by_a_higher_layer() {
    let mut tracker = ModeTracker::default();
    let fixed = ModeIntent {
        flight: FlightAuthority::Fixed(true),
        ..ModeIntent::default()
    };
    pick(&mut tracker, fixed, airborne());
    for mount in [1, 1, 2] {
        pick(&mut tracker, riding(mount, fixed), airborne());
        assert!(tracker.flying(), "mount {mount}");
    }
    assert_eq!(pick(&mut tracker, fixed, airborne()), MovementMode::Flying);
}

#[test]
fn rides_classify_by_native_facts() {
    for (id, kind) in [
        ("minecraft:boat", RideKind::Boat),
        ("minecraft:chest_boat", RideKind::Boat),
        ("minecraft:minecart", RideKind::Minecart),
        ("minecraft:hopper_minecart", RideKind::Minecart),
        ("minecraft:horse", RideKind::Horse),
        ("minecraft:skeleton_horse", RideKind::Horse),
        ("minecraft:mule", RideKind::Horse),
        ("minecraft:pig", RideKind::Other),
        ("minecraft:strider", RideKind::Other),
    ] {
        assert_eq!(
            RideKind::from_native_class(
                assets::facts::entity::EntityFacts::pinned()
                    .get(id)
                    .native_class
            ),
            kind,
            "{id}"
        );
    }
}

/// A registered custom mount inherits steering from its pinned native base.
#[test]
fn registered_native_base_controls_mount_class() {
    use protocol::{
        ActorEvent, ActorIdentifier, ActorIdentifierRegistry, ActorKind, ActorSpawnEvent,
        WorldEvent,
    };
    use std::sync::Arc;
    for (base, expected) in [
        ("minecraft:boat", RideKind::Boat),
        ("minecraft:horse", RideKind::Horse),
        ("minecraft:minecart", RideKind::Minecart),
    ] {
        let class_key = assets::facts::entity::EntityFacts::pinned()
            .get(base)
            .class_key;
        assert_ne!(class_key, 0);
        let identifier: Arc<str> = format!("fixture:{class_key}").into();
        let mut authority = client_world::WorldAuthority::new(
            protocol::WorldBootstrap {
                dimension: 0,
                local_player_runtime_id: 1,
                local_player_unique_id: 1,
                player_position: [0.; 3],
                world_spawn_position: [0; 3],
                air_network_id: 0,
                block_network_ids_are_hashes: false,
            },
            Arc::new(assets::RuntimeAssets::diagnostic()),
            None,
            [0.; 3],
            None,
        );
        authority
            .apply_ordered_event(
                WorldEvent::Actor(ActorEvent::Identifiers(ActorIdentifierRegistry {
                    entries: Arc::from([ActorIdentifier {
                        identifier: identifier.clone(),
                        base_identifier: base.into(),
                    }]),
                    skipped: 0,
                })),
                Some(1),
            )
            .unwrap();
        authority
            .apply_ordered_event(
                WorldEvent::Actor(ActorEvent::Spawn(ActorSpawnEvent {
                    dimension: 0,
                    unique_id: 2,
                    runtime_id: 2,
                    kind: ActorKind::Entity { identifier },
                    position: [0.; 3],
                    velocity: [0.; 3],
                    pitch: 0.,
                    yaw: 0.,
                    head_yaw: 0.,
                    body_yaw: 0.,
                    held_item: Default::default(),
                    metadata: Arc::from([]),
                    attributes: Arc::from([]),
                    properties: Arc::from([]),
                    links: Arc::from([]),
                })),
                Some(2),
            )
            .unwrap();
        assert_eq!(
            RideKind::from_native_class(authority.actor(2).unwrap().entity_fact.native_class),
            expected
        );
    }
}

#[test]
fn losing_flight_permission_ends_flight() {
    let mut tracker = ModeTracker::default();
    let can = ModeIntent {
        can_fly: true,
        ..ModeIntent::default()
    };
    double_tap(&mut tracker, can, airborne());
    assert_eq!(
        pick(&mut tracker, ModeIntent::default(), airborne()),
        MovementMode::Walking
    );
}

#[test]
fn elytra_deploys_on_a_jump_press_and_stops_on_landing_or_water() {
    let mut tracker = ModeTracker::default();
    let intent = ModeIntent {
        elytra_ready: true,
        ..ModeIntent::default()
    };
    assert_eq!(
        pick(&mut tracker, intent, airborne()),
        MovementMode::Walking
    );
    assert_eq!(
        pick(&mut tracker, intent, pressed(airborne())),
        MovementMode::Gliding
    );
    assert_eq!(
        pick(&mut tracker, intent, airborne()),
        MovementMode::Gliding
    );
    let wet = ModeObservation {
        in_water: true,
        ..airborne()
    };
    assert_eq!(
        tracker.select(intent, wet, &Pool(20.0)).unwrap().mode,
        MovementMode::Walking
    );

    pick(&mut tracker, intent, pressed(airborne()));
    let landed = ModeObservation {
        on_ground: true,
        ..airborne()
    };
    assert_eq!(pick(&mut tracker, intent, landed), MovementMode::Walking);
}

/// Unlike water, lava neither prevents nor ends a glide.
#[test]
fn lava_does_not_end_a_glide() {
    let mut tracker = ModeTracker::default();
    let intent = ModeIntent {
        elytra_ready: true,
        ..ModeIntent::default()
    };
    let lava = Filled(sim::BlockPhysicsFlags::LAVA);
    for observed in [pressed(airborne()), airborne()] {
        assert_eq!(
            tracker.select(intent, observed, &lava).unwrap().mode,
            MovementMode::Gliding
        );
    }
}

#[test]
fn unequipped_jump_never_glides() {
    let mut tracker = ModeTracker::default();
    assert_eq!(
        pick(&mut tracker, ModeIntent::default(), pressed(airborne())),
        MovementMode::Walking
    );
}

/// A second press ends the glide only once it has lasted eleven ticks.
#[test]
fn a_fresh_jump_press_cancels_a_glide_after_eleven_ticks() {
    let mut tracker = ModeTracker::default();
    let intent = ModeIntent {
        elytra_ready: true,
        ..ModeIntent::default()
    };
    assert_eq!(
        pick(&mut tracker, intent, pressed(airborne())),
        MovementMode::Gliding
    );
    for _ in 0..9 {
        assert_eq!(
            pick(&mut tracker, intent, airborne()),
            MovementMode::Gliding
        );
    }
    assert_eq!(
        pick(&mut tracker, intent, pressed(airborne())),
        MovementMode::Gliding
    );
    assert_eq!(
        pick(&mut tracker, intent, pressed(airborne())),
        MovementMode::Walking
    );
}

/// With Instabuild, as in creative, a jump press never ends a glide.
#[test]
fn instabuild_keeps_gliding_through_a_jump_press() {
    let mut tracker = ModeTracker::default();
    let intent = ModeIntent {
        elytra_ready: true,
        instabuild: true,
        ..ModeIntent::default()
    };
    assert_eq!(
        pick(&mut tracker, intent, pressed(airborne())),
        MovementMode::Gliding
    );
    for _ in 0..GLIDE_CANCEL_TICKS {
        assert_eq!(
            pick(&mut tracker, intent, airborne()),
            MovementMode::Gliding
        );
    }
    assert_eq!(
        pick(&mut tracker, intent, pressed(airborne())),
        MovementMode::Gliding
    );
    let landed = ModeObservation {
        on_ground: true,
        ..airborne()
    };
    assert_eq!(
        pick(&mut tracker, intent, landed),
        MovementMode::Walking,
        "ground contact still ends the glide"
    );
}

/// Holding jump makes an Instabuild glide climb once its cancel window has passed;
/// without Instabuild the same hold never pushes the glide.
#[test]
fn held_jump_climbs_an_instabuild_glide_after_ten_ticks() {
    let held = ModeObservation {
        jump_down: true,
        ..airborne()
    };
    for instabuild in [true, false] {
        let mut tracker = ModeTracker::default();
        let intent = ModeIntent {
            elytra_ready: true,
            instabuild,
            ..ModeIntent::default()
        };
        let mut ascent = |observed| {
            let choice = tracker.select(intent, observed, &Ceiling(None)).unwrap();
            assert_eq!(choice.mode, MovementMode::Gliding);
            choice.glide_ascent
        };
        assert!(!ascent(pressed(airborne())));
        for tick in 1..GLIDE_CANCEL_TICKS {
            assert!(!ascent(held), "tick {tick} is inside the cancel window");
        }
        assert_eq!(ascent(held), instabuild);
        assert!(!ascent(airborne()), "releasing jump stops the climb");
    }
}

/// In creative the flight double-tap is what ends a glide: flight takes over.
#[test]
fn creative_double_tap_switches_a_glide_to_flight() {
    let mut tracker = ModeTracker::default();
    let intent = ModeIntent {
        elytra_ready: true,
        instabuild: true,
        can_fly: true,
        ..ModeIntent::default()
    };
    pick(&mut tracker, intent, pressed(airborne()));
    for _ in 0..GLIDE_CANCEL_TICKS {
        pick(&mut tracker, intent, airborne());
    }
    assert_eq!(
        pick(&mut tracker, intent, pressed(airborne())),
        MovementMode::Gliding
    );
    assert_eq!(
        pick(&mut tracker, intent, pressed(airborne())),
        MovementMode::Flying
    );
}

/// The tick count of a glide the server ended lasts into the next tick: a press on that
/// tick starts and ends a glide, and the count starts again on the tick after it.
#[test]
fn a_glide_the_server_ended_refuses_one_on_the_next_tick() {
    let mut tracker = ModeTracker::default();
    let intent = ModeIntent {
        elytra_ready: true,
        ..ModeIntent::default()
    };
    pick(&mut tracker, intent, pressed(airborne()));
    for _ in 0..12 {
        pick(&mut tracker, intent, airborne());
    }
    let mut poses = tracker.pose_flags();
    poses.gliding = false;
    tracker.adopt_pose_flags(poses);
    let mut later = tracker;
    let refused = tracker
        .select(intent, pressed(airborne()), &Ceiling(None))
        .unwrap();
    assert_eq!(
        (refused.mode, refused.refused_glide),
        (MovementMode::Walking, true)
    );
    pick(&mut later, intent, airborne());
    for mut tracker in [tracker, later] {
        let choice = tracker
            .select(intent, pressed(airborne()), &Ceiling(None))
            .unwrap();
        assert_eq!(
            (choice.mode, choice.refused_glide),
            (MovementMode::Gliding, false)
        );
    }
    assert_eq!(
        pick(&mut tracker, intent, pressed(airborne())),
        MovementMode::Gliding
    );
    assert_eq!(
        pick(&mut tracker, intent, pressed(airborne())),
        MovementMode::Gliding,
        "a press one tick into the new glide cannot cancel it"
    );
}

/// Climbable feet end a glide; powder snow does only for a wearer who can stand on it.
#[test]
fn climbable_feet_end_a_glide() {
    let intent = ModeIntent {
        elytra_ready: true,
        ..ModeIntent::default()
    };
    let glide = |intent, world: &Filled| {
        let mut tracker = ModeTracker::default();
        tracker
            .select(intent, pressed(airborne()), world)
            .unwrap()
            .mode
    };
    let ladder = Filled(sim::BlockPhysicsFlags::CLIMBABLE);
    assert_eq!(glide(intent, &ladder), MovementMode::Walking);
    let snow = Filled(sim::BlockPhysicsFlags::POWDER_SNOW);
    assert_eq!(glide(intent, &snow), MovementMode::Gliding);
    let booted = ModeIntent {
        can_stand_on_snow: true,
        ..intent
    };
    assert_eq!(glide(booted, &snow), MovementMode::Walking);
}

/// A second press within six ticks of the first toggles flight.
#[test]
fn flight_double_tap_window_lasts_seven_ticks() {
    let intent = ModeIntent {
        can_fly: true,
        ..ModeIntent::default()
    };
    for (idle_ticks, toggles) in [(5, true), (6, false)] {
        let mut tracker = ModeTracker::default();
        assert_eq!(
            pick(&mut tracker, intent, pressed(airborne())),
            MovementMode::Walking
        );
        for _ in 0..idle_ticks {
            pick(&mut tracker, intent, airborne());
        }
        let mode = pick(&mut tracker, intent, pressed(airborne()));
        assert_eq!(mode == MovementMode::Flying, toggles, "{idle_ticks}");
    }
}

#[test]
fn sprint_starts_swimming_and_continuation_survives_sprint_clear() {
    let mut tracker = ModeTracker::default();
    let swim = ModeObservation {
        in_water: true,
        sprinting: true,
        move_forward: 1.0,
        ..airborne()
    };
    let intent = ModeIntent::default();
    let deep = Pool(20.0);
    assert_eq!(
        tracker.select(intent, swim, &deep).unwrap().mode,
        MovementMode::Swimming
    );
    let stopped = ModeObservation {
        sprinting: false,
        ..swim
    };
    assert_eq!(
        tracker.select(intent, stopped, &deep).unwrap().mode,
        MovementMode::Swimming
    );
    let idle = ModeObservation {
        move_forward: 0.0,
        ..stopped
    };
    assert_eq!(
        tracker.select(intent, idle, &deep).unwrap().mode,
        MovementMode::Walking
    );
}

#[test]
fn a_stranded_swimmer_crawls_until_standing_fits() {
    let mut tracker = ModeTracker {
        mode: MovementMode::Swimming,
        poses: crate::movement::PoseFlags {
            swimming: true,
            ..Default::default()
        },
        ..ModeTracker::default()
    };
    let observed = ModeObservation {
        on_ground: true,
        feet: Vec3::new(0.0, 0.0, 0.0),
        ..airborne()
    };
    let low = tracker
        .select(ModeIntent::default(), observed, &Ceiling(Some(1.0)))
        .unwrap();
    assert_eq!(low.mode, MovementMode::Crawling);
    let open = tracker
        .select(ModeIntent::default(), observed, &Ceiling(None))
        .unwrap();
    assert_eq!(open.mode, MovementMode::Walking);
    assert!(!open.forced_sneak);
}

#[test]
fn closing_a_low_ceiling_starts_crawling_from_standing() {
    let mut tracker = ModeTracker::default();
    let observed = ModeObservation {
        on_ground: true,
        feet: Vec3::new(0.0, 0.0, 0.0),
        ..airborne()
    };
    let choice = tracker
        .select(ModeIntent::default(), observed, &Ceiling(Some(1.0)))
        .unwrap();
    assert_eq!(choice.mode, MovementMode::Crawling);
    assert!(!choice.forced_sneak);
}

#[test]
fn a_gap_that_fits_a_sneak_but_not_a_stand_forces_the_sneak_pose() {
    let mut tracker = ModeTracker::default();
    let observed = ModeObservation {
        on_ground: true,
        feet: Vec3::new(0.0, 0.0, 0.0),
        ..airborne()
    };
    let choice = tracker
        .select(ModeIntent::default(), observed, &Ceiling(Some(1.6)))
        .unwrap();
    assert_eq!(choice.mode, MovementMode::Walking);
    assert!(choice.forced_sneak);
}

/// A level older than 1.20.20 never crawls into a gap: the sneak control can start there but
/// not end, and resets keep the rule.
#[test]
fn an_older_level_stays_upright_in_a_gap_only_a_crawl_fits() {
    let observed = ModeObservation {
        on_ground: true,
        feet: Vec3::new(0.0, 0.0, 0.0),
        ..airborne()
    };
    for (version, ceiling) in [([1, 20, 19], 1.0), ([1, 19, 80], 1.6)] {
        let mut tracker = ModeTracker::default();
        tracker.set_base_game_version(Some(version));
        tracker.reset();
        for (held, sneaking) in [(false, false), (true, true), (false, true)] {
            let observed = ModeObservation {
                sneaking: held,
                ..observed
            };
            let choice = tracker
                .select(ModeIntent::default(), observed, &Ceiling(Some(ceiling)))
                .unwrap();
            assert_eq!(choice.mode, MovementMode::Walking);
            assert_eq!(choice.sneaking, sneaking);
        }
    }
    let mut tracker = ModeTracker::default();
    tracker.set_base_game_version(Some([1, 20, 20]));
    let choice = tracker
        .select(ModeIntent::default(), observed, &Ceiling(Some(1.0)))
        .unwrap();
    assert_eq!(choice.mode, MovementMode::Crawling);
}

/// Shallow water with the head above the surface never starts a swim; a swimmer keeps going.
#[test]
fn a_swim_starts_only_with_the_head_in_water() {
    let sprinting = ModeObservation {
        in_water: true,
        sprinting: true,
        move_forward: 1.0,
        ..airborne()
    };
    let shallow = Pool(10.9);
    let mut walker = ModeTracker::default();
    let choice = walker
        .select(ModeIntent::default(), sprinting, &shallow)
        .unwrap();
    assert_eq!(choice.mode, MovementMode::Walking);

    let mut swimmer = ModeTracker {
        mode: MovementMode::Swimming,
        poses: crate::movement::PoseFlags {
            swimming: true,
            ..Default::default()
        },
        ..ModeTracker::default()
    };
    let choice = swimmer
        .select(ModeIntent::default(), sprinting, &shallow)
        .unwrap();
    assert_eq!(choice.mode, MovementMode::Swimming);
}

/// Live strict-server case: a sprinting swimmer rises with jump held until its
/// swimming body's liquid probe clears the surface. That tick ends the swim and
/// the sprint together, so travel uses the unsprinted air acceleration.
#[test]
fn a_swimmer_leaving_the_water_stops_sprinting_with_the_swim() {
    let pool = Pool(10.0);
    let swimmer = ModeTracker {
        mode: MovementMode::Swimming,
        poses: crate::movement::PoseFlags {
            swimming: true,
            ..Default::default()
        },
        sprinting: true,
        previous_jumping: true,
        ..ModeTracker::default()
    };
    let rising = |depth: f64| ModeObservation {
        feet: Vec3::new(0.5, 10.0 - depth, 0.5),
        in_water: true,
        sprinting: true,
        sprint_down: true,
        move_forward: 1.0,
        pitch: 3.31,
        liquid_attach_height: sim::PLAYER_WIDTH as f32 * 0.9,
        liquid_contact_height: Some(sim::PLAYER_WIDTH),
        jump_down: true,
        ..airborne()
    };

    // The probe collapses to the swimming body's centre; still below the surface.
    let mut wet = swimmer;
    let choice = wet
        .select(ModeIntent::default(), rising(0.4), &pool)
        .unwrap();
    assert_eq!(choice.mode, MovementMode::Swimming);
    assert!(choice.sprinting);

    // Feet 0.258 below the surface put that centre above it.
    let mut surfacing = swimmer;
    let choice = surfacing
        .select(ModeIntent::default(), rising(0.258), &pool)
        .unwrap();
    assert_eq!(choice.mode, MovementMode::Walking);
    assert!(!choice.sprinting);

    // The held sprint control starts again on the next dry tick.
    let airborne_again = ModeObservation {
        feet: Vec3::new(0.5, 10.2, 0.5),
        liquid_contact_height: Some(sim::PLAYER_HEIGHT),
        ..rising(0.0)
    };
    let choice = surfacing
        .select(ModeIntent::default(), airborne_again, &pool)
        .unwrap();
    assert_eq!(choice.mode, MovementMode::Walking);
    assert!(choice.sprinting);
}

/// A wet non-swimmer stops sprinting when the previous tick held jump. The swim
/// trigger still reads the sprint intent from before that stop.
#[test]
fn a_wet_non_swimmer_stops_sprinting_after_a_held_jump() {
    let sprint = ModeObservation {
        in_water: true,
        sprinting: true,
        sprint_down: true,
        move_forward: 1.0,
        ..airborne()
    };
    let shallow = Pool(10.9);
    for (previous, jumping, expected) in [
        (MovementMode::Walking, false, true),
        (MovementMode::Walking, true, false),
        // Flight leaves no jump behind.
        (MovementMode::Flying, true, true),
    ] {
        let mut tracker = ModeTracker {
            mode: previous,
            sprinting: true,
            previous_jumping: jumping,
            previous_flight: previous == MovementMode::Flying,
            ..ModeTracker::default()
        };
        let choice = tracker
            .select(ModeIntent::default(), sprint, &shallow)
            .unwrap();
        assert_eq!(choice.mode, MovementMode::Walking, "{previous:?} {jumping}");
        assert_eq!(choice.sprinting, expected, "{previous:?} {jumping}");
    }
    // Out of the water a held jump keeps the sprint.
    let mut dry = ModeTracker {
        sprinting: true,
        previous_jumping: true,
        ..ModeTracker::default()
    };
    let choice = dry
        .select(ModeIntent::default(), sprint, &Ceiling(None))
        .unwrap();
    assert!(choice.sprinting);

    let mut diver = ModeTracker {
        sprinting: true,
        previous_jumping: true,
        ..ModeTracker::default()
    };
    let choice = diver
        .select(ModeIntent::default(), sprint, &Pool(20.0))
        .unwrap();
    assert_eq!(choice.mode, MovementMode::Swimming);
    assert!(!choice.sprinting);
    // Swimming in water skips the stop, so the held control restarts the sprint.
    let choice = diver
        .select(ModeIntent::default(), sprint, &Pool(20.0))
        .unwrap();
    assert_eq!(choice.mode, MovementMode::Swimming);
    assert!(choice.sprinting);
}

/// After a liquid stop, a held sprint control whose start is refused does not
/// re-arm the stale latched request; only an actual restart does.
#[test]
fn a_refused_restart_keeps_the_stale_sprint_request_released() {
    let mut tracker = ModeTracker {
        mode: MovementMode::Swimming,
        poses: crate::movement::PoseFlags {
            swimming: true,
            ..Default::default()
        },
        sprinting: true,
        ..ModeTracker::default()
    };
    let dry = ModeObservation {
        sprinting: true,
        move_forward: 1.0,
        liquid_contact_height: Some(sim::PLAYER_WIDTH),
        ..airborne()
    };
    assert!(
        !tracker
            .select(ModeIntent::default(), dry, &Ceiling(None))
            .unwrap()
            .sprinting
    );
    let refused = ModeObservation {
        sprint_down: true,
        move_forward: 0.5,
        ..dry
    };
    assert!(
        !tracker
            .select(ModeIntent::default(), refused, &Ceiling(None))
            .unwrap()
            .sprinting
    );
    assert!(
        !tracker
            .select(ModeIntent::default(), dry, &Ceiling(None))
            .unwrap()
            .sprinting
    );
}

/// A retained swim flag controls the liquid sprint stop even when flight owns travel.
#[test]
fn a_swim_surface_stop_uses_the_pose_flag_during_flight() {
    for swimming in [false, true] {
        let mut tracker = ModeTracker {
            mode: MovementMode::Flying,
            poses: crate::movement::PoseFlags {
                swimming,
                ..Default::default()
            },
            sprinting: true,
            ..Default::default()
        };
        let choice = tracker
            .select(
                ModeIntent {
                    flight: FlightAuthority::Fixed(true),
                    ..Default::default()
                },
                ModeObservation {
                    sprinting: true,
                    sprint_down: true,
                    move_forward: 1.0,
                    ..airborne()
                },
                &Ceiling(None),
            )
            .unwrap();
        assert_eq!(choice.mode, MovementMode::Flying);
        assert_eq!(choice.sprinting, !swimming);
    }
}

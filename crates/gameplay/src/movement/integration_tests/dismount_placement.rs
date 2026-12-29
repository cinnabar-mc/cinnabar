/// An endless floor of whole blocks whose top is `y = 1`, each collider attributed to its cell.
struct BlockFloor;

impl CollisionWorld for BlockFloor {
    fn registry_identity(&self) -> CollisionRegistryIdentity {
        fixture_world_identity(1).registry
    }

    fn collision_boxes(&self, query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        let colliders = self.collision_boxes_with_provenance(query)?;
        Ok(CollisionQuery {
            value: colliders
                .value
                .into_iter()
                .map(|collider| collider.aabb)
                .collect(),
            identity: colliders.identity,
        })
    }

    fn collision_boxes_with_provenance(
        &self,
        query: Aabb,
    ) -> Result<CollisionQuery<Vec<sim::ProvenancedCollider>>, WorldQueryError> {
        let mut value = Vec::new();
        let cells = |min: f64, max: f64| min.floor() as i32 - 1..=max.floor() as i32 + 1;
        for x in cells(query.min.x, query.max.x) {
            for z in cells(query.min.z, query.max.z) {
                let min = Vec3::new(f64::from(x), 0.0, f64::from(z));
                let aabb = Aabb::new(min, min + Vec3::ONE);
                if aabb.intersects(query) {
                    value.push(sim::ProvenancedCollider {
                        aabb,
                        block: Some([x, 0, z]),
                        runtime_id: None,
                        cell_has_scaffolding: Some(false),
                    });
                }
            }
        }
        Ok(CollisionQuery {
            value,
            identity: fixture_world_identity(1),
        })
    }

    fn block_physics(&self, block: [i32; 3]) -> Result<sim::BlockPhysicsSample, WorldQueryError> {
        VersionedFloor(1).block_physics(block)
    }
}

/// [`BlockFloor`] as dirt path, a sixteenth lower, except for one full block to the south.
struct PathFloor;

impl CollisionWorld for PathFloor {
    fn registry_identity(&self) -> CollisionRegistryIdentity {
        BlockFloor.registry_identity()
    }

    fn collision_boxes(&self, query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        let colliders = self.collision_boxes_with_provenance(query)?;
        Ok(CollisionQuery {
            value: colliders
                .value
                .into_iter()
                .map(|collider| collider.aabb)
                .collect(),
            identity: colliders.identity,
        })
    }

    fn collision_boxes_with_provenance(
        &self,
        query: Aabb,
    ) -> Result<CollisionQuery<Vec<sim::ProvenancedCollider>>, WorldQueryError> {
        let mut colliders = BlockFloor.collision_boxes_with_provenance(query)?;
        for collider in &mut colliders.value {
            if collider.block != Some([0, 0, 1]) {
                collider.aabb.max.y = 0.9375;
            }
        }
        colliders
            .value
            .retain(|collider| collider.aabb.intersects(query));
        Ok(colliders)
    }

    fn block_physics(&self, block: [i32; 3]) -> Result<sim::BlockPhysicsSample, WorldQueryError> {
        BlockFloor.block_physics(block)
    }
}

/// `frame` with the player steering its boat, the bottom of its hull at `hull`.
fn steering(
    frame: super::PhysicsFrameInput,
    hull: [f32; 3],
    velocity: [f32; 3],
) -> super::PhysicsFrameInput {
    let mut frame = with_hull_at(frame, hull);
    frame.facts.vehicle = Some(super::vehicle::SteeredVehicle {
        runtime_id: 7,
        unique_id: -7,
        body: sim::BoatBody {
            width: 1.4,
            height: 0.455,
            height_offset: BOAT_ORIGIN,
        }
        .into(),
        position: [hull[0], hull[1] + BOAT_ORIGIN, hull[2]],
        yaw: 0.0,
        velocity,
        seat: [0.0, -SEAT_DEPTH, 0.0],
        revision: client_world::VehicleRevision { pose: 0, motion: 0 },
        placed_at: 0,
    });
    frame.facts.vehicle_controlled_locally = true;
    frame
}

/// Rides the boat of `riding`'s frames for a tick in `world`, then presses sneak: the position
/// the stop-riding request reports.
fn exit_from(
    world: &impl CollisionWorld,
    riding: impl Fn(super::PhysicsFrameInput) -> super::PhysicsFrameInput,
) -> [f32; 3] {
    let mut rider = Rider::new();
    let ride = riding(boat_frame(false));
    let steered = ride.facts.vehicle.is_some();
    rider.advance_in(ride, world);
    assert_eq!(rider.physics.mode(), sim::MovementMode::Riding);
    assert_eq!(rider.physics.predicted_vehicle_feed().is_some(), steered);
    rider.flush_movement();
    let press = sneak_press(speed_frame(Default::default()).delta);
    rider.advance_in(riding(press), world);
    assert_ne!(rider.physics.mode(), sim::MovementMode::Riding);
    assert_eq!(rider.sent.len(), 1, "{:?}", rider.sent);
    rider.sent[0]
}

/// Getting off a boat resting on land stands the rider on the ground beside it and reports
/// that position, rather than leaving it on a seat sunk into the ground.
#[test]
fn getting_off_a_boat_on_land_stands_the_rider_beside_it() {
    let mut rider = Rider::new();
    rider.get_off(speed_frame(Default::default()).delta);
    assert_ne!(rider.physics.mode(), sim::MovementMode::Riding);
    let feet = rider.physics.state().unwrap().position;
    assert!(
        (feet.x - 0.5).abs() < 1.0e-4 && (feet.z + 0.5).abs() < 1.0e-4,
        "a still boat puts its rider on its north side: {feet:?}"
    );
    assert!(
        (1.0..1.01).contains(&feet.y),
        "the rider stands on the ground, not in it: {feet:?}"
    );
    let exit = [0.5, 1.001 + protocol::PLAYER_NETWORK_OFFSET, -0.5];
    assert!(
        rider.sent.len() == 1 && close(rider.sent[0], exit),
        "the request reports where the rider got off: {:?}",
        rider.sent
    );

    // The server's link lags the request; the rider stays off the boat meanwhile.
    rider.advance(boat_frame(false));
    assert_ne!(rider.physics.mode(), sim::MovementMode::Riding);
    assert_eq!(rider.sent.len(), 1, "the request is sent once");
    rider.server_links();
    let mut unlinked = boat_frame(false);
    unlinked.facts = unlinked.facts.off_mount();
    rider.advance(unlinked);
    // Riding again once the server links the rider anew.
    rider.server_links();
    rider.advance(boat_frame(false));
    assert_eq!(rider.physics.mode(), sim::MovementMode::Riding);
}

/// With no floor in reach, as on open water, the rider reports a place half its scaled height
/// above its seat, rather than a seat that sinks it through the boat.
#[test]
fn getting_off_a_boat_on_open_water_lifts_the_rider_off_its_seat() {
    let hull = [0.5, 5.5, 0.5];
    for scale in [0.5, 1.0, 2.0] {
        let exit = exit_from(&BlockFloor, |frame| {
            let mut frame = with_hull_at(frame, hull);
            if let Some(mount) = &mut frame.facts.mount {
                mount.rider_scale = scale;
            }
            frame
        });
        let feet = hull[1] - SEAT_DEPTH + sim::PLAYER_HEIGHT as f32 * scale * 0.5 + 0.001;
        let expected = [0.5, feet + protocol::PLAYER_NETWORK_OFFSET, 0.5];
        assert!(
            close(exit, expected),
            "scale {scale}: {exit:?} != {expected:?}"
        );
    }
}

/// A rider leaves from the seat its moving mount is heading for, and rises off the seat it still
/// sits on when nothing is free there.
#[test]
fn a_moving_mount_puts_its_rider_beside_the_place_it_heads_for() {
    let heading = |hull: [f32; 3]| {
        exit_from(&BlockFloor, |frame| {
            let mut frame = with_hull_at(frame, hull);
            frame.facts.mount = frame
                .facts
                .mount
                .map(|mount| super::local_facts::MountFacts {
                    position: [2.5, mount.position[1], 0.5],
                    motion: [2.0, 0.0, 0.0],
                    seat: Some([2.75, hull[1] - SEAT_DEPTH, 0.5]),
                    ..mount
                });
            frame
        })
    };
    let beside = [2.75, 1.001 + protocol::PLAYER_NETWORK_OFFSET, 1.5];
    let exit = heading([0.5, 1.0, 0.5]);
    assert!(close(exit, beside), "{exit:?} != {beside:?}");
    let raised = 5.5 - SEAT_DEPTH + sim::PLAYER_HEIGHT as f32 * 0.5 + 0.001;
    let risen = [0.5, raised + protocol::PLAYER_NETWORK_OFFSET, 0.5];
    let exit = heading([0.5, 5.5, 0.5]);
    assert!(close(exit, risen), "{exit:?} != {risen:?}");
}

/// The request carries vanilla's height to the last bit.
#[test]
fn the_request_reports_the_exact_exit_height() {
    let exit = exit_from(&BlockFloor, |frame| {
        let mut frame = with_hull_at(frame, [0.5, 6.377, 0.5]);
        frame.facts.ride_seat = Some([0.5, 6.152, 0.5]);
        frame
    });
    assert_eq!(exit[1].to_bits(), 0x410a_c4a7, "{exit:?}");
}

/// A hull resting below a block's top keeps the boat's origin in the block above, where the
/// search starts: the full block beside the boat is level with it, the path is not. Streamed
/// and predicted boats agree.
#[test]
fn the_exit_search_starts_at_the_boat_s_origin() {
    let hull = [0.5, 0.9375, 0.25];
    let expected = [0.5, 1.001 + protocol::PLAYER_NETWORK_OFFSET, 1.25];
    let streamed = exit_from(&PathFloor, |frame| with_hull_at(frame, hull));
    assert!(close(streamed, expected), "{streamed:?} != {expected:?}");
    let steered = exit_from(&PathFloor, |frame| steering(frame, hull, [0.0; 3]));
    assert!(close(steered, expected), "{steered:?} != {expected:?}");
}

/// A boat the player steers east puts its rider on its south side, also after the server
/// replaced only the boat's motion, which leaves the predicted pose current.
#[test]
fn a_steered_boat_keeps_its_predicted_heading_through_a_motion_update() {
    let exit = exit_from(&BlockFloor, |frame| {
        let motion = u64::from(frame.sneak.pressed);
        let mut frame = steering(frame, [0.5, 1.0, 0.5], [0.3, 0.0, 0.0]);
        if let Some(vehicle) = &mut frame.facts.vehicle {
            vehicle.revision.motion = motion;
        }
        frame
    });
    let expected = [0.8, 1.001 + protocol::PLAYER_NETWORK_OFFSET, 1.5];
    assert!(close(exit, expected), "{exit:?} != {expected:?}");
}

/// Far from the origin a boat moves in steps of 1/256 of a block, so one whose velocity counts
/// as still can travel far enough in a tick to have a heading. The travel decides its side.
#[test]
fn a_far_boat_s_travel_decides_the_side_its_rider_gets_off() {
    let exit = exit_from(&BlockFloor, |frame| {
        steering(frame, [40_000.5, 1.0, 0.5], [0.0098, 0.0, 0.0])
    });
    let expected = [
        40_000.5 + 3.0 / 256.0,
        1.001 + protocol::PLAYER_NETWORK_OFFSET,
        1.5,
    ];
    assert!(close(exit, expected), "{exit:?} != {expected:?}");
}

/// A boat goes on with the motion of its last ride after its rider got off, by its own press or
/// the server's link, and walked.
#[test]
fn a_boat_goes_on_from_the_ride_before_a_walk() {
    let row = || {
        let mut frame = steering(boat_frame(false), [0.5, 1.0, 0.5], [0.0; 3]);
        frame.movement = [0.0, 1.0];
        frame.raw_movement = [0.0, 1.0];
        frame
    };
    let speed = |rider: &Rider| {
        let [x, _, z] = rider.physics.predicted_vehicle_feed().unwrap().velocity;
        x.hypot(z)
    };
    for pressed in [false, true] {
        let mut rider = Rider::new();
        rider.advance(row());
        assert_eq!(speed(&rider), 0.0, "a new ride starts at rest");
        for _ in 0..6 {
            rider.advance(row());
            rider.flush_movement();
        }
        assert!(speed(&rider) > 0.01);
        if pressed {
            let mut press = row();
            press.sneak = sneak_press(press.delta).sneak;
            rider.advance(press);
        }
        assert_eq!(rider.left_on_client, pressed);
        for _ in 0..3 {
            rider.advance(speed_frame(Default::default()));
        }
        assert_eq!(rider.physics.predicted_vehicle_feed(), None);
        rider.server_links();
        rider.advance(row());
        assert!(speed(&rider) > 0.01, "pressed {pressed}");
    }
}

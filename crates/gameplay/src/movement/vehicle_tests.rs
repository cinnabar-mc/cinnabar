use super::*;
use crate::test_support::lake::{Lake, OAK, boat};
use sim::{Aabb, BlockPhysicsSample, CollisionQuery, WorldQueryError};

/// A lake whose terrain beyond x = 100 is unloaded.
struct EdgeLake;

impl CollisionWorld for EdgeLake {
    fn ensure_movement_origin(&self, feet: sim::Vec3) -> Result<(), WorldQueryError> {
        if feet.x >= 100.0 {
            return Err(WorldQueryError::UnloadedChunk(world::ChunkKey {
                dimension: 0,
                x: 6,
                z: 0,
            }));
        }
        Ok(())
    }
    fn collision_boxes(&self, query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        Lake.collision_boxes(query)
    }
    fn primary_is_air(
        &self,
        block: [i32; 3],
    ) -> Result<Option<CollisionQuery<bool>>, WorldQueryError> {
        Lake.primary_is_air(block)
    }
    fn block_physics(&self, block: [i32; 3]) -> Result<BlockPhysicsSample, WorldQueryError> {
        Lake.block_physics(block)
    }
}

const HISTORY: usize = 40;
/// A turn that still makes a correction disagree.
const LEAST_TURN: f32 = 2.0e-4;
const FORWARD: RiderControls = RiderControls::steering([0.0, 1.0]);

/// Steps and commits ticks `first..first + ticks`, returning the last sample.
fn drive(
    prediction: &mut VehiclePrediction,
    vehicle: SteeredVehicle,
    first: u64,
    ticks: u64,
) -> PredictedVehicleSample {
    let mut sample = None;
    for tick in first..first + ticks {
        prediction
            .step(0, Some(vehicle), FORWARD, &Lake)
            .unwrap()
            .unwrap();
        sample = prediction.commit(tick, HISTORY);
    }
    sample.unwrap()
}

#[test]
fn rowing_moves_the_boat_and_seats_the_rider_on_it() {
    let mut prediction = VehiclePrediction::default();
    let first = drive(&mut prediction, boat(), 1, 1);
    assert_eq!(first.unique_id, -7);
    let sample = drive(&mut prediction, boat(), 2, 20);
    assert!(sample.position[0] > first.position[0] + 1.0);
    assert!(sample.velocity[0] > 0.1);
    assert_eq!(sample.rotation, [0.0, 0.0]);

    let seat = prediction
        .step(0, Some(boat()), FORWARD, &Lake)
        .unwrap()
        .unwrap();
    let after = prediction.commit(22, HISTORY).unwrap();
    assert_eq!(seat[0], after.position[0]);
    assert!((seat[1] - (after.position[1] - OAK.height_offset - 0.2)).abs() < 1.0e-6);

    let feed = prediction.feed(1.0).unwrap();
    assert_eq!(feed.runtime_id, 7);
    assert_eq!(feed.position[0], after.position[0]);
    assert!((feed.position[1] - (after.position[1] - OAK.height_offset)).abs() < 1.0e-6);
}

/// A replay repeats the server move a tick took, from wherever the correction puts the vehicle.
#[test]
fn a_replay_repeats_a_server_move() {
    let mut prediction = VehiclePrediction::default();
    let before = drive(&mut prediction, boat(), 1, 20);
    let moved = SteeredVehicle {
        position: [3.5, 62.6, 3.5],
        yaw: 326.25,
        revision: client_world::VehicleRevision { pose: 1, motion: 0 },
        ..boat()
    };
    let first = drive(&mut prediction, moved, 21, 1);
    let correction = VehicleCorrection {
        runtime_id: 7,
        revision: moved.revision,
        tick: 20,
        position: [before.position[0], before.position[1], 3.5],
        velocity: before.velocity,
        rotation: before.rotation,
        angular_velocity: None,
        on_ground: false,
    };
    prediction.correct(&correction, &Lake).unwrap();
    let state = &prediction.session.as_ref().unwrap().state;
    assert_eq!(state.position()[0], first.position[0]);
    assert!((state.position()[2] - 3.5).abs() < 0.05);
    assert_eq!(state.velocity()[0], first.velocity[0]);
    assert_eq!(state.yaw(), first.rotation[1]);
    assert!((state.yaw() + 11.25).abs() < 1.0e-4);
}

/// Getting off reads the last tick's travel, which a blocked frame's render reset keeps and a
/// replayed correction replaces.
#[test]
fn the_last_tick_s_travel_outlives_a_blocked_frame() {
    let mut prediction = VehiclePrediction::default();
    let before = drive(&mut prediction, boat(), 1, 20);
    let after = drive(&mut prediction, boat(), 21, 1);
    let moved: [f32; 3] = std::array::from_fn(|axis| after.position[axis] - before.position[axis]);
    assert!(moved[0] > 0.0);
    assert_eq!(prediction.travel(), moved);
    prediction.finish_interpolation();
    assert_eq!(prediction.travel(), moved);

    let stopped = VehicleCorrection {
        runtime_id: 7,
        revision: client_world::VehicleRevision { pose: 0, motion: 0 },
        tick: 20,
        position: before.position,
        velocity: [0.0; 3],
        rotation: before.rotation,
        angular_velocity: Some(0.0),
        on_ground: false,
    };
    prediction.correct(&stopped, &Lake).unwrap();
    let replayed = prediction.travel()[0];
    assert!(
        replayed < moved[0],
        "{replayed} is not less than {}",
        moved[0]
    );
}

/// A server move of the steered boat takes it a third of the way there and round, at rest. The
/// correction the server sends next brings it the rest.
#[test]
fn a_server_move_nudges_a_steered_boat() {
    let mut prediction = VehiclePrediction::default();
    let before = drive(&mut prediction, boat(), 1, 20);
    let teleported = SteeredVehicle {
        position: [40.5, 62.6, 40.5],
        yaw: 90.0,
        revision: client_world::VehicleRevision { pose: 1, motion: 0 },
        ..boat()
    };
    let nudged = drive(&mut prediction, teleported, 21, 1);
    let third = |axis: usize| {
        before.position[axis] + (teleported.position[axis] - before.position[axis]) / 3.0
    };
    assert!((nudged.position[2] - third(2)).abs() < 0.1, "{nudged:?}");
    assert!((nudged.rotation[1] - 30.0).abs() < 1.0e-3, "{nudged:?}");
    let gained = nudged.position[0] - third(0);
    assert!(gained > 0.0 && gained < before.velocity[0], "{nudged:?}");
    let next = drive(&mut prediction, teleported, 22, 1);
    assert!((next.position[2] - third(2)).abs() < 0.2, "{next:?}");
}

#[test]
fn leaving_the_boat_stops_predicting_it() {
    let mut prediction = VehiclePrediction::default();
    drive(&mut prediction, boat(), 1, 3);
    assert_eq!(prediction.step(0, None, FORWARD, &Lake), Ok(None));
    assert_eq!(prediction.commit(4, HISTORY), None);
    assert_eq!(prediction.feed(1.0), None);
}

/// A boat keeps its paddles and motion from one ride to the next, unless the server moved it,
/// which stops it. The keys reach the paddles from the second tick on.
#[test]
fn a_boat_goes_on_from_its_last_ride() {
    for moved in [false, true] {
        let mut prediction = VehiclePrediction::default();
        let last = drive(&mut prediction, boat(), 1, 15);
        let paddles = prediction.session.as_ref().unwrap().state.boat().paddles;
        prediction.step(0, None, FORWARD, &Lake).unwrap();
        let again = SteeredVehicle {
            position: last.position,
            velocity: [9.0; 3],
            revision: client_world::VehicleRevision { pose: 0, motion: 1 },
            placed_at: u64::from(moved),
            ..boat()
        };
        let first = drive(&mut prediction, again, 30, 1);
        let state = prediction.session.as_ref().unwrap().state.boat();
        assert_eq!(state.paddles.force, paddles.force.map(|force| force * 0.5));
        assert_eq!(state.paddles.clock, paddles.clock + 1);
        let push = 2.0 * state.paddles.force[0] * 0.013_75;
        let kept = if moved { 0.0 } else { last.velocity[0] * 0.81 };
        assert!((first.velocity[0] - kept - push * 0.9).abs() < 0.01);
        drive(&mut prediction, again, 31, 1);
        let state = prediction.session.as_ref().unwrap().state.boat();
        assert_eq!(state.paddles.force, [3.0; 2], "a new stroke");
    }
}

/// An unmoved boat still owes the slowed move when its rider gets back in.
#[test]
fn remounting_a_boat_keeps_its_pending_slowdown() {
    struct Sticky(sim::BlockPhysicsFlags);

    impl CollisionWorld for Sticky {
        fn collision_boxes(
            &self,
            query: Aabb,
        ) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
            Lake.collision_boxes(query)
        }

        fn block_physics(&self, block: [i32; 3]) -> Result<BlockPhysicsSample, WorldQueryError> {
            let mut sample = Lake.block_physics(block)?;
            sample.layers[0].flags = self.0;
            sample.layers[0].horizontal_speed_factor = 0.9;
            Ok(sample)
        }
    }

    for (block, factor) in [
        (sim::BlockPhysicsFlags::COBWEB, 0.25),
        (sim::BlockPhysicsFlags::POWDER_SNOW, 0.9),
    ] {
        let mut prediction = VehiclePrediction::default();
        let mut vehicle = SteeredVehicle {
            position: [0.5, 70.0, 0.5],
            velocity: [0.5, 0.0, 0.0],
            ..boat()
        };
        prediction
            .step(0, Some(vehicle), FORWARD, &Sticky(block))
            .unwrap();
        let last = prediction.commit(1, HISTORY).unwrap();
        assert_eq!(last.velocity[0], 0.5);
        prediction.step(0, None, FORWARD, &Lake).unwrap();
        vehicle.position = last.position;
        let resumed = drive(&mut prediction, vehicle, 3, 1);
        let moved = resumed.position[0] - last.position[0];
        assert!((moved - last.velocity[0] * factor).abs() < 1.0e-6);
        assert_eq!(resumed.velocity[0], 0.0);
    }
}

/// A correction within the limits of what its tick predicted changes nothing. A turn has a
/// limit of its own.
#[test]
fn a_correction_that_agrees_is_ignored() {
    for (offset, turn, applied) in [
        (0.001, 0.0, false),
        (0.01, 0.0, true),
        (0.0, 0.00005, false),
        (0.0, 0.0002, true),
    ] {
        let mut prediction = VehiclePrediction::default();
        let at = drive(&mut prediction, boat(), 1, 10);
        drive(&mut prediction, boat(), 11, 3);
        let correction = VehicleCorrection {
            runtime_id: 7,
            revision: boat().revision,
            tick: 10,
            position: [at.position[0] + offset, at.position[1], at.position[2]],
            velocity: at.velocity,
            rotation: at.rotation,
            angular_velocity: Some(turn),
            on_ground: false,
        };
        assert_eq!(
            prediction.correct(&correction, &Lake).is_some(),
            applied,
            "{offset} {turn}"
        );
    }
}

#[test]
fn a_boat_on_unloaded_terrain_fails_the_tick_instead_of_seating_the_rider_elsewhere() {
    let mut prediction = VehiclePrediction::default();
    let far = SteeredVehicle {
        position: [150.5, 62.6, 0.5],
        ..boat()
    };
    assert!(prediction.step(0, Some(far), FORWARD, &EdgeLake).is_err());
    assert_eq!(prediction.commit(4, HISTORY), None);
}

#[test]
fn a_predicted_input_keeps_the_rider_position_and_reports_the_boat_on_the_wire() {
    use crate::test_support::survival_mining::completed;
    let mut ticker = super::super::MovementTicker::default();
    ticker.reset(7, 100, completed(101).position);
    ticker.set_source(super::super::MovementSource::Physics);
    let boat = PredictedVehicleSample {
        unique_id: -7,
        position: [10.0, 62.375, 4.0],
        velocity: [0.3, 0.0, 0.0],
        rotation: [0.0, 90.0],
    };
    let mut sample = completed(101);
    sample.processed.vehicle = Some(boat);
    ticker.enqueue_completed_physics(sample.clone()).unwrap();
    let snapshot = ticker.pending_snapshots()[0];
    // Interactions read the rider; only the wire reports the boat.
    assert_eq!(snapshot.position, sample.position);
    assert_eq!(snapshot.vehicle, Some(boat.input()));
}

#[test]
fn a_correction_restarts_prediction_from_the_newest_server_state() {
    let mut predicted = VehiclePrediction::default();
    let at = drive(&mut predicted, boat(), 1, 10);
    let correction = |tick, x: f32| VehicleCorrection {
        runtime_id: 7,
        revision: client_world::VehicleRevision { pose: 0, motion: 0 },
        tick,
        position: [x, at.position[1], at.position[2]],
        velocity: [0.0; 3],
        rotation: [0.0, 45.0],
        angular_velocity: Some(0.0),
        on_ground: false,
    };
    // A correction of a vehicle this session does not predict changes nothing.
    let other = VehicleCorrection {
        runtime_id: 8,
        ..correction(10, 2.0)
    };
    assert_eq!(predicted.correct(&other, &Lake), None);
    let seat = predicted.correct(&correction(9, 2.0), &Lake).unwrap();
    assert!((seat.seat[0] - 2.0).abs() < 0.1);
    let corrected = predicted.feed(1.0).unwrap();
    assert!((corrected.yaw - 45.0).abs() < 1.0);
    // An older correction arriving later does not undo the newer one, even one still waiting.
    for newest in [9, 10] {
        assert_eq!(predicted.correct(&correction(newest, 2.0), &Lake), None);
        assert_eq!(predicted.correct(&correction(8, 5.0), &Lake), None);
        assert_eq!(predicted.feed(1.0).unwrap(), corrected);
    }
    // Prediction continues from the corrected boat.
    let next = drive(&mut predicted, boat(), 11, 2);
    assert!((next.position[0] - 2.0).abs() < 0.5);
}

/// Steps and commits ticks `first..=last` turning and paddling, returning the committed
/// state after each tick.
fn drive_turning(
    prediction: &mut VehiclePrediction,
    first: u64,
    last: u64,
) -> Vec<(u64, sim::BoatState)> {
    (first..=last)
        .map(|tick| {
            prediction
                .step(0, Some(boat()), RiderControls::steering([-1.0, 1.0]), &Lake)
                .unwrap()
                .unwrap();
            prediction.commit(tick, HISTORY).unwrap();
            (tick, prediction.session.as_ref().unwrap().state.boat())
        })
        .collect()
}

/// The server reports a tick the client has already predicted past. The corrected boat catches
/// up on the inputs since, so a correction that agrees with the prediction leaves the boat
/// where it was instead of throwing it back to the reported tick.
#[test]
fn a_correction_replays_the_inputs_recorded_since_it() {
    let mut predicted = VehiclePrediction::default();
    let ticks = drive_turning(&mut predicted, 1, 30);
    let (_, reported) = ticks[19];
    let (_, now) = ticks[29];
    assert!(
        (now.yaw - reported.yaw).abs() > 5.0
            && (now.position[0] - reported.position[0]).abs() > 0.5,
        "the boat moves on over ten ticks"
    );
    let correction = VehicleCorrection {
        runtime_id: 7,
        revision: client_world::VehicleRevision { pose: 0, motion: 0 },
        tick: 20,
        position: reported.position,
        velocity: reported.velocity,
        rotation: [0.0, reported.yaw],
        angular_velocity: Some(reported.angular_velocity + LEAST_TURN),
        on_ground: reported.on_ground,
    };
    let seat = predicted.correct(&correction, &Lake).unwrap();
    let feed = predicted.feed(1.0).unwrap();
    for axis in 0..3 {
        assert!(
            (feed.position[axis] + [0.0, OAK.height_offset, 0.0][axis] - now.position[axis]).abs()
                < 1.0e-3,
            "{axis}: {feed:?} {now:?}"
        );
    }
    assert!((feed.yaw - now.yaw).abs() < 1.0e-3, "{feed:?} {now:?}");
    assert!((seat.seat[0] - now.position[0]).abs() < 1.0, "{seat:?}");
    // The rider eases from the seat one tick back, as every ordinary tick does.
    let (_, before_last) = ticks[28];
    let mut before = now;
    (before.position, before.yaw) = (before_last.position, before_last.yaw);
    let expected = seat_feet(&VehicleState::Boat(before), boat().seat);
    for axis in 0..3 {
        assert!(
            (seat.previous[axis] - expected[axis]).abs() < 1.0e-3,
            "{axis}: {seat:?} {expected:?}"
        );
    }
    // The view eases over the last replayed tick only, not across the whole correction.
    let (_, before_last) = ticks[28];
    let eased = predicted.feed(0.0).unwrap();
    assert!(
        (eased.render_yaw - before_last.yaw).abs() < 1.0e-3,
        "{eased:?}"
    );
}

/// A server that disagrees moves the boat by the disagreement only: the corrected boat plus
/// the replayed ticks, not the corrected boat alone and not the old prediction.
#[test]
fn a_correction_that_disagrees_moves_the_boat_by_the_difference() {
    let mut predicted = VehiclePrediction::default();
    let ticks = drive_turning(&mut predicted, 1, 30);
    let (_, reported) = ticks[19];
    let (_, now) = ticks[29];
    let shifted = [
        reported.position[0] + 2.0,
        reported.position[1],
        reported.position[2],
    ];
    let correction = VehicleCorrection {
        runtime_id: 7,
        revision: client_world::VehicleRevision { pose: 0, motion: 0 },
        tick: 20,
        position: shifted,
        velocity: reported.velocity,
        rotation: [0.0, reported.yaw],
        angular_velocity: Some(reported.angular_velocity),
        on_ground: reported.on_ground,
    };
    predicted.correct(&correction, &Lake).unwrap();
    let feed = predicted.feed(1.0).unwrap();
    let moved = feed.position[0] - now.position[0];
    assert!((moved - 2.0).abs() < 0.5, "{moved}");
    assert!((feed.yaw - now.yaw).abs() < 1.0, "{feed:?} {now:?}");
}

/// A replay the loaded terrain cannot carry out leaves the boat at the corrected state.
#[test]
fn a_correction_whose_replay_cannot_run_keeps_the_corrected_state() {
    let mut predicted = VehiclePrediction::default();
    drive_turning(&mut predicted, 1, 6);
    let correction = VehicleCorrection {
        runtime_id: 7,
        revision: client_world::VehicleRevision { pose: 0, motion: 0 },
        tick: 3,
        position: [150.5, 62.6, 0.5],
        velocity: [0.0; 3],
        rotation: [0.0, 20.0],
        angular_velocity: Some(0.0),
        on_ground: false,
    };
    predicted.correct(&correction, &EdgeLake).unwrap();
    let feed = predicted.feed(1.0).unwrap();
    assert_eq!((feed.position[0], feed.yaw), (150.5, 20.0));
}

/// A correction of a tick whose input has left the history cannot be replayed from the oldest
/// retained tick, which would skip the ticks between them: the boat stays at the corrected state.
#[test]
fn a_correction_older_than_the_history_keeps_the_corrected_state() {
    let mut predicted = VehiclePrediction::default();
    let ticks = HISTORY as u64 + 10;
    drive(&mut predicted, boat(), 1, ticks);
    assert_eq!(predicted.history.front().unwrap().tick, 11);
    let correction = VehicleCorrection {
        runtime_id: 7,
        revision: client_world::VehicleRevision { pose: 0, motion: 0 },
        tick: 5,
        position: [30.5, 62.6, 0.5],
        velocity: [0.0; 3],
        rotation: [0.0, 0.0],
        angular_velocity: Some(0.0),
        on_ground: false,
    };
    predicted.correct(&correction, &Lake).unwrap();
    let feed = predicted.feed(1.0).unwrap();
    assert_eq!(
        (feed.position[0], feed.position[2]),
        (30.5, 0.5),
        "{feed:?}"
    );
    assert!(predicted.history.is_empty());
}

/// Server motion that arrived between the corrected tick and now is applied again in the
/// replay, so a correction that agrees with the prediction changes nothing.
#[test]
fn a_replay_applies_the_server_motion_that_arrived_after_the_corrected_tick() {
    let mut predicted = VehiclePrediction::default();
    drive(&mut predicted, boat(), 1, 8);
    let pushed = SteeredVehicle {
        velocity: [0.4, 0.0, 0.0],
        revision: client_world::VehicleRevision { pose: 0, motion: 1 },
        ..boat()
    };
    drive(&mut predicted, pushed, 9, 6);
    let reported = predicted
        .history
        .iter()
        .find(|record| record.tick == 8)
        .unwrap()
        .state
        .boat();
    let before = predicted.session.as_ref().unwrap().state.boat();
    let correction = VehicleCorrection {
        runtime_id: 7,
        revision: client_world::VehicleRevision { pose: 0, motion: 1 },
        tick: 8,
        position: reported.position,
        velocity: reported.velocity,
        rotation: [0.0, reported.yaw],
        angular_velocity: Some(reported.angular_velocity + LEAST_TURN),
        on_ground: reported.on_ground,
    };
    predicted.correct(&correction, &Lake).unwrap();
    let after = predicted.session.as_ref().unwrap().state.boat();
    for axis in 0..3 {
        assert!(
            (after.position[axis] - before.position[axis]).abs() < 1.0e-4,
            "{axis}: {after:?} {before:?}"
        );
    }
    assert!(
        before.position[0] > 0.6,
        "the push moved the boat: {before:?}"
    );
}

/// A replay leaves its states as the checkpoints, so a later correction of one of those ticks
/// rewinds to the replayed boat and not to the prediction the first correction replaced.
#[test]
fn overlapping_corrections_rewind_to_the_replayed_state() {
    let mut predicted = VehiclePrediction::default();
    let ticks = drive_turning(&mut predicted, 1, 30);
    let (_, reported) = ticks[19];
    let first = VehicleCorrection {
        runtime_id: 7,
        revision: client_world::VehicleRevision { pose: 0, motion: 0 },
        tick: 20,
        position: reported.position,
        velocity: reported.velocity,
        rotation: [0.0, reported.yaw],
        angular_velocity: Some(reported.angular_velocity + 3.0),
        on_ground: reported.on_ground,
    };
    predicted.correct(&first, &Lake).unwrap();
    let replayed = predicted
        .history
        .iter()
        .find(|record| record.tick == 25)
        .unwrap()
        .state
        .boat();
    assert!(
        (replayed.yaw - ticks[24].1.yaw).abs() > 1.0e-3,
        "the replay left the old prediction: {replayed:?}"
    );
    let before = predicted.session.as_ref().unwrap().state.boat();
    // The server now reports tick 25 as the replay computed it, apart from the turn.
    let second = VehicleCorrection {
        tick: 25,
        position: replayed.position,
        velocity: replayed.velocity,
        rotation: [0.0, replayed.yaw],
        angular_velocity: Some(replayed.angular_velocity + LEAST_TURN),
        ..first
    };
    predicted.correct(&second, &Lake).unwrap();
    let after = predicted.session.as_ref().unwrap().state.boat();
    assert!(
        (after.yaw - before.yaw).abs() < 1.0e-3,
        "{after:?} {before:?}"
    );
    assert!(
        (after.angular_velocity - before.angular_velocity).abs() < 1.0e-3,
        "{after:?} {before:?}"
    );
}

/// Inputs from before a new session started are not replayed onto it.
#[test]
fn a_new_session_does_not_replay_the_old_sessions_inputs() {
    let mut predicted = VehiclePrediction::default();
    drive_turning(&mut predicted, 1, 6);
    let boarded = SteeredVehicle {
        unique_id: -8,
        position: [40.5, 62.6, 0.5],
        ..boat()
    };
    drive(&mut predicted, boarded, 7, 1);
    assert_eq!(predicted.history.len(), 1);
}

/// A correction arriving after a server change continues the session at that change's
/// revision, so the older change does not replace the corrected boat.
#[test]
fn a_correction_after_a_server_change_continues_at_its_revision() {
    let mut predicted = VehiclePrediction::default();
    let at = drive(&mut predicted, boat(), 1, 10);
    let correction = VehicleCorrection {
        runtime_id: 7,
        revision: client_world::VehicleRevision { pose: 1, motion: 0 },
        tick: 9,
        position: [2.0, at.position[1], at.position[2]],
        velocity: [0.0; 3],
        rotation: [0.0, 0.0],
        angular_velocity: None,
        on_ground: false,
    };
    predicted.correct(&correction, &Lake).unwrap();
    assert_eq!(predicted.feed(1.0).unwrap().revision.pose, 1);
    let changed = SteeredVehicle {
        revision: client_world::VehicleRevision { pose: 1, motion: 0 },
        ..boat()
    };
    let next = drive(&mut predicted, changed, 11, 1);
    assert!((next.position[0] - 2.0).abs() < 0.5);
    // A correction from before that change is ignored.
    let older = VehicleCorrection {
        revision: client_world::VehicleRevision { pose: 0, motion: 0 },
        tick: 12,
        ..correction
    };
    assert_eq!(predicted.correct(&older, &Lake), None);
}

#[test]
fn a_new_session_starts_from_the_boat_s_retained_motion() {
    let mut prediction = VehiclePrediction::default();
    let drifting = SteeredVehicle {
        velocity: [0.3, 0.0, 0.0],
        ..boat()
    };
    prediction
        .step(0, Some(drifting), RiderControls::steering([0.0; 2]), &Lake)
        .unwrap();
    let sample = prediction.commit(1, HISTORY).unwrap();
    // Without paddling, the boat keeps gliding instead of starting from a standstill.
    assert!(sample.position[0] > 0.6, "{sample:?}");
    assert!(sample.velocity[0] > 0.0);
}

#[test]
fn a_correction_from_an_earlier_session_is_ignored() {
    let mut predicted = VehiclePrediction::default();
    let at = drive(&mut predicted, boat(), 1, 10);
    let teleported = SteeredVehicle {
        position: [40.5, 62.6, 0.5],
        revision: client_world::VehicleRevision { pose: 1, motion: 0 },
        ..boat()
    };
    drive(&mut predicted, teleported, 11, 2);
    let before = predicted.feed(1.0).unwrap();
    let stale = VehicleCorrection {
        runtime_id: 7,
        revision: client_world::VehicleRevision { pose: 0, motion: 0 },
        tick: 8,
        position: at.position,
        velocity: [0.0; 3],
        rotation: at.rotation,
        angular_velocity: None,
        on_ground: false,
    };
    assert_eq!(predicted.correct(&stale, &Lake), None);
    assert_eq!(predicted.feed(1.0).unwrap(), before);
}

/// The boat renders between its last two ticks on the rider's clock.
#[test]
fn the_fed_boat_renders_between_its_last_two_ticks() {
    let mut prediction = VehiclePrediction::default();
    assert_eq!(prediction.feed(0.5), None);
    for tick in 1..=6 {
        prediction
            .step(0, Some(boat()), RiderControls::steering([-1.0, 1.0]), &Lake)
            .unwrap();
        prediction.commit(tick, HISTORY);
    }
    let start = prediction.feed(0.0).unwrap();
    let end = prediction.feed(1.0).unwrap();
    let half = prediction.feed(0.5).unwrap();
    for axis in 0..3 {
        assert!((end.render_position[axis] - end.position[axis]).abs() < 1.0e-4);
    }
    assert!((end.render_yaw - end.yaw).abs() < 1.0e-4);
    assert_ne!(start.render_position, end.render_position);
    for axis in 0..3 {
        let midpoint = (start.render_position[axis] + end.render_position[axis]) / 2.0;
        assert!((half.render_position[axis] - midpoint).abs() < 1.0e-4);
    }
    assert!(start.render_yaw < half.render_yaw && half.render_yaw < end.render_yaw);
    // The latest tick's pose is fed whatever the render point.
    assert_eq!(half.position, end.position);
}

#[test]
fn the_rendered_heading_eases_through_the_current_tick() {
    let mut prediction = VehiclePrediction::default();
    assert_eq!(prediction.render_yaw(0.5), None);
    for tick in 1..=6 {
        prediction
            .step(0, Some(boat()), RiderControls::steering([-1.0, 0.0]), &Lake)
            .unwrap();
        prediction.commit(tick, HISTORY);
    }
    let session = prediction.session.as_ref().unwrap();
    let (previous, current) = (session.previous_yaw, session.state.yaw());
    assert!(current > previous);
    assert_eq!(prediction.render_yaw(0.0), Some(previous));
    assert!((prediction.render_yaw(1.0).unwrap() - current).abs() < 1.0e-4);
    let half = prediction.render_yaw(0.5).unwrap();
    assert!(previous < half && half < current);
}

/// Server motion that follows a correction in the same poll keeps the corrected pose and
/// takes the new motion, rather than restarting from the boat's uncorrected pose.
#[test]
fn server_motion_after_a_correction_keeps_the_corrected_pose() {
    let mut predicted = VehiclePrediction::default();
    let at = drive(&mut predicted, boat(), 1, 10);
    let correction = VehicleCorrection {
        runtime_id: 7,
        revision: client_world::VehicleRevision::default(),
        tick: 9,
        position: [2.0, at.position[1], at.position[2]],
        velocity: [0.0; 3],
        rotation: [0.0, 0.0],
        angular_velocity: None,
        on_ground: false,
    };
    predicted.correct(&correction, &Lake).unwrap();
    let pushed = SteeredVehicle {
        revision: client_world::VehicleRevision { pose: 0, motion: 1 },
        velocity: [0.3, 0.0, 0.0],
        ..boat()
    };
    let next = drive(&mut predicted, pushed, 11, 1);
    assert!(next.position[0] > 2.0 && next.position[0] < 2.5, "{next:?}");
}

/// A new session renders the boat at its first
/// stepped pose, where the rider is seated, instead of easing from the pose before it.
#[test]
fn a_new_session_renders_where_its_rider_is_seated() {
    let pushed = SteeredVehicle {
        velocity: [0.6, 0.0, 0.0],
        ..boat()
    };
    let mut prediction = VehiclePrediction::default();
    drive(&mut prediction, pushed, 1, 1);
    let boarded = prediction.feed(0.0).unwrap();
    assert!(
        boarded.position[0] > pushed.position[0] + 0.1,
        "{boarded:?}"
    );
    assert_eq!(boarded.render_position, boarded.position);
    assert_eq!(boarded.render_yaw, boarded.yaw);

    drive(&mut prediction, pushed, 2, 5);
    let other = SteeredVehicle {
        unique_id: -8,
        position: [40.5, 62.6, 40.5],
        ..pushed
    };
    drive(&mut prediction, other, 7, 1);
    let restarted = prediction.feed(0.0).unwrap();
    assert_eq!(restarted.render_position, restarted.position);
    // A continued session still eases from its last tick.
    drive(&mut prediction, other, 8, 1);
    let continued = prediction.feed(0.0).unwrap();
    assert_ne!(continued.render_position, continued.position);
}

/// A correction moves the drawn boat over the next ticks, not in the frame it arrives.
#[test]
fn a_correction_eases_the_drawn_boat_into_the_corrected_position() {
    let mut predicted = VehiclePrediction::default();
    let states = drive_turning(&mut predicted, 1, 30);
    let ((tick, corrected), (_, latest)) = (states[28], states[29]);
    let drawn = predicted.feed(0.4).unwrap().render_position;
    let [x, y, z] = corrected.position;
    let correction = VehicleCorrection {
        runtime_id: 7,
        revision: client_world::VehicleRevision { pose: 0, motion: 0 },
        tick,
        position: [x + 1.0, y, z],
        velocity: corrected.velocity,
        rotation: [0.0, corrected.yaw],
        angular_velocity: Some(corrected.angular_velocity),
        on_ground: corrected.on_ground,
    };
    predicted.correct(&correction, &Lake).unwrap();
    let after = predicted.feed(0.4).unwrap();
    let moved = after.position[0] - latest.position[0];
    assert!((moved - 1.0).abs() < 1.0e-3, "{after:?}");
    for axis in 0..3 {
        assert!(
            (after.render_position[axis] - drawn[axis]).abs() < 1.0e-3,
            "{axis}: {after:?} {drawn:?}"
        );
    }
    let mut left = 1.0;
    for tick in 31..=33 {
        drive_turning(&mut predicted, tick, tick);
        let offset = -predicted.visual_offset(1.0).x as f32;
        assert!(offset < left, "tick {tick}: {offset} of {left} left");
        left = offset;
    }
    let settled = predicted.feed(1.0).unwrap();
    for axis in 0..3 {
        assert!((settled.render_position[axis] - settled.position[axis]).abs() < 1.0e-4);
    }
}

/// The drawn heading takes a corrected yaw at once and keeps to the predicted one after it. It
/// turns the seat's view lock, so a fade here would reach the yaw the rider sends.
#[test]
fn a_yaw_correction_leaves_the_drawn_heading_on_the_predicted_one() {
    for turn in [4.0, 180.0] {
        let mut predicted = VehiclePrediction::default();
        let (tick, corrected) = drive_turning(&mut predicted, 1, 30)[28];
        let correction = VehicleCorrection {
            runtime_id: 7,
            revision: client_world::VehicleRevision { pose: 0, motion: 0 },
            tick,
            position: corrected.position,
            velocity: corrected.velocity,
            rotation: [0.0, corrected.yaw + turn],
            angular_velocity: Some(corrected.angular_velocity),
            on_ground: corrected.on_ground,
        };
        predicted.correct(&correction, &Lake).unwrap();
        assert_eq!(predicted.render_yaw(0.0), Some(corrected.yaw + turn));
        let mut heading = predicted.render_yaw(1.0).unwrap();
        for tick in 31..=34 {
            let (_, state) = drive_turning(&mut predicted, tick, tick)[0];
            assert_eq!(predicted.render_yaw(0.0), Some(heading));
            let end = predicted.render_yaw(1.0).unwrap();
            assert!((end - state.yaw).abs() < 1.0e-3, "tick {tick}: {end}");
            heading = state.yaw;
        }
    }
}

#[test]
fn a_correction_replays_the_ticks_after_it() {
    let mut corrected = VehiclePrediction::default();
    drive(&mut corrected, boat(), 1, 5);
    let at = corrected.feed(1.0).unwrap();
    let mut uninterrupted = corrected.clone();
    let correction = VehicleCorrection {
        runtime_id: 7,
        revision: client_world::VehicleRevision::default(),
        tick: 5,
        position: [at.position[0] + 0.25, at.position[1], at.position[2]],
        velocity: [0.05, 0.0, 0.0],
        rotation: [0.0, 10.0],
        angular_velocity: Some(0.0),
        on_ground: false,
    };
    assert_eq!(uninterrupted.correct(&correction, &Lake), None);
    drive(&mut uninterrupted, boat(), 6, 4);
    drive(&mut corrected, boat(), 6, 4);
    corrected.correct(&correction, &Lake).unwrap();
    let (late, early) = (
        corrected.feed(1.0).unwrap(),
        uninterrupted.feed(1.0).unwrap(),
    );
    assert_eq!((late.position, late.yaw), (early.position, early.yaw));
    assert_eq!(late.velocity, early.velocity);
}

/// A correction of the newest tick leaves the next one uncorrected, then rewinds it.
#[test]
fn a_correction_of_the_newest_tick_waits_for_the_next() {
    let mut predicted = VehiclePrediction::default();
    let at = drive(&mut predicted, boat(), 1, 10);
    let mut uncorrected = predicted.clone();
    let correction = VehicleCorrection {
        runtime_id: 7,
        revision: client_world::VehicleRevision::default(),
        tick: 10,
        position: [2.0, at.position[1], at.position[2]],
        velocity: [0.0; 3],
        rotation: [0.0, 0.0],
        angular_velocity: None,
        on_ground: false,
    };
    assert_eq!(predicted.correct(&correction, &Lake), None);
    assert_eq!(
        drive(&mut predicted, boat(), 11, 1),
        drive(&mut uncorrected, boat(), 11, 1)
    );
    let next = drive(&mut predicted, boat(), 12, 1);
    assert!(next.position[0] > 2.0, "{next:?}");
}

/// A correction still waiting for its boat's next tick never moves the boat boarded instead.
#[test]
fn a_waiting_correction_ends_with_its_boat() {
    let mut predicted = VehiclePrediction::default();
    let at = drive(&mut predicted, boat(), 1, 10);
    let mut uncorrected = predicted.clone();
    let correction = VehicleCorrection {
        runtime_id: 7,
        revision: client_world::VehicleRevision::default(),
        tick: 10,
        position: [2.0, at.position[1], at.position[2]],
        velocity: [0.0; 3],
        rotation: [0.0, 90.0],
        angular_velocity: None,
        on_ground: false,
    };
    assert_eq!(predicted.correct(&correction, &Lake), None);
    let other = SteeredVehicle {
        runtime_id: 8,
        unique_id: -8,
        position: [20.5, 62.6, 20.5],
        ..boat()
    };
    for tick in 11..=14 {
        assert_eq!(
            drive(&mut predicted, other, tick, 1),
            drive(&mut uncorrected, other, tick, 1),
            "tick {tick}"
        );
    }
}

/// Flat ground at the horse's feet.
struct Meadow;

impl CollisionWorld for Meadow {
    fn collision_boxes(&self, query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        let ground = Aabb::new(Vec3::new(-64.0, 0.0, -64.0), Vec3::new(64.0, 64.0, 64.0));
        Ok(CollisionQuery::synthetic(
            ground
                .intersects(query)
                .then_some(ground)
                .into_iter()
                .collect(),
        ))
    }
}

fn horse(pose_revision: u64, placed: Placement) -> SteeredVehicle {
    SteeredVehicle {
        body: SteeredBody::Horse {
            body: sim::MountBody {
                width: 1.4,
                height: 1.6,
            },
            attributes: sim::HorseAttributes {
                speed: 0.2,
                jump_strength: 0.7,
                underwater_speed: 0.02,
                lava_speed: 0.02,
                effects: sim::MovementEffects::default(),
            },
            floats: true,
            placed,
        },
        position: [0.5, 64.0, 0.5],
        seat: [0.0, 1.2, -0.2],
        revision: client_world::VehicleRevision {
            pose: pose_revision,
            motion: 0,
        },
        ..boat()
    }
}

fn gallop(prediction: &mut VehiclePrediction, vehicle: SteeredVehicle, tick: u64) -> [f32; 3] {
    prediction
        .step(0, Some(vehicle), FORWARD, &Meadow)
        .unwrap()
        .unwrap();
    prediction.commit(tick, HISTORY).unwrap().position
}

/// The server's own move of a steered horse brings it a third of the way there, at rest, and
/// the prediction goes on from that point.
#[test]
fn a_server_move_nudges_a_steered_horse() {
    let mut predicted = VehiclePrediction::default();
    let start = horse(0, Placement::default());
    let mut before = [0.0; 3];
    for tick in 1..=10 {
        before = gallop(&mut predicted, start, tick);
    }
    let placed = Placement {
        position: [0.5, 64.0, -9.5],
        yaw: 0.0,
    };
    let nudged = gallop(&mut predicted, horse(1, placed), 11);
    let expected = before[2] + (-9.5 - before[2]) / 3.0 + 0.2;
    assert!((nudged[2] - expected).abs() < 1.0e-5, "{nudged:?}");
    let next = gallop(&mut predicted, horse(1, placed), 12);
    assert!(
        next[2] > nudged[2] + 0.2,
        "the move is taken once: {next:?}"
    );
}

/// A horse correction replays the gallop since, so one that agrees changes nothing.
#[test]
fn a_correction_replays_a_steered_horse() {
    let mut predicted = VehiclePrediction::default();
    let start = horse(0, Placement::default());
    let mut reported = None;
    for tick in 1..=12 {
        gallop(&mut predicted, start, tick);
        if tick == 6 {
            let state = &predicted.session.as_ref().unwrap().state;
            reported = Some((state.position(), state.velocity()));
        }
    }
    let drawn = predicted.feed(1.0).unwrap().position;
    let (position, velocity) = reported.unwrap();
    let correct = |shift: f32| VehicleCorrection {
        runtime_id: 7,
        revision: start.revision,
        tick: 6,
        position: [position[0] + shift, position[1], position[2]],
        velocity,
        rotation: [0.0; 2],
        angular_velocity: None,
        on_ground: true,
    };
    for shift in [0.01, 1.0] {
        let mut corrected = predicted.clone();
        corrected.correct(&correct(shift), &Meadow).unwrap();
        let feed = corrected.feed(1.0).unwrap();
        assert!((feed.position[0] - drawn[0] - shift).abs() < 1.0e-5);
        assert!((feed.position[2] - drawn[2]).abs() < 1.0e-5);
    }
}

/// The server's push moves a galloping horse on from where it is, and a new ride starts at rest.
#[test]
fn a_server_push_carries_a_steered_horse() {
    let mut predicted = VehiclePrediction::default();
    let mut vehicle = horse(0, Placement::default());
    vehicle.velocity = [0.0, 0.0, -5.0];
    let first = gallop(&mut predicted, vehicle, 1);
    assert!(first[2] > 0.5, "the old motion is not taken: {first:?}");
    vehicle.velocity = [0.4, 0.0, 0.0];
    vehicle.revision.motion = 1;
    let pushed = gallop(&mut predicted, vehicle, 2);
    assert!((pushed[0] - first[0] - 0.4).abs() < 1.0e-5, "{pushed:?}");
}

/// Flat ground that notes the ticks it is read at.
struct Clocked(std::sync::Mutex<Vec<u64>>);

impl CollisionWorld for Clocked {
    fn begin_tick(&self, tick: u64) {
        self.0.lock().unwrap().push(tick);
    }

    fn collision_boxes(&self, query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        Meadow.collision_boxes(query)
    }
}

/// Pistons move with the tick a query names, so a horse reads them at its rider's.
#[test]
fn a_steered_horse_reads_the_world_at_its_riders_tick() {
    let world = Clocked(Default::default());
    let mut predicted = VehiclePrediction::default();
    let vehicle = horse(0, Placement::default());
    for completed in [500, 501] {
        predicted
            .step(completed, Some(vehicle), FORWARD, &world)
            .unwrap();
        predicted.commit(completed + 1, HISTORY).unwrap();
    }
    assert_eq!(*world.0.lock().unwrap(), [501, 502]);
}

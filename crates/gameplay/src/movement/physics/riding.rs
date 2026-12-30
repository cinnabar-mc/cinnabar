//! Seats a riding player for the coming tick.

use sim::{CollisionWorld, MovementInput, PlayerState, Vec3, WorldQueryError};

use crate::movement::ModeIntent;
use crate::movement::vehicle::{
    CorrectedSeat, RiderControls, VehicleCorrection, VehiclePrediction,
};

/// Where seating moved the rider this tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Seated {
    /// The rider's exact position before this tick seated it, which a failed tick restores.
    pub from: Vec3,
    /// The displacement the seat applied, as the tick's movement reports it.
    pub delta: [f32; 3],
}

/// Seats the rider on the vehicle it steers, predicting the vehicle's tick, or else on the
/// mount's streamed seat. Returns where seating moved the rider. A steered vehicle whose
/// terrain is unavailable fails the tick through `tick_error` rather than seating the rider
/// elsewhere.
pub(super) fn seat_rider(
    vehicle: &mut VehiclePrediction,
    state: &mut PlayerState,
    input: &MovementInput,
    forward_down: bool,
    intent: &mut ModeIntent,
    world: &impl CollisionWorld,
    tick_error: &mut Option<WorldQueryError>,
) -> Option<Seated> {
    let [strafe, forward] = input
        .processed_controls()
        .move_vector
        .map(|axis| axis as f32);
    let controls = RiderControls {
        move_vector: [strafe, forward],
        forward_down,
        yaw: input.yaw_degrees as f32,
        jump_down: input.jumping,
    };
    let seat = match vehicle.step(state.tick, intent.vehicle, controls, world) {
        // The tick retains the predicted seat, so a player replay seats the rider there.
        Ok(Some(seat)) => Some(*intent.ride_seat.insert(seat)),
        Ok(None) => intent.ride_seat,
        Err(error) => {
            tick_error.get_or_insert(error);
            return None;
        }
    }
    .filter(|seat| seat.iter().all(|axis| axis.is_finite()));
    seat.map(|seat| {
        let seat = Vec3::new(f64::from(seat[0]), f64::from(seat[1]), f64::from(seat[2]));
        let delta = [
            (seat.x - state.position.x) as f32,
            (seat.y - state.position.y) as f32,
            (seat.z - state.position.z) as f32,
        ];
        let from = std::mem::replace(&mut state.position, seat);
        Seated { from, delta }
    })
}

/// Where a failed tick leaves the rider: on a predicted boat, where it was before this tick
/// seated it, off the uncommitted seat, as the boat's step is discarded; on a streamed mount,
/// at its seat.
pub(super) fn unseated(
    position: Vec3,
    seated: Option<Seated>,
    vehicle: &VehiclePrediction,
) -> Vec3 {
    match seated {
        Some(seated) if vehicle.stepped() => seated.from,
        _ => position,
    }
}

/// Where the rider renders from this tick. On a boat the client goes on predicting, that is
/// where it was before this tick seated it, so it eases along with the boat. On a streamed
/// mount, or a boat whose prediction restarted at a new pose such as a teleport, it is the
/// seat itself.
pub(super) fn before_seat(position: Vec3, seated: Option<Seated>, eased: bool) -> Vec3 {
    match seated {
        Some(seated) if eased => seated.from,
        _ => position,
    }
}

impl super::LocalPhysicsController {
    /// The predicted pose of the boat the player steers, for the actor store.
    #[must_use]
    pub fn predicted_vehicle_feed(&self) -> Option<client_world::LocalVehicleFeed> {
        self.vehicle.feed(self.tick_alpha())
    }

    /// How far the last predicted tick moved the boat the player steers.
    pub(in crate::movement) fn predicted_vehicle_travel(&self) -> [f32; 3] {
        self.vehicle.travel()
    }

    /// Ends render easing at the committed state, for the eye, visual corrections and the
    /// steered boat alike, so a blocked frame shows the rider on its boat.
    pub(super) fn finish_render_interpolation(&mut self) {
        self.view.eye_offset.finish_interpolation();
        self.view.visual_correction.finish_interpolation();
        self.vehicle.finish_interpolation();
    }

    /// Ends the ride on the steered boat, which goes on from it if the player boards it again.
    pub(in crate::movement) fn leave_vehicle(&mut self) {
        self.vehicle.leave();
    }

    /// Forgets the steered boat's prediction and the boats left before it. A new session's or
    /// dimension's boat, even one with the old ids, starts its own prediction.
    pub fn end_vehicle_prediction(&mut self) {
        self.vehicle.reset();
    }

    /// Corrects the steered boat's prediction and returns the rider's seat feet on it, which
    /// the caller snaps the rider to.
    pub fn correct_vehicle(
        &mut self,
        correction: &VehicleCorrection,
        world: &impl CollisionWorld,
    ) -> Option<CorrectedSeat> {
        self.vehicle.correct(correction, world)
    }

    /// Renders a rider just snapped to a corrected seat on from `previous`, its seat one tick
    /// back, as an ordinary tick does.
    pub(in crate::movement) fn ease_from_seat(&mut self, previous: [f32; 3]) {
        self.view.previous_position = Vec3::new(
            f64::from(previous[0]),
            f64::from(previous[1]),
            f64::from(previous[2]),
        );
    }
}

#[cfg(test)]
impl super::LocalPhysicsController {
    /// Predicts `vehicle` as if its ticks through `completed` already ran.
    pub(crate) fn steer_completed(
        &mut self,
        vehicle: crate::movement::vehicle::SteeredVehicle,
        completed: u64,
    ) {
        self.vehicle = VehiclePrediction::completed_session(vehicle, completed);
    }
}

#[cfg(test)]
mod tests {
    use sim::{Aabb, CollisionQuery};

    use super::*;
    use crate::movement::vehicle::SteeredVehicle;

    /// Solid ground up to y = 0.
    struct Ground;

    impl CollisionWorld for Ground {
        fn collision_boxes(
            &self,
            query: Aabb,
        ) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
            let floor = Aabb::new(Vec3::new(-64.0, -4.0, -64.0), Vec3::new(64.0, 0.0, 64.0));
            Ok(CollisionQuery::synthetic(
                floor
                    .intersects(query)
                    .then_some(floor)
                    .into_iter()
                    .collect(),
            ))
        }
    }

    /// [`Ground`] whose terrain beyond x = 100 is unloaded.
    struct EdgeGround;

    impl CollisionWorld for EdgeGround {
        fn ensure_movement_origin(&self, feet: Vec3) -> Result<(), WorldQueryError> {
            if feet.x >= 100.0 {
                return Err(WorldQueryError::UnloadedChunk(world::ChunkKey {
                    dimension: 0,
                    x: 6,
                    z: 0,
                }));
            }
            Ok(())
        }

        fn collision_boxes(
            &self,
            query: Aabb,
        ) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
            Ground.collision_boxes(query)
        }
    }

    /// A replacement StartGame ends the previous session's boat prediction.
    #[test]
    fn start_game_ends_the_previous_session_s_boat_prediction() {
        let mut physics = super::super::LocalPhysicsController::default();
        physics.steer_completed(
            SteeredVehicle {
                runtime_id: 7,
                unique_id: -7,
                body: sim::BoatBody {
                    width: 1.4,
                    height: 0.455,
                    height_offset: 0.375,
                }
                .into(),
                position: [0.5, 0.375, 0.5],
                yaw: 0.0,
                velocity: [0.0; 3],
                seat: [0.0; 3],
                revision: client_world::VehicleRevision { pose: 0, motion: 0 },
                placed_at: 0,
            },
            100,
        );
        assert!(physics.predicted_vehicle_feed().is_some());
        crate::movement::bootstrap::reset_start_game_prediction(
            &mut crate::movement::MovementTicker::default(),
            &mut physics,
            8,
            [0.5, 2.0, 0.5],
        );
        assert_eq!(physics.predicted_vehicle_feed(), None);
    }

    /// When the boat's step succeeds but the rider's tick fails, the rider stays where the
    /// committed state left it rather than on the discarded seat.
    #[test]
    fn a_failed_tick_leaves_the_rider_off_the_uncommitted_seat() {
        let mut physics = super::super::LocalPhysicsController::default();
        physics.reanchor_network_position([99.95, protocol::PLAYER_NETWORK_OFFSET, 0.5], 100, true);
        let ride = crate::movement::PhysicsSampleContext {
            mode_intent: ModeIntent {
                ride: Some(crate::movement::RideKind::Boat),
                vehicle: Some(SteeredVehicle {
                    runtime_id: 7,
                    unique_id: -7,
                    body: sim::BoatBody {
                        width: 1.4,
                        height: 0.455,
                        height_offset: 0.375,
                    }
                    .into(),
                    position: [99.95, 0.375, 0.5],
                    yaw: 0.0,
                    velocity: [0.6, 0.0, 0.0],
                    seat: [0.0, 0.0, 0.0],
                    revision: client_world::VehicleRevision { pose: 0, motion: 0 },
                    placed_at: 0,
                }),
                ..ModeIntent::default()
            },
            ..Default::default()
        };
        let frame = physics.advance_with_context(
            std::time::Duration::from_millis(50),
            MovementInput::default(),
            ride,
            &EdgeGround,
        );
        assert!(frame.blocked.is_some());
        assert_eq!(physics.network_position().unwrap()[0], 99.95);
    }

    /// A world whose collisions cannot be read, so every replay in it fails.
    struct UnreadableGround;

    impl CollisionWorld for UnreadableGround {
        fn collision_boxes(
            &self,
            _query: Aabb,
        ) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
            Err(WorldQueryError::InvalidBounds)
        }
    }

    /// A player standing on [`Ground`] beside a boat, after tick 100.
    fn beside_a_boat() -> super::super::LocalPhysicsController {
        let mut physics = super::super::LocalPhysicsController::default();
        physics.reanchor_network_position([0.5, protocol::PLAYER_NETWORK_OFFSET, 0.5], 100, true);
        physics
    }

    /// Runs `ticks` ticks on foot, or steering the boat when `riding`.
    fn run(physics: &mut super::super::LocalPhysicsController, riding: bool, ticks: usize) {
        let on_boat = crate::movement::PhysicsSampleContext {
            mode_intent: ModeIntent {
                ride: Some(crate::movement::RideKind::Boat),
                vehicle: Some(SteeredVehicle {
                    runtime_id: 7,
                    unique_id: -7,
                    body: sim::BoatBody {
                        width: 1.4,
                        height: 0.455,
                        height_offset: 0.375,
                    }
                    .into(),
                    position: [0.5, 0.375, 0.5],
                    yaw: 0.0,
                    velocity: [0.0; 3],
                    seat: [0.0; 3],
                    revision: client_world::VehicleRevision { pose: 0, motion: 0 },
                    placed_at: 0,
                }),
                ..ModeIntent::default()
            },
            ..Default::default()
        };
        for _ in 0..ticks {
            let context = if riding { on_boat } else { Default::default() };
            let frame = physics.advance_with_context(
                std::time::Duration::from_millis(50),
                MovementInput::default(),
                context,
                &Ground,
            );
            assert_eq!(frame.completed_ticks, 1, "{:?}", frame.blocked);
        }
    }

    /// Getting on empties the player's history, so a write stamped during the ride changes the
    /// live player alone. Getting off starts a new one, whose first frame takes older stamps.
    #[test]
    fn a_predicted_ride_takes_the_history_of_the_ticks_before_it() {
        let mut physics = beside_a_boat();
        run(&mut physics, false, 3);
        assert!(physics.names_a_frame(102));
        run(&mut physics, true, 2);
        assert_eq!(physics.state().unwrap().tick, 105);
        for tick in 101..=105 {
            assert!(!physics.names_a_frame(tick), "riding, tick {tick}");
            assert_eq!(physics.state_after(tick), None, "riding, tick {tick}");
        }
        assert_eq!(physics.queue_server_motion([0.0, 0.25, 0.0], 102), None);
        assert_eq!(physics.state().unwrap().velocity.y, 0.25);
        assert_eq!(physics.due_rewind(), None);
        run(&mut physics, false, 3);
        assert_eq!(physics.oldest_frame(), Some(106));
        assert_eq!(
            physics.queue_server_motion([0.0, 0.25, 0.0], 107),
            Some(107)
        );
        assert_eq!(physics.due_rewind(), Some(107));
        assert_eq!(
            physics.queue_server_motion([0.0, 0.25, 0.0], 102),
            Some(106)
        );
        assert_eq!(physics.due_rewind(), Some(106));
    }

    /// A correction no rewind carried before the player got on must not place the player when a
    /// rewind fails after the ride.
    #[test]
    fn a_failed_rewind_after_a_ride_ignores_corrections_from_before_it() {
        let mut physics = beside_a_boat();
        run(&mut physics, false, 3);
        assert!(physics.record_correction(crate::movement::PhysicsAnchor {
            network_position: [9.5, protocol::PLAYER_NETWORK_OFFSET, 0.5],
            tick: 102,
            on_ground: true,
            velocity: Some([0.0; 3]),
        }));
        assert!(physics.latest_position_write().is_some());
        run(&mut physics, true, 2);
        run(&mut physics, false, 3);
        assert_eq!(physics.latest_position_write(), None);

        let mut ticker = crate::movement::MovementTicker::default();
        ticker.reset(7, 108, physics.network_position().unwrap());
        ticker.set_source(crate::movement::MovementSource::Physics);
        assert_eq!(
            physics.queue_server_motion([0.0, 0.25, 0.0], 107),
            Some(107)
        );
        let live = physics.network_position();
        let outcome =
            crate::movement::settle_server_writes(&mut ticker, &mut physics, &UnreadableGround);
        assert_eq!(outcome, None);
        assert_eq!(physics.network_position(), live);
        assert_eq!(physics.state().unwrap().velocity.y, 0.25);
    }

    /// A correction or rewind stamped before the player got off cannot replay across the ride.
    #[test]
    fn no_replay_starts_before_the_end_of_a_predicted_ride() {
        use super::super::{PhysicsCorrectionError, PhysicsCorrectionMode};

        let mut physics = beside_a_boat();
        run(&mut physics, false, 3);
        run(&mut physics, true, 2);
        run(&mut physics, false, 3);
        let correct = |physics: &mut super::super::LocalPhysicsController, tick| {
            physics.apply_correction(
                crate::movement::PhysicsAnchor {
                    network_position: [9.5, protocol::PLAYER_NETWORK_OFFSET, 0.5],
                    tick,
                    on_ground: true,
                    velocity: None,
                },
                PhysicsCorrectionMode::ReplayIfRetained,
                &Ground,
            )
        };
        let live = physics.state().cloned();
        for tick in 101..=105 {
            let refused = PhysicsCorrectionError::NotRetained { tick };
            assert_eq!(physics.state_after(tick), None, "tick {tick}");
            assert_eq!(correct(&mut physics, tick).unwrap_err(), refused);
            assert_eq!(
                physics.replay_retained_from(tick, &Ground).unwrap_err(),
                refused
            );
        }
        assert_eq!(physics.state().cloned(), live);
        assert_eq!(physics.due_rewind(), None);
        assert_eq!(
            correct(&mut physics, 106).unwrap().replayed_samples.len(),
            2
        );
        assert!((physics.network_position().unwrap()[0] - 9.5).abs() < 1.0e-4);
    }

    /// [`Ground`] whose terrain past x = 10,000,000.5 is unloaded.
    struct FarEdgeGround;

    impl CollisionWorld for FarEdgeGround {
        fn ensure_movement_origin(&self, feet: Vec3) -> Result<(), WorldQueryError> {
            if feet.x > 10_000_000.5 {
                return EdgeGround.ensure_movement_origin(feet);
            }
            Ok(())
        }

        fn collision_boxes(
            &self,
            query: Aabb,
        ) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
            Ground.collision_boxes(query)
        }
    }

    /// A failed tick after a boat teleported far away leaves the rider exactly where it was,
    /// although the seat's displacement does not survive narrowing to `f32`.
    #[test]
    fn a_failed_tick_after_a_far_boat_teleport_keeps_the_exact_rider_position() {
        let mut physics = super::super::LocalPhysicsController::default();
        physics.reanchor_network_position([0.5, protocol::PLAYER_NETWORK_OFFSET, 0.5], 100, true);
        let ride = crate::movement::PhysicsSampleContext {
            mode_intent: ModeIntent {
                ride: Some(crate::movement::RideKind::Boat),
                vehicle: Some(SteeredVehicle {
                    runtime_id: 7,
                    unique_id: -7,
                    body: sim::BoatBody {
                        width: 1.4,
                        height: 0.455,
                        height_offset: 0.375,
                    }
                    .into(),
                    position: [10_000_000.0, 0.375, 0.5],
                    yaw: 0.0,
                    velocity: [0.6, 0.0, 0.0],
                    seat: [0.0, 0.0, 0.0],
                    revision: client_world::VehicleRevision { pose: 1, motion: 0 },
                    placed_at: 0,
                }),
                ..ModeIntent::default()
            },
            ..Default::default()
        };
        let frame = physics.advance_with_context(
            std::time::Duration::from_millis(50),
            MovementInput::default(),
            ride,
            &FarEdgeGround,
        );
        assert!(frame.blocked.is_some());
        assert_eq!(physics.network_position().unwrap()[0], 0.5);
    }

    /// A frame blocked on unloaded terrain shows the boat at its committed state, where the
    /// rider is held, not one tick behind it.
    #[test]
    fn a_blocked_frame_shows_the_boat_under_its_held_rider() {
        let mut physics = super::super::LocalPhysicsController::default();
        physics.reanchor_network_position([99.0, protocol::PLAYER_NETWORK_OFFSET, 0.5], 100, true);
        let mut vehicle = SteeredVehicle {
            runtime_id: 7,
            unique_id: -7,
            body: sim::BoatBody {
                width: 1.4,
                height: 0.455,
                height_offset: 0.375,
            }
            .into(),
            position: [99.0, 0.375, 0.5],
            yaw: 0.0,
            velocity: [0.3, 0.0, 0.0],
            seat: [0.0, 0.0, 0.0],
            revision: Default::default(),
            placed_at: 0,
        };
        let mut committed = false;
        for _ in 0..20 {
            let ride = crate::movement::PhysicsSampleContext {
                mode_intent: ModeIntent {
                    ride: Some(crate::movement::RideKind::Boat),
                    vehicle: Some(vehicle),
                    ..ModeIntent::default()
                },
                ..Default::default()
            };
            let frame = physics.advance_with_context(
                std::time::Duration::from_millis(50),
                MovementInput::default(),
                ride,
                &EdgeGround,
            );
            if frame.blocked.is_some() {
                let feed = physics.predicted_vehicle_feed().unwrap();
                assert!(committed);
                assert_eq!(feed.render_position, feed.position);
                return;
            }
            committed = true;
            let feed = physics.predicted_vehicle_feed().unwrap();
            vehicle.position = [feed.position[0], feed.position[1] + 0.375, feed.position[2]];
        }
        panic!("the boat never reached the unloaded terrain");
    }

    /// A rider who changes boats renders on the new one at once rather than easing across, while
    /// a server move of the same boat carries its rider a third of the way.
    #[test]
    fn another_boat_s_rider_renders_at_the_new_seat() {
        let mut physics = super::super::LocalPhysicsController::default();
        physics.reanchor_network_position([0.5, protocol::PLAYER_NETWORK_OFFSET, 0.5], 100, true);
        let boat = |x: f32, unique_id: i64, pose: u64| SteeredVehicle {
            runtime_id: 7,
            unique_id,
            body: sim::BoatBody {
                width: 1.4,
                height: 0.455,
                height_offset: 0.375,
            }
            .into(),
            position: [x, 0.375, 0.5],
            yaw: 0.0,
            velocity: [0.0; 3],
            seat: [0.0, 0.0, 0.0],
            revision: client_world::VehicleRevision { pose, motion: 0 },
            placed_at: 0,
        };
        let mut advance = |vehicle| {
            let ride = crate::movement::PhysicsSampleContext {
                mode_intent: ModeIntent {
                    ride: Some(crate::movement::RideKind::Boat),
                    vehicle: Some(vehicle),
                    ..ModeIntent::default()
                },
                ..Default::default()
            };
            let frame = physics.advance_with_context(
                std::time::Duration::from_millis(50),
                MovementInput::default(),
                ride,
                &Ground,
            );
            assert_eq!(frame.completed_ticks, 1);
            assert_eq!(physics.tick_alpha(), 0.0);
            let seat = physics.state().unwrap().position.x;
            (seat, physics.render_feet_position().unwrap()[0])
        };
        advance(boat(0.5, -7, 0));
        advance(boat(0.5, -7, 0));
        let (seat, _) = advance(boat(6.5, -7, 1));
        assert!((seat - 2.5).abs() < 0.1, "{seat}");
        let (_, drawn) = advance(boat(20.5, -8, 1));
        assert!((drawn - 20.5).abs() < 0.1, "{drawn}");
    }

    /// [`Ground`] whose terrain beyond x = 100 loads once `loaded` is set.
    struct LoadingGround {
        loaded: std::cell::Cell<bool>,
    }

    impl CollisionWorld for LoadingGround {
        fn ensure_movement_origin(&self, feet: Vec3) -> Result<(), WorldQueryError> {
            if self.loaded.get() {
                Ok(())
            } else {
                EdgeGround.ensure_movement_origin(feet)
            }
        }

        fn collision_boxes(
            &self,
            query: Aabb,
        ) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
            Ground.collision_boxes(query)
        }
    }

    /// Boarding another boat in terrain that is still loading starts there once its tick runs, and
    /// the rider renders there rather than easing from the old boat.
    #[test]
    fn a_boat_in_loading_terrain_still_starts_its_rider_at_the_new_seat() {
        let world = LoadingGround {
            loaded: std::cell::Cell::new(false),
        };
        let mut physics = super::super::LocalPhysicsController::default();
        physics.reanchor_network_position([0.5, protocol::PLAYER_NETWORK_OFFSET, 0.5], 100, true);
        let boat = |x: f32, unique_id: i64, pose: u64| SteeredVehicle {
            runtime_id: 7,
            unique_id,
            body: sim::BoatBody {
                width: 1.4,
                height: 0.455,
                height_offset: 0.375,
            }
            .into(),
            position: [x, 0.375, 0.5],
            yaw: 0.0,
            velocity: [0.0; 3],
            seat: [0.0, 0.0, 0.0],
            revision: client_world::VehicleRevision { pose, motion: 0 },
            placed_at: 0,
        };
        let advance = |physics: &mut super::super::LocalPhysicsController, vehicle| {
            let ride = crate::movement::PhysicsSampleContext {
                mode_intent: ModeIntent {
                    ride: Some(crate::movement::RideKind::Boat),
                    vehicle: Some(vehicle),
                    ..ModeIntent::default()
                },
                ..Default::default()
            };
            physics.advance_with_context(
                std::time::Duration::from_millis(50),
                MovementInput::default(),
                ride,
                &world,
            )
        };
        for _ in 0..2 {
            assert_eq!(advance(&mut physics, boat(0.5, -7, 0)).completed_ticks, 1);
        }
        assert!(advance(&mut physics, boat(150.5, -8, 0)).blocked.is_some());
        world.loaded.set(true);
        assert_eq!(advance(&mut physics, boat(150.5, -8, 0)).completed_ticks, 1);
        assert_eq!(physics.tick_alpha(), 0.0);
        let feet = physics.render_feet_position().unwrap();
        assert!((feet[0] - 150.5).abs() < 0.1, "{feet:?}");
    }

    #[test]
    fn the_forward_key_rows_at_full_power_on_a_diagonal() {
        let steered = SteeredVehicle {
            runtime_id: 7,
            unique_id: -7,
            body: sim::BoatBody {
                width: 1.4,
                height: 0.455,
                height_offset: 0.375,
            }
            .into(),
            position: [0.5, 0.375, 0.5],
            yaw: 0.0,
            velocity: [0.0; 3],
            seat: [0.0, -0.2, 0.0],
            revision: client_world::VehicleRevision { pose: 0, motion: 0 },
            placed_at: 0,
        };
        let diagonal = MovementInput {
            forward: std::f64::consts::FRAC_1_SQRT_2,
            strafe: std::f64::consts::FRAC_1_SQRT_2,
            ..MovementInput::default()
        };
        let strafe = diagonal.processed_controls().move_vector[0] as f32;
        let expected = VehiclePrediction::default()
            .step(
                0,
                Some(steered),
                RiderControls::steering([strafe, 1.0]),
                &Ground,
            )
            .unwrap();
        let mut intent = ModeIntent {
            vehicle: Some(steered),
            ..ModeIntent::default()
        };
        seat_rider(
            &mut VehiclePrediction::default(),
            &mut PlayerState::new(Vec3::new(0.5, 0.0, 0.5)),
            &diagonal,
            true,
            &mut intent,
            &Ground,
            &mut None,
        )
        .unwrap();
        assert_eq!(intent.ride_seat, expected);
    }

    #[test]
    fn a_predicted_seat_is_retained_for_player_replay() {
        let mut intent = ModeIntent {
            vehicle: Some(SteeredVehicle {
                runtime_id: 7,
                unique_id: -7,
                body: sim::BoatBody {
                    width: 1.4,
                    height: 0.455,
                    height_offset: 0.375,
                }
                .into(),
                position: [0.5, 0.375, 0.5],
                yaw: 0.0,
                velocity: [0.0; 3],
                seat: [0.0, -0.2, 0.0],
                revision: client_world::VehicleRevision { pose: 0, motion: 0 },
                placed_at: 0,
            }),
            // The streamed seat sampled before the tick, which replay must not reuse.
            ride_seat: Some([9.0, 9.0, 9.0]),
            ..ModeIntent::default()
        };
        let mut state = PlayerState::new(Vec3::new(3.0, 0.0, 3.0));
        let mut error = None;
        seat_rider(
            &mut VehiclePrediction::default(),
            &mut state,
            &MovementInput::default(),
            false,
            &mut intent,
            &Ground,
            &mut error,
        )
        .unwrap();
        assert_eq!(error, None);
        let seat = intent.ride_seat.unwrap();
        assert_eq!(seat[0], 0.5);
        assert_eq!(state.position.x, f64::from(seat[0]));
        assert_eq!(state.position.y, f64::from(seat[1]));
    }
}

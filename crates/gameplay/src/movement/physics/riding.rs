//! Seats a riding player for the coming tick.

use sim::{CollisionWorld, MovementInput, PlayerState, Vec3, WorldQueryError};

use crate::movement::ModeIntent;
use crate::movement::vehicle::{CorrectedSeat, VehicleCorrection, VehiclePrediction};

/// Where seating moved the rider this tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Seated {
    /// The rider's exact position before this tick seated it, which a failed tick restores.
    pub from: Vec3,
    /// The displacement the seat applied, as the tick's movement reports it.
    pub delta: [f32; 3],
}

/// Seats the rider on the boat it steers, predicting the boat's tick, or else on the
/// mount's streamed seat. Returns where seating moved the rider. A steered boat whose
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
    // The forward key rows at full power even where a diagonal shortens the move vector.
    let forward = if forward_down { 1.0 } else { forward };
    let seat = match vehicle.step(intent.vehicle, [strafe, forward], world) {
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

    /// Draws the rider of a streamed mount at `feet`, where this frame's mount puts its seat,
    /// until the next call; `None` returns it to the ticked seat. The ticked seat holds until
    /// the next tick, so without this a rider and its camera would step at the tick rate
    /// while the mount glides. Presentation only, read through [`Self::ride_render_offset`]:
    /// the seat the ticks send and the render feet and eye that picks and interactions
    /// originate from stay the ticked seat.
    pub fn set_streamed_ride_render(&mut self, feet: Option<[f32; 3]>) {
        self.view.ride_render_feet = feet.filter(|feet| feet.iter().all(|axis| axis.is_finite()));
    }

    /// How far the streamed mount's frame draws the rider from [`Self::render_feet_position`],
    /// to add to the drawn body and camera but never to a pick or sent position. Zero unless
    /// the player is riding with a staged mount pose.
    #[must_use]
    pub fn ride_render_offset(&self) -> [f32; 3] {
        let (Some(drawn), Some(ticked)) = (self.view.ride_render_feet, self.render_feet_position())
        else {
            return [0.0; 3];
        };
        if self.modes.mode() != sim::MovementMode::Riding {
            return [0.0; 3];
        }
        std::array::from_fn(|axis| drawn[axis] - ticked[axis])
    }

    /// Ends render easing at the committed state, for the eye, visual corrections and the
    /// steered boat alike, so a blocked frame shows the rider on its boat.
    pub(super) fn finish_render_interpolation(&mut self) {
        self.view.eye_offset.finish_interpolation();
        self.view.visual_correction.finish_interpolation();
        self.vehicle.finish_interpolation();
    }

    /// Forgets the steered boat's prediction; the next steered tick starts a new one. A new
    /// session's boat, even one with the old ids, starts its own prediction.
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
                },
                position: [0.5, 0.375, 0.5],
                yaw: 0.0,
                velocity: [0.0; 3],
                seat: [0.0; 3],
                revision: client_world::VehicleRevision { pose: 0, motion: 0 },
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
                    },
                    position: [99.95, 0.375, 0.5],
                    yaw: 0.0,
                    velocity: [0.6, 0.0, 0.0],
                    seat: [0.0, 0.0, 0.0],
                    revision: client_world::VehicleRevision { pose: 0, motion: 0 },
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
                    },
                    position: [10_000_000.0, 0.375, 0.5],
                    yaw: 0.0,
                    velocity: [0.6, 0.0, 0.0],
                    seat: [0.0, 0.0, 0.0],
                    revision: client_world::VehicleRevision { pose: 1, motion: 0 },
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
            },
            position: [99.0, 0.375, 0.5],
            yaw: 0.0,
            velocity: [0.3, 0.0, 0.0],
            seat: [0.0, 0.0, 0.0],
            revision: Default::default(),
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

    /// A boat teleported by the server restarts its prediction at the new pose, and its rider
    /// renders there at once rather than easing across the jump.
    #[test]
    fn a_teleported_boat_s_rider_renders_at_the_new_seat() {
        let mut physics = super::super::LocalPhysicsController::default();
        physics.reanchor_network_position([0.5, protocol::PLAYER_NETWORK_OFFSET, 0.5], 100, true);
        let boat = |x: f32, pose: u64| SteeredVehicle {
            runtime_id: 7,
            unique_id: -7,
            body: sim::BoatBody {
                width: 1.4,
                height: 0.455,
                height_offset: 0.375,
            },
            position: [x, 0.375, 0.5],
            yaw: 0.0,
            velocity: [0.0; 3],
            seat: [0.0, 0.0, 0.0],
            revision: client_world::VehicleRevision { pose, motion: 0 },
        };
        for vehicle in [boat(0.5, 0), boat(0.5, 0), boat(20.5, 1)] {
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
        }
        assert_eq!(physics.tick_alpha(), 0.0);
        let feet = physics.render_feet_position().unwrap();
        assert!((feet[0] - 20.5).abs() < 0.1, "{feet:?}");
    }

    /// The rider of a streamed mount is drawn where the mount draws its seat this frame, as an
    /// offset from the ticked seat, while the render feet, the render eye (the origin of picks
    /// and interactions) and the seat its ticks send stay the ticked ones. Only a riding player
    /// has an offset, and a non-finite seat is ignored.
    #[test]
    fn a_streamed_rider_draws_at_the_mount_s_render_seat_as_an_offset() {
        let mut physics = super::super::LocalPhysicsController::default();
        physics.reanchor_network_position([0.5, protocol::PLAYER_NETWORK_OFFSET, 0.5], 100, true);
        let ride = |seat| crate::movement::PhysicsSampleContext {
            mode_intent: ModeIntent {
                ride: Some(crate::movement::RideKind::Other),
                ride_seat: seat,
                ..ModeIntent::default()
            },
            ..Default::default()
        };
        let advance = |physics: &mut super::super::LocalPhysicsController, seat| {
            physics.advance_with_context(
                std::time::Duration::from_millis(50),
                MovementInput::default(),
                ride(seat),
                &Ground,
            )
        };
        let seat = [2.0, 0.0, 4.0];
        let drawn = [2.4, 0.1, 4.0];
        assert_eq!(advance(&mut physics, Some(seat)).completed_ticks, 1);
        assert_eq!(physics.render_feet_position(), Some(seat));
        assert_eq!(physics.ride_render_offset(), [0.0; 3]);
        let sent = physics.network_position();
        let eye = physics.render_eye_position().unwrap();

        physics.set_streamed_ride_render(Some(drawn));
        for axis in 0..3 {
            assert!((physics.ride_render_offset()[axis] - (drawn[axis] - seat[axis])).abs() < 1e-6);
        }
        assert_eq!(physics.render_feet_position(), Some(seat));
        assert_eq!(physics.render_eye_position(), Some(eye));
        assert_eq!(physics.network_position(), sent);

        physics.set_streamed_ride_render(Some([f32::NAN, 0.0, 0.0]));
        assert_eq!(physics.ride_render_offset(), [0.0; 3]);

        // A dismounted player walks on its own position, whatever was last drawn.
        physics.set_streamed_ride_render(Some(drawn));
        let walking = crate::movement::PhysicsSampleContext::default();
        physics.advance_with_context(
            std::time::Duration::from_millis(50),
            MovementInput::default(),
            walking,
            &Ground,
        );
        assert_eq!(physics.ride_render_offset(), [0.0; 3]);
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

    /// A boat teleported into terrain that is still loading restarts at the new pose once its
    /// tick runs, and its rider renders there rather than easing from the old pose.
    #[test]
    fn a_teleport_into_loading_terrain_still_restarts_the_rider_at_the_new_seat() {
        let world = LoadingGround {
            loaded: std::cell::Cell::new(false),
        };
        let mut physics = super::super::LocalPhysicsController::default();
        physics.reanchor_network_position([0.5, protocol::PLAYER_NETWORK_OFFSET, 0.5], 100, true);
        let boat = |x: f32, pose: u64| SteeredVehicle {
            runtime_id: 7,
            unique_id: -7,
            body: sim::BoatBody {
                width: 1.4,
                height: 0.455,
                height_offset: 0.375,
            },
            position: [x, 0.375, 0.5],
            yaw: 0.0,
            velocity: [0.0; 3],
            seat: [0.0, 0.0, 0.0],
            revision: client_world::VehicleRevision { pose, motion: 0 },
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
            assert_eq!(advance(&mut physics, boat(0.5, 0)).completed_ticks, 1);
        }
        assert!(advance(&mut physics, boat(150.5, 1)).blocked.is_some());
        world.loaded.set(true);
        assert_eq!(advance(&mut physics, boat(150.5, 1)).completed_ticks, 1);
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
            },
            position: [0.5, 0.375, 0.5],
            yaw: 0.0,
            velocity: [0.0; 3],
            seat: [0.0, -0.2, 0.0],
            revision: client_world::VehicleRevision { pose: 0, motion: 0 },
        };
        let diagonal = MovementInput {
            forward: std::f64::consts::FRAC_1_SQRT_2,
            strafe: std::f64::consts::FRAC_1_SQRT_2,
            ..MovementInput::default()
        };
        let strafe = diagonal.processed_controls().move_vector[0] as f32;
        let expected = VehiclePrediction::default()
            .step(Some(steered), [strafe, 1.0], &Ground)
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
                },
                position: [0.5, 0.375, 0.5],
                yaw: 0.0,
                velocity: [0.0; 3],
                seat: [0.0, -0.2, 0.0],
                revision: client_world::VehicleRevision { pose: 0, motion: 0 },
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

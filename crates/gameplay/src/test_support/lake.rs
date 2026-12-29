//! A rider rowing an oak boat across still water, and the server correcting the boat.

use std::time::Duration;

use client_world::CommittedControlEvent;
use protocol::{MovementCorrectionSubject, PlayerMovementCorrectionEvent};
use sim::{
    Aabb, BlockPhysicsFacts, BlockPhysicsFlags, BlockPhysicsSample, BoatBody, CollisionQuery,
    CollisionWorld, MovementInput, SurfaceResponse, Vec3, WorldQueryError,
};

use crate::committed_control::{
    CommittedGameplayState, ControlDisposition, ControlObservation, SpatialReset,
};
use crate::movement::vehicle::SteeredVehicle;
use crate::movement::{
    LocalMovementEffectTimeline, LocalMovementSpeedAuthority, LocalPhysicsController, ModeIntent,
    MovementSource, MovementTicker, PhysicsMovementSample, PhysicsSampleContext, RideKind,
};

const SESSION: u64 = 7;

/// Still water up to y = 63 over a floor at y = 58.
pub struct Lake;

impl CollisionWorld for Lake {
    fn collision_boxes(&self, query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        let mut boxes = Vec::new();
        for x in query.min.x.floor() as i32..=query.max.x.floor() as i32 {
            for y in query.min.y.floor() as i32..=query.max.y.floor().min(58.0) as i32 {
                for z in query.min.z.floor() as i32..=query.max.z.floor() as i32 {
                    let min = Vec3::new(f64::from(x), f64::from(y), f64::from(z));
                    boxes.push(Aabb::new(min, min + Vec3::ONE));
                }
            }
        }
        Ok(CollisionQuery::synthetic(boxes))
    }

    fn primary_is_air(
        &self,
        block: [i32; 3],
    ) -> Result<Option<CollisionQuery<bool>>, WorldQueryError> {
        Ok(Some(CollisionQuery::synthetic(block[1] > 62)))
    }

    fn block_physics(&self, block: [i32; 3]) -> Result<BlockPhysicsSample, WorldQueryError> {
        let water = (59..=62).contains(&block[1]);
        Ok(BlockPhysicsSample {
            layers: Box::new([BlockPhysicsFacts {
                friction: 0.6,
                horizontal_speed_factor: 1.0,
                vertical_speed_factor: 1.0,
                fluid_height_blocks: if water { 8.0 / 9.0 } else { 0.0 },
                flags: if water {
                    BlockPhysicsFlags::WATER
                } else {
                    BlockPhysicsFlags::default()
                },
                surface_response: SurfaceResponse::None,
            }]),
            identity: CollisionQuery::synthetic(()).identity,
        })
    }
}

/// An oak boat's collision box and origin, as its entity facts give them.
pub const OAK: BoatBody = BoatBody {
    width: 1.4,
    height: 0.455,
    height_offset: 0.375,
};

/// A resting oak boat on the [`Lake`] that rows towards +x.
#[must_use]
pub fn boat() -> SteeredVehicle {
    SteeredVehicle {
        runtime_id: 7,
        unique_id: -7,
        body: OAK.into(),
        position: [0.5, 62.6, 0.5],
        yaw: 0.0,
        velocity: [0.0; 3],
        seat: [0.0, -0.2, 0.0],
        revision: client_world::VehicleRevision { pose: 0, motion: 0 },
        placed_at: 0,
    }
}

/// A rider about to steer [`boat`], with authorized physics at tick 100.
#[must_use]
pub fn boarded() -> (MovementTicker, LocalPhysicsController) {
    let position = [0.5, 62.4 + protocol::PLAYER_NETWORK_OFFSET, 0.5];
    let (epoch, _) = tokio::sync::watch::channel(Default::default());
    let mut movement = MovementTicker::with_epoch_publisher(epoch);
    movement.reset(SESSION, 100, position);
    movement.set_source(MovementSource::Physics);
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position(position, 100, true);
    (movement, physics)
}

/// Steers [`boat`] for `elapsed` and queues each completed tick for sending.
pub fn row(
    movement: &mut MovementTicker,
    physics: &mut LocalPhysicsController,
    elapsed: Duration,
    input: MovementInput,
) -> Vec<PhysicsMovementSample> {
    let context = PhysicsSampleContext {
        mode_intent: ModeIntent {
            ride: Some(RideKind::Boat),
            vehicle: Some(boat()),
            ..ModeIntent::default()
        },
        ..PhysicsSampleContext::default()
    };
    let frame = physics.advance_with_context(elapsed, input, context, &Lake);
    assert!(frame.blocked.is_none(), "{:?}", frame.blocked);
    for sample in &frame.samples {
        movement.enqueue_completed_physics(sample.clone()).unwrap();
    }
    frame.samples
}

/// The least server correction of the boat `sample` predicted that still applies.
#[must_use]
pub fn least_correction(sample: &PhysicsMovementSample) -> PlayerMovementCorrectionEvent {
    let boat = sample.processed.vehicle.expect("a rowed tick has a boat");
    PlayerMovementCorrectionEvent {
        position: boat.position,
        delta: boat.velocity,
        pitch: boat.rotation[0],
        yaw: boat.rotation[1],
        subject: MovementCorrectionSubject::Vehicle,
        on_ground: false,
        tick: sample.tick,
        vehicle_angular_velocity: Some(2.0e-4),
    }
}

/// Commits a correction of [`boat`] and returns the rider's network position before and after
/// it.
pub fn correct(
    movement: &mut MovementTicker,
    physics: &mut LocalPhysicsController,
    correction: PlayerMovementCorrectionEvent,
) -> [[f32; 3]; 2] {
    let mut effects = LocalMovementEffectTimeline::default();
    effects.begin_session(SESSION);
    let mut speed = LocalMovementSpeedAuthority::default();
    speed.begin_session(SESSION, 0);
    let mut moved = None;
    let disposition = CommittedGameplayState {
        movement,
        physics,
        effects: &mut effects,
        speed: &mut speed,
        session_generation: SESSION,
        dimension: 0,
        dimension_transfer_active: false,
    }
    .apply(
        CommittedControlEvent::VehicleMovementCorrection {
            sequence: 1,
            correction,
            vehicle_runtime_id: boat().runtime_id,
            vehicle_revision: boat().revision,
        },
        &Lake,
        |observed| {
            if let ControlObservation::Correction {
                previous, position, ..
            } = observed
            {
                moved = Some([previous, position]);
            }
        },
    );
    assert_eq!(
        disposition,
        ControlDisposition::Spatial(SpatialReset::Correction)
    );
    moved.expect("an applied correction reports where it moved the rider")
}

//! The boat or horse the local player steers. The client predicts its pose, so server movement
//! lands on it only when the server teleports or forces the move; which vehicle that is follows
//! the current links. Server changes to it advance its [`VehicleRevision`], which prediction
//! follows.

use protocol::ActorMoveEvent;
use protocol_ids::ActorFlag;

use super::{ActorPose, ActorSnapshot, ActorStore};

impl ActorSnapshot {
    /// Whether only the server moves riders off this vehicle, so a rider leaving it waits for
    /// the server instead of placing itself.
    #[must_use]
    pub fn server_owns_dismount(&self) -> bool {
        self.flag(ActorFlag::DoesServerAuthOnlyDismount.wire_value())
    }
}

/// Server changes to the predicted vehicle that prediction follows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VehicleRevision {
    /// Admitted moves and respawns; prediction restarts from the boat's retained pose.
    pub pose: u64,
    /// Motion updates; prediction keeps its pose and takes the new motion.
    pub motion: u64,
}

/// One tick's predicted pose of the vehicle the local player steers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocalVehicleFeed {
    pub runtime_id: u64,
    /// The vehicle revision this prediction follows.
    pub revision: VehicleRevision,
    /// Collision feet: the bottom centre of the vehicle's box.
    pub position: [f32; 3],
    pub yaw: f32,
    /// Displacement per tick.
    pub velocity: [f32; 3],
    /// Where the vehicle renders this frame, on the rider's physics clock rather than the
    /// remote actors' clock, so it stays under its rider.
    pub render_position: [f32; 3],
    pub render_yaw: f32,
}

#[derive(Debug, Clone, Default)]
pub(super) struct LocalVehicle {
    /// Server changes to the predicted vehicle, which prediction follows.
    revision: VehicleRevision,
    /// The vehicle the latest feed predicted. Its changes count even while the local player
    /// does not steer it, so a prediction resumed after regaining control restarts from them.
    predicted: Option<u64>,
    /// The pose the server's moves of the predicted vehicle add up to, refused ones included. A
    /// move that names only some axes keeps the others from here.
    streamed: Option<ActorPose>,
    /// The accepted feed's render pose, which holds the vehicle's displayed pose through actor
    /// ticks.
    render: Option<(u64, ActorPose)>,
    /// Passengers held on the vehicle's render pose, released with it.
    held_passengers: Vec<u64>,
    /// The local player after it got off its vehicle on the client, until the server's links
    /// for it change: the client's one record of that leave, which
    /// [`ActorStore::ridden_unique_id`] applies for every reader. Its committed link stays,
    /// so the server's unlink still commits.
    pub(super) left_rider: Option<i64>,
    /// The `(rider, vehicle)` the local player got off on the client, while movement
    /// collision still passes through that vehicle. Unverified against vanilla: a rider placed
    /// inside the vehicle's box would otherwise be pushed out of it. The caller releases it
    /// once the player's box no longer overlaps the vehicle.
    pub(super) passed_through: Option<(i64, i64)>,
}

impl LocalVehicle {
    /// The streamed pose of `runtime_id` while the client predicts it.
    pub(super) fn streamed_pose(&self, runtime_id: u64) -> Option<ActorPose> {
        self.streamed.filter(|_| self.predicted == Some(runtime_id))
    }

    pub(super) fn note_streamed_pose(&mut self, runtime_id: u64, pose: ActorPose) {
        if self.predicted == Some(runtime_id) {
            self.streamed = Some(pose);
        }
    }
}

impl ActorStore {
    /// Takes the linked local player `local` off its vehicle as getting off does on the
    /// client: it rides nothing until the server's links for it change.
    /// Movement collision passes through that vehicle until the caller releases it.
    pub(crate) fn leave_local_vehicle(&mut self, local: i64) {
        if let Some(&vehicle) = self.riding.rider_to_ridden.get(&local) {
            self.riding.local_vehicle.left_rider = Some(local);
            self.riding.local_vehicle.passed_through = Some((local, vehicle));
        }
    }

    /// Ends a client-side leave once the server's links for `rider` change.
    pub(super) fn forget_left_rider(&mut self, rider: i64) {
        if self.riding.local_vehicle.left_rider == Some(rider) {
            self.riding.local_vehicle.left_rider = None;
        }
    }

    /// Ends movement's pass through a vehicle once `rider` boards one or `vehicle` goes.
    pub(super) fn forget_passed_through(&mut self, rider: Option<i64>, vehicle: Option<i64>) {
        if self
            .riding
            .local_vehicle
            .passed_through
            .is_some_and(|(left, left_vehicle)| {
                Some(left) == rider || Some(left_vehicle) == vehicle
            })
        {
            self.riding.local_vehicle.passed_through = None;
        }
    }

    /// The vehicle movement collision passes through for `rider`, which got off it on the
    /// client.
    pub(super) fn passed_through_vehicle(&self, rider: i64) -> Option<i64> {
        self.riding
            .local_vehicle
            .passed_through
            .filter(|(left, _)| *left == rider)
            .map(|(_, vehicle)| vehicle)
    }

    /// Collision bounds of the vehicle movement passes through for `rider`.
    pub(crate) fn passed_through_bounds(&self, rider: i64) -> Option<super::ActorCollisionBounds> {
        self.snapshot_by_unique(self.passed_through_vehicle(rider)?)?
            .movement_collision_bounds()
    }

    /// Makes movement collide with the vehicle `rider` got off again.
    pub(crate) fn release_passed_through(&mut self, rider: i64) {
        self.forget_passed_through(Some(rider), None);
    }

    /// Whether the local player `local` got off its vehicle on the client while the server's
    /// link for it still stands.
    pub(crate) fn left_local_vehicle(&self, local: i64) -> bool {
        self.riding.local_vehicle.left_rider == Some(local)
            && self.riding.rider_to_ridden.contains_key(&local)
    }

    /// The vehicle the local player currently steers, from the current links; the client
    /// predicts it while this holds.
    pub(crate) fn local_steered_vehicle(&self) -> Option<u64> {
        let local = self
            .actors
            .get(&self.remote_state_excluded_runtime_id?)?
            .unique_id;
        let vehicle = self.ridden_unique_id(local)?;
        self.rider_controls_vehicle(local)
            .then(|| self.snapshot_by_unique(vehicle))
            .flatten()
            .map(|vehicle| vehicle.runtime_id)
    }

    /// Drives the predicted pose of the vehicle the local player steers. A feed for another
    /// actor, or one predicted before the latest server move, is ignored. Actor ticks land on
    /// the fed tick pose, which prediction restarts from, while the vehicle displays the
    /// fed render pose.
    pub(crate) fn sync_local_vehicle(&mut self, feed: Option<LocalVehicleFeed>) {
        self.release_local_vehicle_render();
        let Some(feed) = feed.filter(|feed| {
            feed.position
                .iter()
                .chain(&feed.velocity)
                .chain(&feed.render_position)
                .chain(&[feed.yaw, feed.render_yaw])
                .all(|value| value.is_finite())
        }) else {
            self.riding.local_vehicle.predicted = None;
            self.riding.local_vehicle.streamed = None;
            return;
        };
        if self.riding.local_vehicle.predicted != Some(feed.runtime_id) {
            self.riding.local_vehicle.predicted = Some(feed.runtime_id);
            self.riding.local_vehicle.streamed = self
                .actors
                .get(&feed.runtime_id)
                .map(ActorSnapshot::last_received_pose);
        }
        if self.local_steered_vehicle() != Some(feed.runtime_id)
            || feed.revision != self.riding.local_vehicle.revision
        {
            return;
        }
        let Some(actor) = self.actors.get_mut(&feed.runtime_id) else {
            return;
        };
        let pitch = actor.received_pose.pitch;
        let pose = |position, yaw| ActorPose {
            y_origin: Default::default(),
            position,
            pitch,
            yaw,
            head_yaw: yaw,
        };
        actor.received_pose = pose(feed.position, feed.yaw);
        actor.status.movement_interpolation = Default::default();
        actor.interpolation_ticks_remaining = 0;
        let ticks_per_second = 1.0 / simulation_clock::TICK_DURATION.as_secs_f32();
        actor.velocity = feed.velocity.map(|axis| axis * ticks_per_second);
        actor.status.native_velocity = feed.velocity;
        self.riding.local_vehicle.render =
            Some((feed.runtime_id, pose(feed.render_position, feed.render_yaw)));
        self.show_local_vehicle_render();
    }

    /// The yaw the predicted vehicle `runtime_id` renders at this frame, from its latest feed.
    pub(super) fn local_vehicle_render_yaw(&self, runtime_id: u64) -> Option<f32> {
        self.riding
            .local_vehicle
            .render
            .filter(|(predicted, _)| *predicted == runtime_id)
            .map(|(_, pose)| pose.yaw)
    }

    /// Whether `runtime_id` is the predicted vehicle held at its fed render pose.
    pub(super) fn local_vehicle_renders_on_rider_clock(&self, runtime_id: u64) -> bool {
        self.riding
            .local_vehicle
            .render
            .is_some_and(|(predicted, _)| predicted == runtime_id)
    }

    /// Holds the predicted vehicle at its fed render pose, whatever the actor clock's point
    /// between ticks.
    pub(super) fn show_local_vehicle_render(&mut self) {
        let Some((runtime_id, pose)) = self.riding.local_vehicle.render else {
            return;
        };
        if let Some(actor) = self.actors.get_mut(&runtime_id) {
            actor.previous_pose = pose;
            actor.set_current_pose(pose);
            actor.status.predicted_render_yaw = Some(pose.yaw);
            self.effect_members.collidable.update(actor);
        }
        // Riders who left since the last hold return to their own heading.
        for runtime_id in std::mem::take(&mut self.riding.local_vehicle.held_passengers) {
            if let Some(actor) = self.actors.get_mut(&runtime_id) {
                actor.status.predicted_render_yaw = None;
            }
        }
        self.riding.local_vehicle.held_passengers = self.hold_passengers_on(runtime_id);
    }

    /// Holds the predicted vehicle's pick state at its fed render pose, as each actor tick holds
    /// the live one, so picks seat its passengers where they are drawn.
    pub(super) fn hold_local_vehicle_pick(&mut self) {
        let Some((runtime_id, pose)) = self.riding.local_vehicle.render else {
            return;
        };
        if let Ok(index) = self
            .pick_states
            .binary_search_by_key(&runtime_id, |pick| pick.runtime_id)
        {
            let pick = &mut self.pick_states[index];
            pick.previous_yaw = pose.yaw;
            pick.state.pose = pose;
        }
    }

    /// Returns a vehicle no longer fed to its ticked pose and body yaw.
    fn release_local_vehicle_render(&mut self) {
        let vehicle = self
            .riding
            .local_vehicle
            .render
            .take()
            .map(|(runtime_id, _)| runtime_id);
        let passengers = std::mem::take(&mut self.riding.local_vehicle.held_passengers);
        for runtime_id in vehicle.into_iter().chain(passengers) {
            if let Some(actor) = self.actors.get_mut(&runtime_id) {
                actor.status.predicted_render_yaw = None;
            }
        }
    }

    /// Whether a server move applies. Moves of the vehicle the local player steers and the
    /// client predicts apply only when they teleport or are forced; until prediction feeds
    /// it, the vehicle keeps its streamed movement.
    pub(super) fn admit_local_vehicle_move(&mut self, movement: &ActorMoveEvent) -> bool {
        if self.riding.local_vehicle.predicted == Some(movement.runtime_id)
            && self.local_steered_vehicle() == Some(movement.runtime_id)
            && !movement.teleported
            && !movement.force_local_move
        {
            return false;
        }
        self.note_local_vehicle_pose(movement.runtime_id);
        true
    }

    /// Advances the pose revision when the server moved or respawned the steered or last
    /// predicted vehicle, so prediction restarts from the change.
    pub(super) fn note_local_vehicle_pose(&mut self, runtime_id: u64) {
        if self.tracks_local_vehicle(runtime_id) {
            self.riding.local_vehicle.revision.pose =
                self.riding.local_vehicle.revision.pose.wrapping_add(1);
            self.release_local_vehicle_render();
        }
    }

    /// Advances the motion revision when the server set the steered or last predicted
    /// vehicle's
    /// motion, so prediction takes it without losing its pose.
    pub(super) fn note_local_vehicle_motion(&mut self, runtime_id: u64) {
        if self.tracks_local_vehicle(runtime_id) {
            self.riding.local_vehicle.revision.motion =
                self.riding.local_vehicle.revision.motion.wrapping_add(1);
        }
    }

    fn tracks_local_vehicle(&self, runtime_id: u64) -> bool {
        self.riding.local_vehicle.predicted == Some(runtime_id)
            || self.local_steered_vehicle() == Some(runtime_id)
    }

    /// Counts server changes to the predicted vehicle.
    pub(crate) const fn local_vehicle_revision(&self) -> VehicleRevision {
        self.riding.local_vehicle.revision
    }
}

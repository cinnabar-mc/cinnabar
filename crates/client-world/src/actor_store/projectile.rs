use super::*;

impl ActorSnapshot {
    /// Faces an unrotated arrow along its launch velocity without replacing a pending move.
    pub(super) fn seed_arrow_rotation(&mut self) {
        if self.entity_fact.native_class != NativeEntityClass::Arrow
            || self.previous_pose.pitch != 0.0
            || self.previous_pose.yaw != 0.0
        {
            return;
        }
        let [x, y, z] = self.velocity;
        self.yaw = x.atan2(z).to_degrees();
        self.pitch = y.atan2(x.hypot(z)).to_degrees();
        self.previous_pose.yaw = self.yaw;
        self.previous_pose.pitch = self.pitch;
        if self.interpolation_ticks_remaining == 0 {
            self.received_pose.yaw = self.yaw;
            self.received_pose.pitch = self.pitch;
        }
    }
}

impl ActorStore {
    /// Replaces remote velocity and seeds a previously unrotated arrow's launch orientation.
    pub(crate) fn apply_motion(&mut self, sequence: u64, event: protocol::ActorMotionEvent) {
        if let Some(actor) = self.actors.get_mut(&event.actor_runtime_id) {
            actor.velocity = event.motion;
            actor.status.native_velocity = event.motion;
            actor.movement_revision = sequence;
            actor.seed_arrow_rotation();
        }
        // A predicted boat takes the server's motion.
        self.note_local_vehicle_motion(event.actor_runtime_id);
    }
}

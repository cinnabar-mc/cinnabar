//! The ray a drawn frame leaves for clicks and for the inputs of the ticks after it.

use super::LocalPlayerFrameCarrier;
use bevy::prelude::{Resource, Vec3};
use protocol::identity::FifoSequence;
use render_api::PoseGeneration;
use semantic_input::PerspectiveMode;
use sim::WorldCollisionIdentity;
use simulation_clock::{PhysicsTick, identity::SessionGeneration};

/// One immutable eye ray and its complete simulation/publication identity.
#[derive(Debug, Clone, PartialEq)]
pub struct FrozenInteractionOrigin {
    session_generation: SessionGeneration,
    actor_session_id: u64,
    fifo_sequence: FifoSequence,
    physics_tick: PhysicsTick,
    pose_generation: PoseGeneration,
    perspective: PerspectiveMode,
    world_collision_identity: WorldCollisionIdentity,
    origin: Vec3,
    crosshair: Vec3,
    assisted: Option<Vec3>,
    finger: Option<Vec3>,
    reaimed: bool, // Since its frame was drawn, by the server.
}

impl FrozenInteractionOrigin {
    #[must_use]
    pub const fn session_generation(&self) -> SessionGeneration {
        self.session_generation
    }

    #[must_use]
    pub const fn actor_session_id(&self) -> u64 {
        self.actor_session_id
    }

    #[must_use]
    pub const fn fifo_sequence(&self) -> FifoSequence {
        self.fifo_sequence
    }

    #[must_use]
    pub const fn physics_tick(&self) -> PhysicsTick {
        self.physics_tick
    }

    #[must_use]
    pub const fn pose_generation(&self) -> PoseGeneration {
        self.pose_generation
    }

    #[must_use]
    pub const fn perspective(&self) -> PerspectiveMode {
        self.perspective
    }

    #[must_use]
    pub const fn world_collision_identity(&self) -> &WorldCollisionIdentity {
        &self.world_collision_identity
    }

    #[must_use]
    pub const fn origin(&self) -> Vec3 {
        self.origin
    }

    /// Where the interaction points: along a finger, else at an assisted target, else along the
    /// crosshair.
    #[must_use]
    pub fn direction(&self) -> Vec3 {
        self.assisted_direction()
            .unwrap_or_else(|| self.unassisted_direction())
    }

    /// Where an assisted target aims the interaction, unless a finger does.
    #[must_use]
    pub fn assisted_direction(&self) -> Option<Vec3> {
        self.assisted.filter(|_| self.finger.is_none())
    }

    /// Where the finger or crosshair aims the interaction without assistance.
    #[must_use]
    pub fn unassisted_direction(&self) -> Vec3 {
        self.finger.unwrap_or(self.crosshair)
    }

    /// Whether the server changed where this ray points after its frame picked along it.
    #[must_use]
    pub const fn reaimed(&self) -> bool {
        self.reaimed
    }

    /// Whether a finger aims this ray instead of the crosshair.
    #[must_use]
    pub const fn freeform(&self) -> bool {
        self.finger.is_some()
    }
}

/// Frame-frozen interaction/outbound ray. Absence is authoritative after a
/// correction, session replacement, dimension replacement, or unavailable
/// completed physics frame.
#[derive(Resource, Debug, Default, Clone, PartialEq)]
pub struct InteractionOriginSnapshot(Option<FrozenInteractionOrigin>);

impl InteractionOriginSnapshot {
    /// Aims the frozen interaction at an assisted target, unless a finger aims it.
    pub fn assist_direction(&mut self, direction: Vec3) {
        if let Some(ray) = self.0.as_mut()
            && let Some(direction) = direction.try_normalize()
        {
            ray.assisted = Some(direction);
        }
    }

    /// Returns the frozen interaction to its finger or crosshair once assistance ends.
    pub fn drop_assist(&mut self) {
        if let Some(ray) = self.0.as_mut() {
            ray.reaimed |= ray.assisted_direction().is_some();
            ray.assisted = None;
        }
    }

    /// Aims the frozen interaction along a finger instead of the crosshair.
    pub fn aim_freeform(&mut self, direction: Vec3) {
        if let Some(ray) = self.0.as_mut()
            && let Some(direction) = direction.try_normalize()
        {
            ray.finger = Some(direction);
        }
    }

    /// Points whatever aims the frozen interaction along `direction` instead.
    pub fn redirect(&mut self, direction: Vec3) {
        if self
            .0
            .as_ref()
            .is_some_and(FrozenInteractionOrigin::freeform)
        {
            self.aim_freeform(direction);
        } else {
            self.assist_direction(direction);
        }
    }

    /// Aims the frozen interaction along the `[yaw, pitch]` a server turned the view to, which
    /// keeps it usable for presses.
    pub fn turn(&mut self, [yaw, pitch]: [f32; 2]) {
        if let Some(ray) = self.0.as_mut() {
            ray.crosshair = super::look_vector([yaw, pitch]);
            ray.assisted = None;
            ray.finger = None;
            ray.reaimed = true;
        }
    }

    pub fn publish_from_local_player_frame(&mut self, carrier: &LocalPlayerFrameCarrier) {
        self.0 = carrier.snapshot().map(|frame| FrozenInteractionOrigin {
            session_generation: frame.session_generation(),
            actor_session_id: frame.actor_session_id(),
            fifo_sequence: frame.fifo_sequence(),
            physics_tick: frame.physics_tick(),
            pose_generation: frame.pose_generation(),
            perspective: frame.perspective(),
            world_collision_identity: frame.world_collision_identity().clone(),
            origin: frame.eye(),
            crosshair: frame.direction(),
            assisted: None,
            finger: None,
            reaimed: false,
        });
    }

    #[must_use]
    pub const fn outbound_ray(&self) -> Option<&FrozenInteractionOrigin> {
        self.0.as_ref()
    }

    #[must_use]
    pub fn outbound_ray_for_authority(
        &self,
        session_generation: SessionGeneration,
        fifo_sequence: FifoSequence,
        physics_tick: PhysicsTick,
        pose_generation: PoseGeneration,
        world_collision_identity: &WorldCollisionIdentity,
    ) -> Option<&FrozenInteractionOrigin> {
        self.0.as_ref().filter(|ray| {
            ray.session_generation == session_generation
                && ray.fifo_sequence == fifo_sequence
                && ray.physics_tick == physics_tick
                && ray.pose_generation == pose_generation
                && &ray.world_collision_identity == world_collision_identity
        })
    }

    pub fn invalidate(&mut self) {
        self.0 = None;
    }
}

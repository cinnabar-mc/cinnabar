//! Position-only server authority retained with the next completed controller frame.

use super::*;

#[derive(Debug, Clone, Copy)]
pub(super) struct ActorPositionUpdate {
    feet: Vec3,
    pub(super) height: movement_lerp::NetworkHeight,
    on_ground: bool,
    /// Velocity a `MovePlayer` teleport leaves, which also suppresses the travel of its tick.
    /// Other placements keep the velocity they find.
    teleport_velocity: Option<Vec3>,
}

impl ActorPositionUpdate {
    fn new(network_position: [f32; 3], on_ground: bool) -> Self {
        Self {
            height: movement_lerp::NetworkHeight::new(network_position[1]),
            feet: Vec3::new(
                f64::from(network_position[0]),
                f64::from(network_position[1] - PLAYER_NETWORK_OFFSET),
                f64::from(network_position[2]),
            ),
            on_ground,
            teleport_velocity: None,
        }
    }

    /// Applies the placement, preserving abilities and queued impulses.
    ///
    /// A teleport replaces velocity but keeps the previous move's collisions, which its
    /// stationary tick still reports. Other placements drop them and keep velocity.
    pub(super) fn apply(self, state: &mut PlayerState) {
        state.set_position(self.feet);
        state.on_ground = self.on_ground;
        match self.teleport_velocity {
            Some(velocity) => state.velocity = velocity,
            None => state.collisions = sim::AxisCollisions::default(),
        }
    }

    pub(super) fn skips_travel(self) -> bool {
        self.teleport_velocity.is_some()
    }

    /// Lets a later impulse for the same frame win over a teleport's cleared velocity.
    pub(super) fn replace_teleport_velocity(&mut self, velocity: Vec3) {
        if let Some(teleport) = &mut self.teleport_velocity {
            *teleport = velocity;
        }
    }

    /// The placement a frame keeps once a later correction replaces its spatial state.
    /// A teleport keeps suppressing the travel of its tick.
    pub(super) fn superseded_by(self, anchor: &super::super::PhysicsAnchor) -> Option<Self> {
        let velocity = self.teleport_velocity?;
        Some(Self {
            teleport_velocity: Some(anchor.velocity.map_or(velocity, |velocity| {
                Vec3::new(
                    f64::from(velocity[0]),
                    f64::from(velocity[1]),
                    f64::from(velocity[2]),
                )
            })),
            ..Self::new(anchor.network_position, anchor.on_ground)
        })
    }

    /// Replaces spatial authority, and velocity only for a teleport.
    pub(super) fn replace_anchor_position(self, anchor: &mut super::super::PhysicsAnchor) {
        anchor.network_position =
            movement_lerp::NetworkHeight::position(Some(self.height), self.feet);
        anchor.on_ground = self.on_ground;
        if let Some(velocity) = self.teleport_velocity {
            anchor.velocity = Some([velocity.x as f32, velocity.y as f32, velocity.z as f32]);
        }
    }
}

impl LocalPhysicsController {
    /// Explicit teleports supersede prior placements and ground writes while preserving the
    /// other replay controls.
    pub(in crate::movement) fn discard_server_actor_positions(&mut self) {
        self.corrections.actor_position_pending = None;
        self.corrections.server_ground_pending = None;
        for frame in &mut self.retained.controller_history {
            frame.actor_position = None;
            frame.server_ground = None;
        }
    }

    /// Finds the latest retained placement after a correction, including the unrecorded next frame.
    pub(super) fn actor_position_after(&self, tick: u64) -> Option<(u64, ActorPositionUpdate)> {
        if let (Some(position), Some(state)) =
            (self.corrections.actor_position_pending, self.state.as_ref())
        {
            let boundary = state.tick.saturating_add(1);
            if boundary > tick {
                return Some((boundary, position));
            }
        }
        self.retained
            .controller_history
            .iter()
            .rev()
            .find_map(|frame| {
                (frame.tick > tick)
                    .then_some(frame.actor_position)
                    .flatten()
                    .map(|position| (frame.tick, position))
            })
    }

    /// Finds the latest retained ground write after a correction, including the unrecorded next
    /// frame.
    pub(super) fn server_ground_after(&self, tick: u64) -> Option<(u64, bool)> {
        let pending = self
            .corrections
            .server_ground_pending
            .zip(self.state.as_ref());
        pending
            .map(|(on_ground, state)| (state.tick.saturating_add(1), on_ground))
            .into_iter()
            .chain(
                self.retained
                    .controller_history
                    .iter()
                    .rev()
                    .filter_map(|frame| Some((frame.tick, frame.server_ground?))),
            )
            .find(|(boundary, _)| *boundary > tick)
    }

    /// Adopts a marked server actor position, or the position a dismount places the player at,
    /// and retains its next-tick replay boundary.
    pub fn apply_server_actor_position(&mut self, position: [f32; 3], on_ground: Option<bool>) {
        if !position.into_iter().all(f32::is_finite) {
            return;
        }
        let Some(state) = self.state.as_mut() else {
            return;
        };
        let update = ActorPositionUpdate::new(position, on_ground.unwrap_or(state.on_ground));
        update.apply(state);
        self.easing.network_height = Some(update.height);
        self.corrections.server_ground_pending = None;
        self.view.previous_position = update.feet;
        self.corrections.actor_position_pending = Some(update);
    }

    /// Places the player at a `MovePlayer` teleport and suppresses the next tick's travel.
    ///
    /// Vanilla never replays for a teleport alone. A stamp inside retained history records it
    /// on the following frame, and a newer stamp on the current one, for later rewinds to
    /// reapply. A rewind also starts no later than a completed frame so recorded. Unstamped,
    /// expired and mounted teleports only change live state.
    pub(in crate::movement) fn place_teleport(
        &mut self,
        position: [f32; 3],
        tick: u64,
        on_ground: bool,
    ) {
        let recorded = self.prediction_correction_is_eligible(tick)
            && self.modes.mode() != sim::MovementMode::Riding;
        self.discard_server_actor_positions();
        self.discard_server_movement_lerp();
        let Some(state) = self.state.as_mut() else {
            return;
        };
        let update = ActorPositionUpdate {
            teleport_velocity: Some(Vec3::ZERO),
            ..ActorPositionUpdate::new(position, on_ground)
        };
        update.apply(state);
        state.clear_fall_distance();
        let current = state.tick;
        let next = current.saturating_add(1);
        self.easing.network_height = Some(update.height);
        self.view.previous_position = update.feet;
        self.view.visual_correction = visual_correction::VisualCorrection::default();
        self.skip_travel_pending = true;

        let boundary = recorded.then(|| {
            if tick > current {
                current
            } else {
                tick.saturating_add(1)
            }
        });
        // A teleport follows what the server already queued for its own frame.
        self.server_motions
            .retain(|motion| Some(motion.tick) != boundary);
        match boundary {
            Some(boundary) if boundary == next => {
                self.corrections.current_correction = None;
                self.corrections.actor_position_pending = Some(update);
            }
            Some(boundary) => {
                // A correction still held for this frame starts from the newer placement.
                if let Some(held) = self
                    .corrections
                    .current_correction
                    .as_mut()
                    .filter(|held| held.tick.checked_add(1) == Some(boundary))
                {
                    update.replace_anchor_position(held);
                }
                if let Some(frame) = self.controller_frame_mut(boundary) {
                    frame.actor_position = Some(update);
                }
                if tick < current {
                    let rewind = &mut self.corrections.teleport_rewind;
                    *rewind = Some(rewind.map_or(tick, |earlier| earlier.min(tick)));
                }
            }
            None => {}
        }
    }

    /// Places the player at a `MovePlayer` reset too old or unstamped to clear history.
    pub(in crate::movement) fn place_reset(&mut self, position: [f32; 3], on_ground: bool) {
        self.discard_server_movement_lerp();
        self.apply_server_actor_position(position, Some(on_ground));
        self.corrections.actor_position_pending = None;
        if let Some(state) = self.state.as_mut() {
            state.velocity = Vec3::ZERO;
        }
    }

    /// Leaves the offset to a Normal or Rotation `MovePlayer` position as live velocity,
    /// even though neither mode places the player there at once.
    pub fn adopt_server_move_offset(&mut self, position: [f32; 3]) {
        let Some(live) = self.network_position() else {
            return;
        };
        if !position.into_iter().all(f32::is_finite) {
            return;
        }
        if let Some(state) = self.state.as_mut() {
            state.velocity = Vec3::new(
                f64::from(position[0] - live[0]),
                f64::from(position[1] - live[1]),
                f64::from(position[2] - live[2]),
            );
        }
    }

    pub(super) fn controller_frame_mut(&mut self, tick: u64) -> Option<&mut ControllerFrame> {
        self.retained
            .controller_history
            .iter_mut()
            .find(|frame| frame.tick == tick)
    }

    /// Adopts the ground flag of a server move that places nothing at once, and retains its
    /// next-tick replay boundary.
    pub fn apply_server_ground(&mut self, on_ground: bool) {
        let Some(state) = self.state.as_mut() else {
            return;
        };
        state.on_ground = on_ground;
        self.corrections.server_ground_pending = Some(on_ground);
    }

    /// Drops the ground writes that arrived before a server move at `tick` and would replay
    /// after it, returning the live flag to its predicted value. Returns whether a completed
    /// tick already used one, so the prediction must replay without it.
    pub(crate) fn supersede_server_ground(&mut self, tick: u64) -> bool {
        if self.corrections.server_ground_pending.take().is_some()
            && let Some(state) = self.state.as_mut()
            && let Some(predicted) = self.retained.history.state_at(state.tick)
        {
            state.on_ground = predicted.on_ground;
        }
        let mut used = false;
        for frame in &mut self.retained.controller_history {
            if frame.tick > tick {
                used |= frame.server_ground.take().is_some();
            }
        }
        used
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An empty, loaded world gives movement and replay identical collision evidence.
    struct Air;

    impl CollisionWorld for Air {
        fn collision_boxes(
            &self,
            _: sim::Aabb,
        ) -> Result<sim::CollisionQuery<Vec<sim::Aabb>>, sim::WorldQueryError> {
            Ok(sim::CollisionQuery::synthetic(Vec::new()))
        }
    }

    /// Keeps the packet ground state when a correction arrives before its first tick.
    #[test]
    fn pending_lerp_ground_survives_correction() {
        for ground in [true, false] {
            let mut physics = LocalPhysicsController::default();
            physics.reanchor_network_position([0.0, 12.0, 0.0], 100, false);
            let input = MovementInput {
                jumping: true,
                ..Default::default()
            };
            let anchor = physics
                .advance(simulation_clock::TICK_DURATION, input, &Air)
                .samples
                .remove(0);
            assert!(physics.start_server_movement_lerp(
                anchor.position,
                ground,
                Default::default(),
                &Air
            ));
            physics
                .apply_correction(
                    super::super::super::PhysicsAnchor {
                        network_position: anchor.position,
                        tick: anchor.tick,
                        on_ground: !ground,
                        velocity: Some(anchor.velocity),
                    },
                    PhysicsCorrectionMode::ReplayIfRetained,
                    None,
                    &Air,
                )
                .unwrap();
            assert_eq!(physics.state().unwrap().on_ground, ground);
            let live = physics
                .advance(simulation_clock::TICK_DURATION, input, &Air)
                .samples
                .remove(0);
            assert_eq!(live.processed.jump_initiated, ground);
        }
    }

    /// Replayed jump decisions retain the last packet's ground state in either arrival order.
    #[test]
    fn replay_lerp_and_actor_ground_in_arrival_order() {
        for actor_last in [true, false] {
            for final_ground in [false, true] {
                let mut physics = LocalPhysicsController::default();
                physics.reanchor_network_position([0.0, 12.0, 0.0], 100, false);
                let input = MovementInput {
                    jumping: true,
                    ..Default::default()
                };
                let anchor = physics
                    .advance(simulation_clock::TICK_DURATION, input, &Air)
                    .samples
                    .remove(0);
                if actor_last {
                    assert!(physics.start_server_movement_lerp(
                        anchor.position,
                        !final_ground,
                        Default::default(),
                        &Air
                    ));
                    physics.apply_server_actor_position(anchor.position, Some(final_ground));
                } else {
                    physics.apply_server_actor_position(anchor.position, Some(!final_ground));
                    assert!(physics.start_server_movement_lerp(
                        anchor.position,
                        final_ground,
                        Default::default(),
                        &Air
                    ));
                }
                let live = physics
                    .advance(simulation_clock::TICK_DURATION, input, &Air)
                    .samples
                    .remove(0);
                assert_eq!(live.processed.jump_initiated, final_ground);
                physics
                    .apply_correction(
                        super::super::super::PhysicsAnchor {
                            network_position: anchor.position,
                            tick: anchor.tick,
                            on_ground: !final_ground,
                            velocity: Some(anchor.velocity),
                        },
                        PhysicsCorrectionMode::ReplayIfRetained,
                        None,
                        &Air,
                    )
                    .unwrap();
                let replayed = physics.sample_at(live.tick).unwrap();
                assert_eq!(
                    replayed.processed.jump_initiated, live.processed.jump_initiated,
                    "actor_last={actor_last}, final_ground={final_ground}"
                );
                assert_eq!(replayed.position, live.position);
                assert_eq!(replayed.velocity, live.velocity);
            }
        }
    }

    #[test]
    fn actor_position_discards_all_axis_contacts_but_keeps_authoritative_ground_state() {
        for previous_ground in [false, true] {
            for ground in [None, Some(false), Some(true)] {
                let mut physics = LocalPhysicsController::default();
                physics.reanchor_network_position([0.0, 4.0, 0.0], 100, previous_ground);
                physics.state.as_mut().unwrap().collisions = sim::AxisCollisions {
                    x: true,
                    y: true,
                    z: true,
                };
                physics.apply_server_actor_position([1.0, 4.5, 2.0], ground);
                let state = physics.state().unwrap();
                assert_eq!(state.collisions, sim::AxisCollisions::default());
                assert_eq!(state.on_ground, ground.unwrap_or(previous_ground));
            }
        }
    }

    #[test]
    fn actor_position_preserves_motion_input_and_fractional_tick_time() {
        let mut physics = LocalPhysicsController::default();
        physics.reanchor_network_position([0.0, 4.0, 0.0], 100, false);
        physics.queue_server_motion([0.25, 0.125, -0.0625], 101);
        physics.jump.previous_jump_held = true;
        physics.jump.jump_edge_pending = true;
        physics.clock.accumulated_seconds = 0.025;
        physics.state.as_mut().unwrap().jump_delay = 4;
        let mut expected = physics.state().unwrap().clone();
        let motions = physics.server_motions.clone();
        physics.apply_server_actor_position([1.0, 4.5, 2.0], Some(true));
        expected.set_position(Vec3::new(1.0, f64::from(4.5 - PLAYER_NETWORK_OFFSET), 2.0));
        expected.on_ground = true;
        assert_eq!(physics.state(), Some(&expected));
        assert_eq!(physics.server_motions, motions);
        assert!(physics.jump.previous_jump_held && physics.jump.jump_edge_pending);
        assert_eq!(physics.ticks_due(Duration::from_millis(25)), 1);
        physics.reanchor_network_position([0.0, 8.0, 0.0], 101, false);
        assert!(physics.corrections.actor_position_pending.is_none());
    }

    #[test]
    fn correction_before_the_next_tick_preserves_pending_actor_position() {
        let mut physics = LocalPhysicsController::default();
        physics.reanchor_network_position([0.0, 4.0, 0.0], 100, false);
        let sample = physics
            .advance(
                simulation_clock::TICK_DURATION,
                MovementInput::default(),
                &Air,
            )
            .samples
            .remove(0);
        let position = [1.0, 4.5, 2.0];
        physics.apply_server_actor_position(position, Some(true));
        let plan = physics
            .apply_correction(
                super::super::super::PhysicsAnchor {
                    network_position: sample.position,
                    tick: sample.tick,
                    on_ground: sample.grounded_after_tick,
                    velocity: None,
                },
                PhysicsCorrectionMode::ReplayIfRetained,
                None,
                &Air,
            )
            .unwrap();
        assert_eq!(physics.network_position(), Some(position));
        assert_eq!(plan.final_position, position);
        assert!(physics.state().unwrap().on_ground);
        assert!(physics.corrections.actor_position_pending.is_some());
    }

    #[test]
    fn actor_position_is_reapplied_when_a_correction_replays_across_its_boundary() {
        let mut physics = LocalPhysicsController::default();
        physics.reanchor_network_position([0.0, 4.0, 0.0], 100, false);
        let sample = physics
            .advance(
                simulation_clock::TICK_DURATION,
                MovementInput::default(),
                &Air,
            )
            .samples
            .remove(0);
        physics.queue_server_motion([0.25, 0.125, -0.0625], 101);
        physics.apply_server_actor_position([1.0, 4.5, 2.0], Some(false));
        let frame = physics.advance(
            simulation_clock::TICK_DURATION * 2,
            MovementInput::default(),
            &Air,
        );
        assert_eq!(frame.completed_ticks, 2);
        let expected = physics.state().unwrap().clone();
        let plan = physics
            .apply_correction(
                super::super::super::PhysicsAnchor {
                    network_position: sample.position,
                    tick: sample.tick,
                    on_ground: sample.grounded_after_tick,
                    velocity: None,
                },
                PhysicsCorrectionMode::ReplayIfRetained,
                None,
                &Air,
            )
            .unwrap();
        assert_eq!(
            plan.outcome,
            PhysicsCorrectionOutcome::Replayed {
                corrected_tick: sample.tick,
                replayed_ticks: 2
            }
        );
        assert_eq!(physics.state().unwrap().position, expected.position);
        assert_eq!(physics.state().unwrap().velocity, expected.velocity);
    }
}

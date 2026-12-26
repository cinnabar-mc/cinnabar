//! Correction rewind and replay for the local physics controller.

use super::*;

impl LocalPhysicsController {
    /// Keeps failed timeline edits inside every later rewind until their frames are rebuilt.
    pub(in crate::movement) fn require_timeline_rewind(&mut self, tick: u64) {
        self.retained.rewind_pending = Some(
            self.retained
                .rewind_pending
                .map_or(tick, |pending| pending.min(tick)),
        );
    }

    /// Returns an unresolved earlier edit, clamped to the history still available to replay.
    pub(in crate::movement) fn rewind_before(&self, tick: u64) -> Option<u64> {
        let pending = self.retained.rewind_pending?;
        let pending = pending.max(self.retained.history.oldest_tick().unwrap_or(pending));
        (pending < tick).then_some(pending)
    }

    /// Defers travel suppression until a successful tick can retain it for replay.
    #[cfg(test)]
    pub(in crate::movement) fn skip_next_travel_tick(&mut self) {
        self.skip_travel_pending = true;
    }

    /// Gives a snap the live effects of a teleport: no fall distance, no travel on the next
    /// tick, and the previous move's `collisions` still reported by it.
    pub(in crate::movement) fn finish_distant_teleport(
        &mut self,
        collisions: Option<sim::AxisCollisions>,
    ) {
        self.skip_travel_pending = true;
        if let Some(state) = self.state.as_mut() {
            state.clear_fall_distance();
            if let Some(collisions) = collisions {
                state.collisions = collisions;
            }
        }
    }

    pub(in crate::movement) fn apply_correction(
        &mut self,
        anchor: crate::movement::PhysicsAnchor,
        mode: PhysicsCorrectionMode,
        confirmation: Option<&PhysicsCorrectionConfirmation>,
        world: &impl CollisionWorld,
    ) -> Result<PhysicsCorrectionPlan, PhysicsCorrectionError> {
        let crate::movement::PhysicsAnchor {
            network_position,
            tick,
            on_ground,
            velocity,
        } = anchor;
        if !network_position.into_iter().all(f32::is_finite) {
            return Err(PhysicsCorrectionError::InvalidAnchor);
        }
        let velocity = velocity
            .filter(|velocity| velocity.iter().all(|axis| axis.is_finite()))
            .map(|velocity| {
                Vec3::new(
                    f64::from(velocity[0]),
                    f64::from(velocity[1]),
                    f64::from(velocity[2]),
                )
            });
        if matches!(mode, PhysicsCorrectionMode::Snap) {
            let previous_state = self.state.clone();
            let previous_climber = self.posture.live_climber;
            let jump_delay = self.state.as_ref().map_or(0, |state| state.jump_delay);
            let swim_amount = self.state.as_ref().map_or(0.0, |state| state.swim_amount);
            let swim_pose_active = self
                .state
                .as_ref()
                .is_some_and(|state| state.swim_pose_active);
            let previous_jump_held = self.jump.previous_jump_held;
            let jump_edge_pending = self.jump.jump_edge_pending;
            let input_edges = self.input_edges;
            let modes = self.modes;
            // The spin and its counter, including one a server clear saved, are
            // flag state a spatial snap leaves alone.
            let spin = self.state.as_ref().map(|state| {
                (
                    state.spin_attack_ticks,
                    self.posture.server_flags.cleared_spin_on(state.tick),
                )
            });
            self.reanchor_network_position_before_advance(network_position, tick, on_ground);
            // As in vanilla, MovePlayer changes spatial state without resetting
            // jump input, movement abilities or the block climber's contact.
            self.jump.previous_jump_held = previous_jump_held;
            self.jump.jump_edge_pending = jump_edge_pending;
            self.input_edges = input_edges;
            self.modes = modes;
            self.posture.live_climber = previous_climber;
            if let (Some(state), Some(previous)) = (self.state.as_mut(), previous_state.as_ref()) {
                state.keep_climber_contact(previous);
                state.keep_depenetration(previous);
                state.keep_stuck_contact(previous);
                state.keep_fall_distance(previous);
                state.keep_body_height(previous);
                state.keep_collisions(previous);
            }
            if let Some(state) = self.state.as_mut() {
                state.jump_delay = jump_delay;
                state.swim_amount = swim_amount;
                state.swim_pose_active = swim_pose_active;
                if let Some((ticks, cleared)) = spin {
                    state.spin_attack_ticks = ticks;
                    if let Some(cleared) = cleared {
                        self.posture
                            .server_flags
                            .save_cleared_spin(state.tick, cleared);
                    }
                }
            }
            if let (Some(velocity), Some(state)) = (velocity, self.state.as_mut()) {
                state.velocity = velocity;
            }
            return Ok(PhysicsCorrectionPlan {
                outcome: PhysicsCorrectionOutcome::Snapped { tick },
                corrected_tick: tick,
                final_tick: tick,
                final_position: network_position,
                anchor_input: super::super::encoding::HeldInput::default(),
                corrected_sample: None,
                replayed_samples: Vec::new(),
            });
        }

        if self.state.is_none() {
            return Err(PhysicsCorrectionError::NotRetained { tick });
        }

        let current_tick = self
            .state
            .as_ref()
            .expect("active correction checked for local state")
            .tick;
        if tick > current_tick {
            return Err(PhysicsCorrectionError::NotRetained { tick });
        }
        let Some(mut corrected) = self.retained.history.state_at(tick).cloned() else {
            return Err(PhysicsCorrectionError::NotRetained { tick });
        };
        if !self
            .retained
            .sample_history
            .iter()
            .any(|sample| sample.tick == tick)
        {
            return Err(PhysicsCorrectionError::NotRetained { tick });
        }

        let feet = Vec3::new(
            f64::from(network_position[0]),
            f64::from(network_position[1] - PLAYER_NETWORK_OFFSET),
            f64::from(network_position[2]),
        );
        // Vanilla's correction input writes both position and velocity
        // into the corrected frame before replaying later inputs.
        corrected.set_position(feet);
        corrected.on_ground = on_ground;
        // Axis collisions describe the motion that produced a position, so they
        // cannot be recomputed from a corrected anchor. They are retained only
        // when a bounded transport-success record shows that the correction
        // exactly matches the network position this client sent for that tick,
        // the retained sample used that same immutable collision identity, and
        // every chunk in that identity is still loaded at the same revision.
        // Cinnabar provisionally interprets that combination as confirmation of
        // the motion behind the position; this is a client replay policy, not
        // an established vanilla or protocol guarantee. Any missing proof or
        // mismatch clears the flags. Identity query failure
        // is semantic unavailability and does not disconnect. The position
        // comparison is exact in the sent `f32` network space because that is
        // the serialized position available to compare. The loss is bounded
        // to the corrected tick: `Simulator::tick` re-derives collisions.
        let retained_sample = self
            .retained
            .sample_history
            .iter()
            .find(|sample| sample.tick == tick)
            .expect("retained correction sample was checked");
        let server_confirmed_prediction = confirmation.is_some_and(|confirmation| {
            confirmation.position == network_position
                && retained_sample.position == network_position
                && confirmation.world_identity == retained_sample.world_identity
                && collision_identity_is_current(world, feet, &confirmation.world_identity)
                    .unwrap_or(false)
        });
        if !server_confirmed_prediction {
            corrected.collisions = sim::AxisCollisions::default();
        }
        if let Some(velocity) = velocity {
            corrected.velocity = velocity;
        }
        self.corrections.deferred_corrections.supersede(tick);
        if let Some(frame) = self.controller_frame_mut(tick.saturating_add(1))
            && let Some(position) = frame
                .actor_position
                .filter(|position| position.skips_travel())
        {
            frame.actor_position = position.superseded_by(&anchor);
        }
        self.replay_from_corrected(tick, corrected, Some(network_position), world)
    }

    /// The tick a rewind since the last completed tick started from.
    ///
    /// Vanilla rewinds once it has read every packet of the batch, so a later edit in the
    /// same batch still reaches the replayed ticks.
    pub(crate) const fn batch_rewind(&self) -> Option<u64> {
        self.corrections.batch_rewind
    }

    /// The start of this batch's rewind when terrain its ticks read has changed since, as the
    /// same batch can bring the blocks behind the correction.
    pub(in crate::movement) fn stale_batch_rewind(
        &self,
        world: &impl CollisionWorld,
    ) -> Option<u64> {
        let tick = self.corrections.batch_rewind?;
        let feet = self.state.as_ref()?.position;
        self.retained
            .sample_history
            .iter()
            .filter(|sample| sample.tick > tick)
            .any(|sample| {
                !collision_identity_is_current(world, feet, &sample.world_identity).unwrap_or(true)
            })
            .then_some(tick)
    }

    /// Re-simulates every retained tick after `tick` from its unchanged state so
    /// timeline edits recorded after it (motion, attributes, flags) take effect.
    pub(in crate::movement) fn replay_retained_from(
        &mut self,
        tick: u64,
        world: &impl CollisionWorld,
    ) -> Result<PhysicsCorrectionPlan, PhysicsCorrectionError> {
        let tick = self.rewind_before(tick).unwrap_or(tick);
        let current_tick = self
            .state
            .as_ref()
            .ok_or(PhysicsCorrectionError::NotRetained { tick })?
            .tick;
        if tick > current_tick
            || !self
                .retained
                .sample_history
                .iter()
                .any(|sample| sample.tick == tick)
        {
            return Err(PhysicsCorrectionError::NotRetained { tick });
        }
        let Some(corrected) = self.retained.history.state_at(tick).cloned() else {
            return Err(PhysicsCorrectionError::NotRetained { tick });
        };
        self.replay_from_corrected(tick, corrected, None, world)
    }

    fn replay_from_corrected(
        &mut self,
        tick: u64,
        mut corrected: PlayerState,
        corrected_network_position: Option<[f32; 3]>,
        world: &impl CollisionWorld,
    ) -> Result<PhysicsCorrectionPlan, PhysicsCorrectionError> {
        // Vanilla marks the actor corrected whenever it rewinds retained frames,
        // whatever caused the rewind; snaps never schedule a sync.
        self.prediction_sync.arm();
        let prior_state = self.state.clone();
        // A rewind restores the slowing contact of the corrected tick only over a live one,
        // which a held correction already met on arrival.
        let held = self.corrections.settling.take().is_some() && false;
        if let Some(live) = prior_state
            .as_ref()
            .filter(|live| !held && !live.is_slowed())
        {
            corrected.keep_stuck_contact(live);
        }
        let prior_climber = self.posture.live_climber;
        let prior_position = prior_state.as_ref().map(|state| state.position);
        let prior_sprinting = self.latest_sneak_sprint().map(|(_, sprinting)| sprinting);
        let prior_previous_position = self.view.previous_position;
        let on_ground = corrected.on_ground;
        let feet = corrected.position;
        let corrected_velocity = [
            corrected.velocity.x as f32,
            corrected.velocity.y as f32,
            corrected.velocity.z as f32,
        ];
        let corrected_collisions = corrected.collisions;
        let motion_overlays: Vec<sim::MotionOverlay> =
            self.server_motions.iter().copied().collect();
        let mut controller_frames = self.retained.controller_history.clone();
        // A target newer than the last tick has not started easing, so no replayed tick meets it.
        let unstarted = self
            .easing
            .movement_lerp
            .filter(movement_lerp::MovementLerp::is_retained);
        let mut movement_lerp = self.easing.movement_lerp.filter(|_| unstarted.is_none());
        let anchor_controller = controller_frames
            .iter()
            .find(|frame| frame.tick == tick)
            .cloned()
            .ok_or(PhysicsCorrectionError::NotRetained { tick })?;
        let mut modes = anchor_controller.modes;
        let mut movement_speed = anchor_controller.speed;
        let mut eye = anchor_controller.eye_offset;
        let mut sync_state = anchor_controller.sync_state;
        let deferred_corrections = self.corrections.deferred_corrections.clone();
        // Replay copies the flags back but not the spin counter, which a clear
        // on the current tick has not reset yet, nor the swim blend.
        let live_spin = self.state.as_ref().and_then(|state| {
            state
                .spin_attack_ticks
                .or_else(|| self.posture.server_flags.cleared_spin_on(state.tick))
        });
        let live_swim_amount = self.state.as_ref().map(|state| state.swim_amount);
        let live_modes = self.modes;
        let live_flag_state = self
            .state
            .as_ref()
            .map(|state| (state.spin_attack_ticks, state.swim_pose_active));
        // Each replayed tick's action baseline: the pose and spin it starts with.
        let mut baselines = Vec::new();
        // The item-use bit the last replayed word carries.
        let mut replayed_using: Option<bool> = None;
        let newest = prior_state.as_ref().map_or(tick, |state| state.tick);
        // Whether a replayed tick already stood still for a teleport.
        let mut replayed_teleport = false;
        let boosts = self.boosts.clone();
        let mut effective_climber = anchor_controller.climber;
        let mut network_height = corrected_network_position
            .map(|position| movement_lerp::NetworkHeight::new(position[1]))
            .or(anchor_controller.network_height);
        let (replay, replayed_ticks) = self
            .retained
            .history
            .rewind_and_replay_prepared(
                self.state
                    .as_mut()
                    .expect("active correction checked for local state"),
                corrected,
                &self.simulator,
                world,
                &motion_overlays,
                |state, input, world, previous| {
                    if let Some(previous) = previous {
                        let frame = controller_frames
                            .iter_mut()
                            .find(|frame| frame.tick == previous.tick_result.tick)
                            .expect("controller and prediction histories retain the same ticks");
                        network_height =
                            network_height.filter(|height| height.matches(state.position.y));
                        frame.network_height = network_height;
                        frame.environment = previous.tick_result.environment;
                        frame.climber = ClimberFlags::after_tick(
                            &frame.input,
                            &frame.environment,
                            effective_climber,
                        );
                        effective_climber = frame.climber;
                        frame.finish_eye(&mut eye, state);
                        sync_state.complete_tick(frame, state);
                        frame.sync_state = sync_state;
                    }
                    // Vanilla restores the starting frame's eye from its snapshot and
                    // refreshes later frames' from the replayed state.
                    if let Some(frame) = controller_frames
                        .iter_mut()
                        .find(|frame| frame.tick == state.tick + 1)
                    {
                        if frame.tick == tick + 1 {
                            eye = frame.entry_eye;
                        } else {
                            frame.entry_eye = eye;
                        }
                    }
                    input.liquid_attach_height = Some(f64::from(eye.height(1.0)));
                    deferred_corrections.apply_before(state);
                    let next_tick = state.tick + 1;
                    let frame = controller_frames
                        .iter_mut()
                        .find(|frame| frame.tick == next_tick)
                        .expect("controller and prediction histories retain the same ticks");
                    boosts.apply(next_tick, &mut input.effects);
                    let replacement = frame
                        .sync_server
                        .iter()
                        .any(|write| matches!(write, posture::ServerWrite::Replacement(..)));
                    let restore = frame.tick == tick + 1 || replacement;
                    if !restore && let Some(using) = replayed_using {
                        frame.flags.pose_entry = frame.flags.pose_entry.with_using_item(using);
                    }
                    frame
                        .flags
                        .replay(&mut modes, state, restore, &mut effective_climber);
                    replayed_using = Some(frame.flags.pose_word().using_item());
                    // Accepted pose changes resize before local producers can end them.
                    // Replay them with dimensions in their original arrival order.
                    sync_state.replay_server(&frame.sync_server);
                    let mut entry_modes = modes;
                    posture::replay_actor_modes(&frame.sync_server, &mut entry_modes);
                    baselines.push((
                        frame.tick,
                        modes.mode(),
                        modes.pose_flags(),
                        state.spin_attack_ticks.is_some(),
                        entry_modes.sneaking(),
                    ));
                    let environment = previous.map_or(anchor_controller.environment, |output| {
                        output.tick_result.environment
                    });
                    // A teleport holds its tick only in a rewind that starts from it before
                    // another tick has completed.
                    frame.input.skip_travel =
                        frame.teleported_live && frame.tick == tick + 1 && frame.tick == newest;
                    replayed_teleport |= frame
                        .actor_position
                        .is_some_and(actor_move::ActorPositionUpdate::skips_travel);
                    frame.prepare_speed(&mut movement_speed, modes.sprinting());
                    frame.network_height = network_height;
                    frame.prepare(
                        &mut modes,
                        environment,
                        state,
                        input,
                        sync_state.server_height(),
                        &mut movement_lerp,
                        world,
                    )?;
                    frame.finish_speed(&mut movement_speed, input);
                    network_height = frame.network_height;
                    Ok(())
                },
            )
            .map_err(|_| PhysicsCorrectionError::ReplayFailed)?;

        self.skip_travel_pending &= !replayed_teleport;
        if let (Some(state), Some(previous)) = (self.state.as_mut(), prior_state.as_ref()) {
            state.keep_fall_distance(previous);
            state.keep_stuck_contact(previous);
            state.jump_delay = previous.jump_delay;
            if replay.replayed_ticks == 0 {
                state.keep_climber_contact(previous);
                state.keep_depenetration(previous);
            }
        }

        self.corrections.deferred_corrections.mark_replayed();
        self.corrections.teleport_rewind = self
            .corrections
            .teleport_rewind
            .filter(|teleport| corrected_network_position.is_some() && tick > *teleport)
            .and_then(|_| {
                controller_frames
                    .iter()
                    .any(|frame| frame.tick == tick + 1 && frame.teleported_live)
                    .then_some(tick)
            });
        self.corrections.impulse_rewind = None;
        self.corrections.batch_rewind = Some(
            self.corrections
                .batch_rewind
                .map_or(tick, |earlier| earlier.min(tick)),
        );

        if replayed_ticks.len() != replay.replayed_ticks {
            return Err(PhysicsCorrectionError::ReplayFailed);
        }
        if let Some(last) = replayed_ticks.last() {
            let frame = controller_frames
                .iter_mut()
                .find(|frame| frame.tick == last.tick_result.tick)
                .expect("controller and prediction histories retain the same ticks");
            let state = self
                .state
                .as_ref()
                .expect("successful replay retains state");
            network_height = network_height.filter(|height| height.matches(state.position.y));
            frame.network_height = network_height;
            frame.environment = last.tick_result.environment;
            frame.climber =
                ClimberFlags::after_tick(&frame.input, &frame.environment, effective_climber);
            frame.finish_eye(&mut eye, state);
            sync_state.complete_tick(frame, state);
            frame.sync_state = sync_state;
        }
        // Replay supplies actual jump initiations; grounded correction anchors close the old arc.
        let mut jump_fold = {
            let corrected_sample = self
                .retained
                .sample_history
                .iter()
                .find(|sample| sample.tick == tick)
                .expect("retained correction sample was checked");
            ReplayJumpArcFold::seed(
                on_ground,
                corrected_sample.processed.jump_initiated,
                corrected_sample.processed.jump_arc_active,
            )
        };
        let mut replayed_samples = Vec::with_capacity(replayed_ticks.len());
        let anchor_input = super::super::encoding::HeldInput::from(
            self.retained
                .sample_history
                .iter()
                .find(|sample| sample.tick == tick)
                .expect("retained correction sample was checked"),
        );
        for output in replayed_ticks {
            let result = output.tick_result;
            let Some(retained) = self
                .retained
                .sample_history
                .iter_mut()
                .find(|sample| sample.tick == result.tick)
            else {
                return Err(PhysicsCorrectionError::NotRetained { tick: result.tick });
            };
            if let Some((_, mode, poses, spinning, sneaking)) =
                baselines.iter().find(|(tick, ..)| *tick == result.tick)
            {
                retained.input.server_mode = Some(*mode);
                retained.input.server_pose_flags = Some(*poses);
                retained.input.server_sneaking = Some(*sneaking);
                retained.input.server_spinning = Some(*spinning);
            }
            // Replay reads the world as it is now, so changed blocks are expected.
            if retained.world_identity.registry != result.world_identity.registry {
                return Err(PhysicsCorrectionError::WorldIdentityMismatch { tick: result.tick });
            }
            retained.world_identity = result.world_identity.clone();
            retained.position = movement_lerp::NetworkHeight::position(
                controller_frames
                    .iter()
                    .find(|frame| frame.tick == result.tick)
                    .and_then(|frame| frame.network_height),
                result.position,
            );
            retained.movement = [
                result.movement.x as f32,
                result.movement.y as f32,
                result.movement.z as f32,
            ];
            retained.velocity = [
                result.velocity.x as f32,
                result.velocity.y as f32,
                result.velocity.z as f32,
            ];
            retained.move_vector = [
                -output.controls.move_vector[0] as f32,
                output.controls.move_vector[1] as f32,
            ];
            retained.horizontal_collision = result.collisions.x || result.collisions.z;
            retained.vertical_collision = result.collisions.y;
            retained.grounded_after_tick = result.on_ground;
            // The replay fed this input verbatim, mirroring the simulator's
            // own per-tick consumption.
            let Some(frame_input) = self.retained.history.input_at(result.tick) else {
                return Err(PhysicsCorrectionError::NotRetained { tick: result.tick });
            };
            if frame_input.immobile || frame_input.mode == sim::MovementMode::Riding {
                jump_fold = ReplayJumpArcFold::seed(true, false, false);
            }
            let (initiated, arc_active) = jump_fold.step(output.jump_initiated, result.on_ground);
            retained.sneaking = frame_input.sneaking;
            retained.sprinting = frame_input.sprinting;
            retained.processed.sneaking = frame_input.sneaking;
            retained.processed.sprinting = frame_input.sprinting;
            retained.processed.mode = frame_input.mode;
            retained.processed.pose_flags = controller_frames
                .iter()
                .find(|frame| frame.tick == result.tick)
                .map(|frame| frame.modes.pose_flags());
            retained.processed.spin_started = frame_input.riptide.is_some()
                && frame_input.mode != sim::MovementMode::Riding
                && !frame_input.spectator;
            retained.processed.spinning = self
                .retained
                .history
                .state_at(result.tick)
                .is_some_and(|state| state.spin_attack_ticks.is_some());
            if let Some(frame) = controller_frames
                .iter()
                .find(|frame| frame.tick == result.tick)
            {
                retained.grounded_before_tick = frame.grounded_before_tick;
                retained.jump_repeated = frame.jump_repeated;
                retained.processed.forced_sneak = frame.forced_sneak;
                retained.processed.flight_request = frame.flight_request;
                retained.processed.refused_sprint = frame.refused_sprint;
                retained.processed.ride = frame.intent.ride;
                retained.input.server_sprinting = frame.server_sprinting;
                if let Some(delta) = frame.ride_delta {
                    retained.movement = delta;
                }
            }
            retained.processed.jump_initiated = initiated;
            retained.processed.jump_arc_active = arc_active;
            replayed_samples.push(retained.clone());
        }
        self.jump.processed_jump_arc_active = jump_fold.arc_active();
        // With no tick replayed, no flag word is rebuilt: the live pose and spin
        // stand, as vanilla's current-tick correction moves the actor without
        // touching its flags.
        let keep_live_flags = replay.replayed_ticks == 0
            || self
                .posture
                .sync_pending
                .iter()
                .any(|write| matches!(write, posture::ServerWrite::Replacement(..)));
        if keep_live_flags {
            modes = live_modes;
            if let (Some(state), Some((spin, swim_pose))) = (self.state.as_mut(), live_flag_state) {
                state.spin_attack_ticks = spin;
                state.swim_pose_active = swim_pose;
            }
        }
        // Vanilla copies every client-owned flag of the replayed word back to
        // the live actor, so the replayed pose, spin and item use stand. The
        // spin and glide counters and the swim blend live in their own
        // components, which copy-back leaves live; a spin the live state
        // lacked counts from zero, and one copy-back clears keeps its counter
        // until a tick processes the clear.
        if let Some(state) = self.state.as_mut() {
            if state.spin_attack_ticks.is_none()
                && let Some(ticks) = live_spin
            {
                self.posture
                    .server_flags
                    .save_cleared_spin(state.tick, ticks);
            }
            state.spin_attack_ticks = state.spin_attack_ticks.map(|_| live_spin.unwrap_or(0));
            if let Some(amount) = live_swim_amount {
                state.swim_amount = amount;
            }
        }
        modes.set_glide_counter(self.modes.fall_fly_ticks());
        if !keep_live_flags {
            posture::replay_actor_modes(&self.posture.sync_pending, &mut modes);
        }
        self.modes = modes;
        self.settle_rewound_sprint(prior_sprinting);
        if !keep_live_flags && let Some(using) = replayed_using {
            self.adopt_replayed_using_item(using);
        }
        // Vanilla's replay ticks the eye offset only on its temporary replay
        // entity and copy-back leaves the live one, so the live eye blend
        // stands; retained frames keep their replayed eye.
        self.last_environment = controller_frames
            .back()
            .map_or(anchor_controller.environment, |frame| frame.environment);
        self.posture.live_climber = if replay.replayed_ticks == 0 {
            prior_climber
        } else {
            controller_frames.back().and_then(|frame| frame.climber)
        };
        self.retained.controller_history = controller_frames;
        self.easing.movement_lerp = unstarted.or(movement_lerp);
        self.replayed_speed = Some(movement_speed);
        self.easing.network_height = network_height;
        // Without replayed ticks, no producer superseded the live size or its owner.
        if !keep_live_flags {
            sync_state.replay_pending(&mut self.posture.sync_pending);
            self.posture.sync_state = sync_state;
        }
        self.posture.live_climber = self
            .posture
            .pending_climber
            .apply_flags(self.posture.live_climber);
        if let Some(state) = self.state.as_mut() {
            self.posture.pending_climber.apply(state);
        }
        let (corrected_world_identity, corrected_sample) = {
            let corrected_sample = self
                .retained
                .sample_history
                .iter_mut()
                .find(|sample| sample.tick == tick)
                .expect("retained correction sample was checked");
            if let Some(position) = corrected_network_position {
                corrected_sample.position = position;
                corrected_sample.velocity = corrected_velocity;
                corrected_sample.grounded_after_tick = on_ground;
                corrected_sample.horizontal_collision =
                    corrected_collisions.x || corrected_collisions.z;
                corrected_sample.vertical_collision = corrected_collisions.y;
            }
            (
                corrected_sample.world_identity.clone(),
                corrected_sample.clone(),
            )
        };

        self.refresh_motion_ticks();
        if let Some(state) = self.state.as_mut()
            && let Some(motion) = self
                .server_motions
                .iter()
                .rfind(|motion| motion.tick == state.tick.saturating_add(1))
        {
            state.velocity = motion.velocity;
        }
        if let (Some(position), Some(state)) =
            (self.corrections.actor_position_pending, self.state.as_mut())
        {
            position.apply(state);
            self.easing.network_height = Some(position.height);
        }
        if let (Some(on_ground), Some(state)) =
            (self.corrections.server_ground_pending, self.state.as_mut())
        {
            state.on_ground = on_ground;
        }
        let state = self
            .state
            .as_ref()
            .expect("successful replay retains local state");
        let final_tick = state.tick;
        let final_position =
            movement_lerp::NetworkHeight::position(self.easing.network_height, state.position);
        self.view.previous_position = if final_tick == tick {
            feet
        } else {
            self.retained
                .history
                .state_at(final_tick.saturating_sub(1))
                .map_or(feet, |previous| previous.position)
        };
        if let Some(prior_position) = prior_position {
            self.view.visual_correction.correct(
                prior_position - state.position,
                prior_previous_position - self.view.previous_position,
                state.velocity,
            );
        }
        self.retained.last_world_identity = replayed_samples
            .last()
            .map(|sample| sample.world_identity.clone())
            .or(Some(corrected_world_identity));
        self.retained.rewind_pending = None;
        Ok(PhysicsCorrectionPlan {
            outcome: PhysicsCorrectionOutcome::Replayed {
                corrected_tick: replay.corrected_tick,
                replayed_ticks: replay.replayed_ticks,
            },
            corrected_tick: tick,
            final_tick,
            final_position,
            anchor_input,
            corrected_sample: Some(corrected_sample),
            replayed_samples,
        })
    }
}

fn collision_identity_is_current(
    world: &impl CollisionWorld,
    corrected_feet: Vec3,
    expected: &WorldCollisionIdentity,
) -> Result<bool, sim::WorldQueryError> {
    let y = checked_block_coordinate(corrected_feet.y)?;
    let mut current: Option<WorldCollisionIdentity> = None;
    if expected.chunks.is_empty() {
        let block = [
            checked_block_coordinate(corrected_feet.x)?,
            y,
            checked_block_coordinate(corrected_feet.z)?,
        ];
        current = Some(world.block_physics(block)?.identity);
    } else {
        for revision in &expected.chunks {
            let Some(x) = revision.chunk.x.checked_mul(16) else {
                return Err(sim::WorldQueryError::CoordinateOutOfRange);
            };
            let Some(z) = revision.chunk.z.checked_mul(16) else {
                return Err(sim::WorldQueryError::CoordinateOutOfRange);
            };
            let identity = world.block_physics([x, y, z])?.identity;
            current = Some(match current {
                None => identity,
                Some(previous) => previous.merge(&identity)?,
            });
        }
    }
    Ok(current.as_ref() == Some(expected))
}

fn checked_block_coordinate(value: f64) -> Result<i32, sim::WorldQueryError> {
    let value = value.floor();
    if value < f64::from(i32::MIN) || value > f64::from(i32::MAX) {
        return Err(sim::WorldQueryError::CoordinateOutOfRange);
    }
    Ok(value as i32)
}

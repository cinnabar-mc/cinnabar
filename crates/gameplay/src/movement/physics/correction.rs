//! Correction rewind and replay for the local physics controller.

use super::*;

/// Saves only frames that may be rewritten. Replay never inserts or evicts a tick.
fn suffix_rollback<T: Clone, F: Fn(&T) -> u64>(
    frames: &VecDeque<T>,
    tick: u64,
    tick_of: F,
) -> impl FnOnce(&mut VecDeque<T>) + use<T, F> {
    let start = sim::retained_tick_index(frames, tick, &tick_of)
        .unwrap_or_else(|| frames.partition_point(|frame| tick_of(frame) < tick));
    let suffix: Vec<_> = frames.range(start..).cloned().collect();
    move |frames| {
        debug_assert_eq!(frames.len(), start + suffix.len());
        frames.truncate(start);
        frames.extend(suffix);
    }
}

impl LocalPhysicsController {
    /// Restores a failed replay before fallback or retry, including any preparatory rewind.
    pub(in crate::movement) fn replay_rollback(
        &self,
        tick: u64,
        release: Option<u64>,
    ) -> impl FnOnce(&mut Self) + use<> {
        let deferred = self.corrections.deferred_corrections.replay_rollback(tick);
        let tick = self.rewind_before(tick).unwrap_or(tick);
        let start = release.map_or(tick, |release| tick.min(release));
        let history = self.retained.history.replay_rollback(start);
        let samples = suffix_rollback(&self.retained.sample_history, start, |sample| sample.tick);
        let controllers =
            suffix_rollback(&self.retained.controller_history, start, |frame| frame.tick);
        let identity = self.retained.last_world_identity.clone();
        let pending = self.retained.rewind_pending;
        let state = self.state.clone();
        let view = self.view.clone();
        let jump = self.jump.processed_jump_arc_active;
        let posture = self.posture.clone();
        let motion = self.motion.clone();
        let easing = self.easing.clone();
        let speed = self.replayed_speed;
        let riptide = self.riptide_pending;
        let modes = self.modes;
        let environment = self.last_environment;
        let held = self.held_controls.clone();
        let sync = self.prediction_sync.clone();
        move |physics| {
            history(&mut physics.retained.history);
            samples(&mut physics.retained.sample_history);
            controllers(&mut physics.retained.controller_history);
            physics.retained.last_world_identity = identity;
            physics.retained.rewind_pending = pending;
            physics.state = state;
            physics.view = view;
            physics.jump.processed_jump_arc_active = jump;
            physics.posture = posture;
            physics.motion = motion;
            deferred(&mut physics.corrections.deferred_corrections);
            physics.easing = easing;
            physics.replayed_speed = speed;
            physics.riptide_pending = riptide;
            physics.modes = modes;
            physics.last_environment = environment;
            physics.held_controls = held;
            physics.prediction_sync = sync;
        }
    }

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
        let retained_sample = self
            .sample_at(tick)
            .ok_or(PhysicsCorrectionError::NotRetained { tick })?;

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
        let server_confirmed_prediction = confirmation.is_some_and(|confirmation| {
            confirmation.position == network_position
                && retained_sample.position == network_position
                && confirmation.world_identity == retained_sample.world_identity
                && self
                    .retained
                    .history
                    .world_at(tick)
                    .map_or_else(
                        || collision_identity_is_current(world, feet, &confirmation.world_identity),
                        |snapshot| {
                            collision_identity_is_current(
                                snapshot,
                                feet,
                                &confirmation.world_identity,
                            )
                        },
                    )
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
        if tick > current_tick || self.sample_at(tick).is_none() {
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
        corrected: PlayerState,
        corrected_network_position: Option<[f32; 3]>,
        world: &impl CollisionWorld,
    ) -> Result<PhysicsCorrectionPlan, PhysicsCorrectionError> {
        // Vanilla marks the actor corrected whenever it rewinds retained frames,
        // whatever caused the rewind; snaps never schedule a sync.
        self.prediction_sync.arm();
        let prior_state = self.state.clone();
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
        let mut movement_lerp = self.easing.movement_lerp;
        let controllers = &self.retained.controller_history;
        let anchor_index = sim::retained_tick_index(controllers, tick, |frame| frame.tick)
            .ok_or(PhysicsCorrectionError::NotRetained { tick })?;
        let anchor_controller = &controllers[anchor_index];
        let samples = &mut self.retained.sample_history;
        let sample_index = sim::retained_tick_index(samples, tick, |sample| sample.tick)
            .ok_or(PhysicsCorrectionError::NotRetained { tick })?;
        // Preparation can consume pending flags before a later terrain query fails.
        let mut controller_frames: Vec<_> =
            controllers.range(anchor_index + 1..).cloned().collect();
        let count = controller_frames.len();
        // Only the suffix participates. Check alignment before advancing the three histories together.
        if samples.len() - sample_index - 1 != count
            || self.retained.history.newest_tick() != tick.checked_add(count as u64)
            || self.retained.history.len() != controllers.len()
            || controller_frames
                .iter()
                .zip(samples.range(sample_index + 1..))
                .enumerate()
                .any(|(i, (frame, sample))| {
                    frame.tick != sample.tick || Some(frame.tick) != tick.checked_add(i as u64 + 1)
                })
        {
            return Err(PhysicsCorrectionError::ReplayFailed);
        }
        let mut next = 0;
        let mut modes = anchor_controller.modes;
        let mut movement_speed = anchor_controller.speed;
        let mut eye = anchor_controller.eye_offset;
        let mut sync_state = anchor_controller.sync_state;
        let deferred = &self.corrections.deferred_corrections;
        let mut deferred_cursor = 0;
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
        let mut baselines = Vec::with_capacity(count);
        // The item-use bit the last replayed word carries.
        let mut replayed_using: Option<bool> = None;
        let mut travel_still_skipped = false;
        let boosts = &self.boosts;
        let pending_climber = &self.posture.pending_climber;
        let mut effective_climber = anchor_controller.climber;
        let mut environment = anchor_controller.environment;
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
                self.server_motions.make_contiguous(),
                |state, input, world, previous| {
                    if let Some(previous) = previous {
                        let frame = &mut controller_frames[next - 1];
                        debug_assert_eq!(frame.tick, previous.tick_result.tick);
                        network_height =
                            network_height.filter(|height| height.matches(state.position.y));
                        frame.network_height = network_height;
                        frame.finish_environment(
                            previous.tick_result.environment,
                            environment,
                            effective_climber,
                        );
                        environment = frame.environment;
                        effective_climber = frame.climber;
                        frame.finish_eye(&mut eye, state);
                        sync_state.complete_tick(frame, state);
                        frame.sync_state = sync_state;
                    }
                    // Vanilla restores the starting frame's eye from its snapshot and
                    // refreshes later frames' from the replayed state.
                    let frame = &mut controller_frames[next];
                    next += 1;
                    let next_tick = frame.tick;
                    debug_assert_eq!(Some(next_tick), state.tick.checked_add(1));
                    if frame.tick == tick + 1 {
                        eye = frame.entry_eye;
                    } else {
                        frame.entry_eye = eye;
                    }
                    input.liquid_attach_height = Some(f64::from(eye.height(1.0)));
                    deferred.apply_before(state, &mut deferred_cursor);
                    boosts.apply(next_tick, &mut input.effects);
                    let replacement = frame
                        .sync_server
                        .iter()
                        .any(|write| matches!(write, posture::ServerWrite::Replacement(..)));
                    let restore = frame.tick == tick + 1 || replacement;
                    if !restore && let Some(using) = replayed_using {
                        frame.flags.pose_entry = frame.flags.pose_entry.with_using_item(using);
                    }
                    frame.flags.replay(
                        &mut modes,
                        state,
                        restore,
                        pending_climber.for_replay(next_tick),
                        &mut effective_climber,
                    );
                    replayed_using = Some(frame.flags.pose_word().using_item());
                    // Accepted pose changes resize before local producers can end them.
                    // Replay them with dimensions in their original arrival order.
                    sync_state.replay_server(&frame.sync_server);
                    // A tick without terrain reports its held controls against no baseline.
                    let baseline = (!input.terrain_wait).then(|| {
                        let mut entry_modes = modes;
                        posture::replay_actor_modes(&frame.sync_server, &mut entry_modes);
                        (
                            modes.mode(),
                            modes.pose_flags(),
                            state.spin_attack_ticks.is_some(),
                            entry_modes.sneaking(),
                        )
                    });
                    baselines.push((baseline, input.immobile != frame.input.immobile));
                    // The frame a rewind starts from keeps its captured travel suppression, and
                    // ticks without terrain pass theirs on to the first one that has it.
                    if frame.tick != tick + 1 {
                        frame.input.skip_travel = travel_still_skipped;
                    }
                    frame.prepare_speed(&mut movement_speed, modes.sprinting());
                    frame.network_height = network_height;
                    frame.prepare(
                        &mut modes,
                        environment,
                        state,
                        input,
                        &mut movement_lerp,
                        world,
                    )?;
                    travel_still_skipped = input.skip_travel && input.terrain_wait;
                    frame.finish_speed(&mut movement_speed, input);
                    network_height = frame.network_height;
                    Ok(())
                },
            )
            .map_err(|_| PhysicsCorrectionError::ReplayFailed)?;

        if let (Some(state), Some(previous)) = (self.state.as_mut(), prior_state.as_ref()) {
            state.keep_fall_distance(previous);
            if replay.replayed_ticks == 0 {
                state.keep_climber_contact(previous);
                state.keep_depenetration(previous);
                state.keep_stuck_contact(previous);
            }
        }

        self.corrections.deferred_corrections.mark_replayed();

        if replayed_ticks.len() != count || replay.replayed_ticks != count {
            return Err(PhysicsCorrectionError::ReplayFailed);
        }
        if let Some(last) = replayed_ticks.last() {
            let frame = &mut controller_frames[next - 1];
            debug_assert_eq!(frame.tick, last.tick_result.tick);
            let state = self
                .state
                .as_ref()
                .expect("successful replay retains state");
            network_height = network_height.filter(|height| height.matches(state.position.y));
            frame.network_height = network_height;
            frame.finish_environment(last.tick_result.environment, environment, effective_climber);
            frame.finish_eye(&mut eye, state);
            sync_state.complete_tick(frame, state);
            frame.sync_state = sync_state;
        }
        // Replay supplies actual jump initiations; grounded correction anchors close the old arc.
        let anchor = &samples[sample_index];
        let mut jump_fold = ReplayJumpArcFold::seed(
            on_ground,
            anchor.processed.jump_initiated,
            anchor.processed.jump_arc_active,
        );
        let mut replayed_samples = Vec::with_capacity(count);
        let anchor_input = super::super::encoding::HeldInput::from(anchor);
        for (offset, (output, (baseline, immobility_edit))) in
            replayed_ticks.into_iter().zip(baselines).enumerate()
        {
            let result = output.tick_result;
            let retained = &mut samples[sample_index + 1 + offset];
            let frame = &controller_frames[offset];
            if retained.tick != result.tick {
                return Err(PhysicsCorrectionError::NotRetained { tick: result.tick });
            }
            if let Some((mode, poses, spinning, sneaking)) = baseline {
                retained.input.server_mode = Some(mode);
                retained.input.server_pose_flags = Some(poses);
                retained.input.server_sneaking = Some(sneaking);
                retained.input.server_spinning = Some(spinning);
            }
            if self.retained.history.world_at(result.tick).is_none()
                && retained.world_identity != result.world_identity
                && (!immobility_edit
                    || retained.world_identity.registry != result.world_identity.registry)
            {
                return Err(PhysicsCorrectionError::WorldIdentityMismatch { tick: result.tick });
            }
            retained.world_identity = result.world_identity.clone();
            retained.position =
                movement_lerp::NetworkHeight::position(frame.network_height, result.position);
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
            retained.sprinting = frame_input.sprinting;
            retained.processed.sprinting = frame_input.sprinting;
            // A tick without terrain still reports the other controls and the pose it held live,
            // whatever the server has set since.
            if !frame_input.terrain_wait {
                retained.sneaking = frame_input.sneaking;
                retained.processed.sneaking = frame_input.sneaking;
                retained.processed.mode = frame_input.mode;
                retained.processed.pose_flags = Some(frame.modes.pose_flags());
                retained.processed.spin_started = frame_input.riptide.is_some()
                    && frame_input.mode != sim::MovementMode::Riding
                    && !frame_input.spectator;
                retained.processed.spinning = self
                    .retained
                    .history
                    .state_at(result.tick)
                    .is_some_and(|state| state.spin_attack_ticks.is_some());
                retained.input.server_sprinting = frame.server_sprinting;
            }
            retained.grounded_before_tick = frame.grounded_before_tick;
            retained.jump_repeated = frame.jump_repeated;
            retained.processed.forced_sneak = frame.forced_sneak;
            retained.processed.flight_request = frame.flight_request;
            retained.processed.refused_sprint = frame.refused_sprint;
            retained.processed.ride = frame.intent.ride;
            if let Some(delta) = frame.ride_delta {
                retained.movement = delta;
            }
            retained.processed.jump_initiated = initiated;
            retained.processed.jump_arc_active = arc_active;
            replayed_samples.push(retained.clone());
        }
        self.retained.controller_history.truncate(anchor_index + 1);
        self.retained.controller_history.extend(controller_frames);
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
        if replay.replayed_ticks != 0 {
            self.hold_sprinting(self.modes.sprinting());
        }
        if !keep_live_flags && let Some(using) = replayed_using {
            self.adopt_replayed_using_item(using);
        }
        // Vanilla's replay ticks the eye offset only on its temporary replay
        // entity and copy-back leaves the live one, so the live eye blend
        // stands; retained frames keep their replayed eye.
        let last = self
            .retained
            .controller_history
            .back()
            .expect("retained anchor");
        self.last_environment = last.environment;
        self.posture.live_climber = if replay.replayed_ticks == 0 {
            prior_climber
        } else {
            last.climber
        };
        self.posture
            .pending_climber
            .complete_replay(tick, last.tick);
        self.easing.movement_lerp = movement_lerp;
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
            let corrected_sample = &mut self.retained.sample_history[sample_index];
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::movement::{
        MovementSource, MovementTicker, PhysicsAuthorityFault, integration_tests::VersionedFloor,
        reconcile_timeline_rewind,
    };

    /// Leaves the last four ticks on the unsent queue.
    fn predict(
        ticks: u64,
        motion: Option<(u64, [f32; 3])>,
    ) -> (LocalPhysicsController, MovementTicker) {
        let mut physics = LocalPhysicsController::default();
        physics.set_rewind_history_size(i32::from(MAX_REWIND_HISTORY_SIZE));
        physics.reanchor_network_position([0.0, 2.620_01, 0.0], 0, true);
        let mut ticker = MovementTicker::default();
        for tick in 1..=ticks {
            let input = MovementInput {
                strafe: if tick % 20 < 10 { 0.5 } else { -0.5 },
                ..Default::default()
            };
            let frame = physics.advance(simulation_clock::TICK_DURATION, input, &VersionedFloor(1));
            assert_eq!(frame.completed_ticks, 1, "{:?}", frame.blocked);
            if let Some((stamp, velocity)) = motion
                && stamp == tick
            {
                assert_eq!(physics.queue_server_motion(velocity, stamp), None);
            }
            if tick == ticks - 4 {
                ticker.reset(1, tick, frame.samples[0].position);
                ticker.set_source(MovementSource::Physics);
            } else if tick > ticks - 4 {
                ticker
                    .enqueue_completed_physics(frame.samples[0].clone())
                    .unwrap();
            }
        }
        (physics, ticker)
    }

    #[test]
    fn full_window_replay_matches_on_time_states_and_unsent_packet_bytes() {
        let ticks = u64::from(MAX_REWIND_HISTORY_SIZE) + 7;
        let (mut late, mut ticker) = predict(ticks, None);
        let anchor = late.retained.history.oldest_tick().unwrap();
        let motion = [0.45, 0.0, -0.35];
        let (expected, on_time) = predict(ticks, Some((anchor, motion)));
        assert_eq!(late.queue_server_motion(motion, anchor), Some(anchor));
        let outcome =
            reconcile_timeline_rewind(&mut ticker, &mut late, anchor, &VersionedFloor(1)).unwrap();
        assert_eq!(
            outcome,
            PhysicsCorrectionOutcome::Replayed {
                corrected_tick: anchor,
                replayed_ticks: usize::from(MAX_REWIND_HISTORY_SIZE) - 1,
            }
        );
        for tick in anchor..=ticks {
            assert_eq!(
                late.retained_state(tick),
                expected.retained_state(tick),
                "tick {tick}"
            );
        }
        assert_eq!(late.state(), expected.state());
        let packets = |ticker: &MovementTicker| {
            ticker
                .pending_snapshots()
                .into_iter()
                .map(|snapshot| {
                    protocol::encode(&protocol::player_auth_input(snapshot).unwrap()).unwrap()
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(ticker.pending_count(), 4);
        assert_eq!(packets(&ticker), packets(&on_time));
    }

    #[test]
    fn queue_rejection_restores_the_suffix_and_leaves_the_edit_due() {
        let (mut physics, mut ticker) = predict(12, None);
        let wrong = VersionedFloor(2).registry_identity();
        ticker
            .queues
            .outbox
            .back_mut()
            .unwrap()
            .world_identity
            .registry = wrong;
        let queued = ticker.pending_snapshots();
        let tick = physics.queue_server_motion([0.4, 0.2, 0.0], 9).unwrap();
        let before = physics.clone();
        assert_eq!(
            reconcile_timeline_rewind(&mut ticker, &mut physics, tick, &VersionedFloor(1)),
            Err(PhysicsAuthorityFault::PendingWorldIdentityMismatch { tick: 12 })
        );
        assert_eq!(ticker.pending_snapshots(), queued);
        assert_eq!(physics.state(), before.state());
        assert_eq!(physics.retained.history, before.retained.history);
        assert_eq!(
            physics.retained.sample_history,
            before.retained.sample_history
        );
        for (actual, original) in physics
            .retained
            .controller_history
            .iter()
            .zip(&before.retained.controller_history)
        {
            assert_eq!(actual.position_before_tick, original.position_before_tick);
            assert_eq!(actual.entry_velocity, original.entry_velocity);
            assert_eq!(actual.input, original.input);
        }
        assert_eq!(physics.rewind_before(11), Some(tick));
        ticker
            .queues
            .outbox
            .back_mut()
            .unwrap()
            .world_identity
            .registry = VersionedFloor(1).registry_identity();
        let outcome =
            reconcile_timeline_rewind(&mut ticker, &mut physics, 11, &VersionedFloor(1)).unwrap();
        assert_eq!(
            outcome,
            PhysicsCorrectionOutcome::Replayed {
                corrected_tick: tick,
                replayed_ticks: 3
            }
        );
        assert_ne!(physics.network_position(), before.network_position());
    }
}

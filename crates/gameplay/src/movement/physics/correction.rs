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

/// The controller frame of `tick`.
fn frame_at(frames: &mut VecDeque<ControllerFrame>, tick: u64) -> Option<&mut ControllerFrame> {
    let index = sim::retained_tick_index(frames, tick, |frame| frame.tick)?;
    frames.get_mut(index)
}

impl LocalPhysicsController {
    /// Restores a failed replay before fallback or retry, including any preparatory rewind.
    pub(in crate::movement) fn replay_rollback(
        &self,
        tick: u64,
        release: Option<u64>,
    ) -> impl FnOnce(&mut Self) + use<> {
        // Live inputs and clocks survive rollback. Every new field must choose a lifetime.
        let Self {
            simulator: _,
            retained:
                RetainedTicks {
                    history,
                    last_world_identity,
                    sample_history,
                    controller_history,
                    history_capacity: _,
                },
            state,
            view:
                view @ ViewOffsets {
                    previous_position: _,
                    previous_aim: _,
                    eye_offset: _,
                    visual_correction: _,
                },
            clock:
                FrameClock {
                    accumulated_seconds: _,
                    discard_next_elapsed: _,
                    dropped_tick_count: _,
                },
            skip_travel_pending,
            jump:
                JumpState {
                    previous_jump_held: _,
                    jump_edge_pending: _,
                    jump_pulse_pending: _,
                    jump_pulse_held: _,
                    jump_pulse_scope: _,
                    processed_jump_arc_active,
                },
            input_edges: _,
            knockback_sequence: _,
            replayed_speed,
            posture:
                posture @ PostureState {
                    live_climber: _,
                    pending_climber: _,
                    server_control_flags: _,
                    live_posture: _,
                    server_flags: _,
                    sync_state: _,
                    sync_pending: _,
                },
            motion:
                motion @ MotionLog {
                    motion_ticks: _,
                    motion_anchor: _,
                },
            corrections:
                corrections @ PendingCorrections {
                    actor_position_pending: _,
                    server_ground_pending: _,
                    writes: _,
                },
            easing:
                easing @ MoveEasing {
                    movement_lerp: _,
                    network_height: _,
                    eased_rotation: _,
                    shown_aim: _,
                },
            riptide_pending,
            boosts: _,
            modes,
            last_environment,
            dimension_waiting: _,
            waited_flags: _,
            held_controls,
            prediction_sync,
            vehicle: _,
        } = self;
        let tick = self.edit_before(tick).unwrap_or(tick);
        let start = release.map_or(tick, |release| tick.min(release));
        let history = history.replay_rollback(start);
        let samples = suffix_rollback(sample_history, start, |sample| sample.tick);
        let controllers = suffix_rollback(controller_history, start, |frame| frame.tick);
        let identity = last_world_identity.clone();
        let state = state.clone();
        let view = view.clone();
        let skip_travel = *skip_travel_pending;
        let jump = *processed_jump_arc_active;
        let posture = posture.clone();
        let motion = motion.clone();
        let corrections = corrections.clone();
        let easing = easing.clone();
        let speed = *replayed_speed;
        let riptide = *riptide_pending;
        let modes = *modes;
        let environment = *last_environment;
        let held = held_controls.clone();
        let sync = prediction_sync.clone();
        move |physics| {
            history(&mut physics.retained.history);
            samples(&mut physics.retained.sample_history);
            controllers(&mut physics.retained.controller_history);
            physics.retained.last_world_identity = identity;
            physics.state = state;
            physics.view = view;
            physics.skip_travel_pending = skip_travel;
            physics.jump.processed_jump_arc_active = jump;
            physics.posture = posture;
            physics.motion = motion;
            physics.corrections = corrections;
            physics.easing = easing;
            physics.replayed_speed = speed;
            physics.riptide_pending = riptide;
            physics.modes = modes;
            physics.last_environment = environment;
            physics.held_controls = held;
            physics.prediction_sync = sync;
        }
    }

    /// Whether a teleport still holds the travel of the next tick that has terrain.
    pub(in crate::movement) const fn skips_next_travel_tick(&self) -> bool {
        self.skip_travel_pending
    }

    /// Defers travel suppression until a successful tick can retain it for replay.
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
            let waited_flags = std::mem::take(&mut self.waited_flags);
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
            // The server can still repeat flags from before the snap.
            self.waited_flags = waited_flags;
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
        if !self
            .retained
            .sample_history
            .iter()
            .any(|sample| sample.tick == tick)
        {
            return Err(PhysicsCorrectionError::NotRetained { tick });
        }
        if tick < current_tick {
            self.record_spatial(tick, rewind::SpatialEdit::Correction(anchor), Edit::Rewinds);
            return self.replay(tick, Some(anchor), world);
        }
        self.replay(tick, Some(anchor), world)
    }

    /// Replays every retained tick after `tick`, each from the writes kept with its frame.
    pub(in crate::movement) fn replay_retained_from(
        &mut self,
        tick: u64,
        world: &impl CollisionWorld,
    ) -> Result<PhysicsCorrectionPlan, PhysicsCorrectionError> {
        self.replay(tick, None, world)
    }

    /// Replays the ticks after `tick` and hands the result to the live player.
    ///
    /// The first frame starts from what it recorded and later ones from the replayed player,
    /// which becomes their record. A `correction` also becomes the reported position of `tick`.
    fn replay(
        &mut self,
        tick: u64,
        correction: Option<crate::movement::PhysicsAnchor>,
        world: &impl CollisionWorld,
    ) -> Result<PhysicsCorrectionPlan, PhysicsCorrectionError> {
        let newest = self
            .state
            .as_ref()
            .ok_or(PhysicsCorrectionError::NotRetained { tick })?
            .tick;
        if tick > newest
            || !self
                .retained
                .sample_history
                .iter()
                .any(|sample| sample.tick == tick)
        {
            return Err(PhysicsCorrectionError::NotRetained { tick });
        }
        let prior_state = self.state.clone();
        if tick == newest
            && let (Some(anchor), Some(state)) = (correction, self.state.as_mut())
        {
            // No frame follows the correction, so it moves the live player.
            rewind::SpatialEdit::Correction(anchor).apply(state, &mut self.easing.network_height);
        }
        // Only the frames from `tick` on take part, and a failed replay leaves them untouched.
        let first_frame = self
            .retained
            .controller_history
            .partition_point(|frame| frame.tick < tick);
        let mut controller_frames: VecDeque<_> = self
            .retained
            .controller_history
            .range(first_frame..)
            .cloned()
            .collect();
        let start = controller_frames
            .iter()
            .find(|frame| frame.tick == tick + 1)
            .map(|frame| frame.entry.clone())
            .or_else(|| {
                let frame = controller_frames.iter().find(|frame| frame.tick == tick)?;
                Some(controller_frame::FrameEntry {
                    state: self.state.clone()?,
                    modes: frame.modes,
                    speed: frame.speed,
                    environment: frame.environment,
                    climber: frame.climber,
                    eye: frame.eye_offset,
                    sync: frame.sync_state,
                    network_height: self.easing.network_height,
                })
            })
            .ok_or(PhysicsCorrectionError::NotRetained { tick })?;
        // Vanilla marks the actor corrected whenever it rewinds retained frames,
        // whatever caused the rewind; snaps never schedule a sync.
        self.prediction_sync.arm();
        let prior_climber = self.posture.live_climber;
        let prior_position = prior_state.as_ref().map(|state| state.position);
        let prior_sprinting = self.latest_sneak_sprint().map(|(_, sprinting)| sprinting);
        let prior_previous_position = self.view.previous_position;
        // A target newer than the last tick has not started easing, so no replayed tick meets it.
        let unstarted = self
            .easing
            .movement_lerp
            .filter(movement_lerp::MovementLerp::is_retained);
        let mut movement_lerp = self.easing.movement_lerp.filter(|_| unstarted.is_none());
        let mut modes = start.modes;
        let mut movement_speed = start.speed;
        let mut eye = start.eye;
        let mut sync_state = start.sync;
        // Replay copies the flags back but not the spin counter, which a clear
        // on the current tick has not reset yet, nor the swim blend.
        let live_spin = self.state.as_ref().and_then(|state| {
            state
                .spin_attack_ticks
                .or_else(|| self.posture.server_flags.cleared_spin_on(state.tick))
        });
        let live_swim_amount = self.state.as_ref().map(|state| state.swim_amount);
        let live_request = self.state.as_ref().map(|state| state.requested_movement);
        let live_modes = self.modes;
        let live_flag_state = self
            .state
            .as_ref()
            .map(|state| (state.spin_attack_ticks, state.swim_pose_active));
        // Each replayed tick's action baseline: the pose and spin it starts with.
        let mut baselines = Vec::new();
        // The item-use bit the last replayed word carries.
        let mut replayed_using: Option<bool> = None;
        let mut travel_still_skipped = false;
        let boosts = self.boosts.clone();
        let mut effective_climber = start.climber;
        let mut environment = start.environment;
        let mut network_height = start.network_height;
        let mut look = rewind::ReplayedLook::default();
        let (replay, replayed_ticks) = self
            .retained
            .history
            .rewind_and_replay_prepared(
                self.state
                    .as_mut()
                    .expect("active correction checked for local state"),
                start.state.clone(),
                &self.simulator,
                world,
                &[],
                |state, input, world, previous| {
                    if let Some(previous) = previous {
                        let frame = frame_at(&mut controller_frames, previous.tick_result.tick)
                            .expect("controller and prediction histories retain the same ticks");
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
                    input.liquid_attach_height = Some(f64::from(eye.height(1.0)));
                    let next_tick = state.tick + 1;
                    let frame = frame_at(&mut controller_frames, next_tick)
                        .expect("controller and prediction histories retain the same ticks");
                    if frame.tick != tick + 1 {
                        frame.entry = controller_frame::FrameEntry {
                            state: state.clone(),
                            modes,
                            speed: movement_speed,
                            environment,
                            climber: effective_climber,
                            eye,
                            sync: sync_state,
                            network_height,
                        };
                        frame.snapshot_sprinting = modes.sprinting();
                        frame.entered_by_teleport = false;
                    }
                    let mut writes = frame.spatial.iter().chain(&frame.overtaking);
                    let teleported = writes.any(|write| write.holds_travel());
                    look.enter(input, frame.teleported_view, frame.turn);
                    for write in &frame.spatial {
                        write.apply(state, &mut network_height);
                    }
                    frame.apply_live_writes(state, &mut network_height);
                    for write in &frame.overtaking {
                        write.apply(state, &mut network_height);
                    }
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
                    let height = sync_state.body_height();
                    sync_state.replay_server(&frame.sync_server, frame.tick == tick + 1);
                    if let Some(resized) = sync_state.body_height().filter(|_| height.is_some())
                        && Some(resized) != height
                    {
                        state.resize_body(resized);
                    }
                    // A tick without terrain reports its held controls against no baseline.
                    if !input.terrain_wait {
                        let mut entry_modes = modes;
                        posture::replay_actor_modes(&frame.sync_server, &mut entry_modes);
                        baselines.push((
                            frame.tick,
                            modes.mode(),
                            modes.pose_flags(),
                            state.spin_attack_ticks.is_some(),
                            entry_modes.sneaking(),
                        ));
                    }
                    // Ticks without terrain pass a teleport's skipped travel on to the first one
                    // that has it.
                    frame.input.skip_travel =
                        travel_still_skipped || frame.entered_by_teleport || teleported;
                    frame.prepare_speed(&mut movement_speed, modes.sprinting());
                    frame.network_height = network_height;
                    frame.prepare(
                        &mut modes,
                        environment,
                        state,
                        input,
                        sync_state,
                        &mut movement_speed,
                        &mut movement_lerp,
                        world,
                    )?;
                    travel_still_skipped = input.skip_travel && input.terrain_wait;
                    frame.speed = movement_speed;
                    network_height = frame.network_height;
                    Ok(())
                },
            )
            .map_err(|_| PhysicsCorrectionError::ReplayFailed)?;

        // Each replayed tick used up the teleport it started with, and the live player takes
        // that over.
        self.skip_travel_pending &= replay.replayed_ticks == 0;
        if let (Some(state), Some(previous)) = (self.state.as_mut(), prior_state.as_ref()) {
            state.keep_fall_distance(previous);
            state.keep_stuck_contact(previous);
            state.jump_delay = previous.jump_delay;
            if replay.replayed_ticks == 0 {
                state.keep_climber_contact(previous);
                state.keep_depenetration(previous);
            }
        }

        if replayed_ticks.len() != replay.replayed_ticks {
            return Err(PhysicsCorrectionError::ReplayFailed);
        }
        if let Some(last) = replayed_ticks.last() {
            let frame = frame_at(&mut controller_frames, last.tick_result.tick)
                .expect("controller and prediction histories retain the same ticks");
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
        let mut jump_fold = {
            let corrected_sample = self
                .retained
                .sample_history
                .iter()
                .find(|sample| sample.tick == tick)
                .expect("retained correction sample was checked");
            ReplayJumpArcFold::seed(
                start.state.on_ground,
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
            let samples = &mut self.retained.sample_history;
            let Some(retained) =
                sim::retained_tick_index(samples, result.tick, |sample| sample.tick)
                    .and_then(|index| samples.get_mut(index))
            else {
                return Err(PhysicsCorrectionError::NotRetained { tick: result.tick });
            };
            if let Some((_, mode, poses, spinning, sneaking)) = baselines
                .binary_search_by_key(&result.tick, |(tick, ..)| *tick)
                .ok()
                .map(|index| &baselines[index])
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
                frame_at(&mut controller_frames, result.tick)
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
            let frame = frame_at(&mut controller_frames, result.tick);
            retained.sprinting = frame_input.sprinting;
            retained.processed.sprinting = frame_input.sprinting;
            retained.processed.sprinting_before =
                frame.as_ref().map(|frame| frame.sprinting_before);
            // A tick without terrain still reports the other controls and the pose it held live,
            // whatever the server has set since.
            if !frame_input.terrain_wait {
                retained.jumping = frame_input.jumping;
                retained.sneaking = frame_input.sneaking;
                retained.processed.sneaking = frame_input.sneaking;
                retained.processed.mode = frame_input.mode;
                retained.processed.pose_flags =
                    frame.as_ref().map(|frame| frame.modes.pose_flags());
                retained.processed.spin_started = frame_input.riptide.is_some()
                    && frame_input.mode != sim::MovementMode::Riding
                    && !frame_input.spectator;
                retained.processed.spinning = self
                    .retained
                    .history
                    .state_at(result.tick)
                    .is_some_and(|state| state.spin_attack_ticks.is_some());
                retained.input.server_sprinting =
                    frame.as_ref().and_then(|frame| frame.server_sprinting);
            }
            if let Some(frame) = frame {
                retained.grounded_before_tick = frame.grounded_before_tick;
                retained.jump_repeated = frame.jump_repeated;
                retained.processed.forced_sneak = frame.forced_sneak;
                retained.processed.flight_request = frame.flight_request;
                retained.processed.refused_sprint = frame.refused_sprint;
                retained.processed.refused_glide = frame.refused_glide;
                retained.processed.ride = frame.intent.ride;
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
            // Copy-back also leaves the movement request a blocked sprint is measured
            // against, so the first tick after a replay still judges the live one.
            if let Some(request) = live_request {
                state.requested_movement = request;
            }
        }
        modes.set_glide_counter(self.modes.fall_fly_ticks());
        modes.keep_sprint_origin(&self.modes);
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
        self.last_environment = controller_frames
            .back()
            .map_or(start.environment, |frame| frame.environment);
        self.posture.live_climber = if replay.replayed_ticks == 0 {
            prior_climber
        } else {
            controller_frames.back().and_then(|frame| frame.climber)
        };
        self.retained.controller_history.truncate(first_frame);
        self.retained.controller_history.extend(controller_frames);
        self.easing.movement_lerp = unstarted.or(movement_lerp);
        // Replayed steps count down the turn too, and can end it before it lands.
        self.easing.settle_aims();
        self.replayed_speed = Some(movement_speed);
        self.easing.network_height = network_height;
        // Without replayed ticks, no producer superseded the live size or its owner.
        if !keep_live_flags {
            let replayed = sync_state.body_height();
            sync_state.replay_pending(&mut self.posture.sync_pending);
            self.posture.sync_state = sync_state;
            if let (Some(state), Some(height)) = (self.state.as_mut(), sync_state.body_height())
                && Some(height) != replayed
            {
                state.resize_body(height);
            }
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
            if let Some(anchor) = correction {
                corrected_sample.position = anchor.network_position;
                corrected_sample.grounded_after_tick = anchor.on_ground;
                if let Some(velocity) = anchor.velocity {
                    corrected_sample.velocity = velocity;
                }
            }
            (
                corrected_sample.world_identity.clone(),
                corrected_sample.clone(),
            )
        };

        self.refresh_motion_ticks();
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
            start.state.position
        } else {
            self.retained
                .history
                .state_at(final_tick.saturating_sub(1))
                .map_or(start.state.position, |previous| previous.position)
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
        self.finish_rewind();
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

#[cfg(test)]
mod tests;

//! Fixed-tick advancement and completed movement samples.

use super::*;
use semantic_input::KeyboardLook;

impl LocalPhysicsController {
    /// Advances fixed ticks with their controls, effects and completed samples.
    pub fn advance_with_context_and_effects(
        &mut self,
        elapsed: Duration,
        input: MovementInput,
        context: PhysicsSampleContext,
        world: &impl CollisionWorld,
        effects: &mut impl MovementEffectSource,
    ) -> LocalPhysicsFrame {
        self.advance_with_speed_updates(elapsed, input, context, &[], world, effects, &mut None)
    }

    /// Records accepted speed operations on the first successful tick of this frame.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::movement) fn advance_with_speed_updates(
        &mut self,
        elapsed: Duration,
        mut input: MovementInput,
        mut context: PhysicsSampleContext,
        updates: &[super::super::speed_authority::MovementSpeedUpdate],
        world: &impl CollisionWorld,
        effects: &mut impl MovementEffectSource,
        camera: &mut Option<&mut dyn KeyboardCamera>,
    ) -> LocalPhysicsFrame {
        self.filter_input_requests(&mut input, &mut context);
        self.dimension_waiting = false;
        let Some(state) = self.state.as_mut() else {
            return LocalPhysicsFrame::default();
        };
        self.input_edges.observe(context.input);
        if context.input.jump.pressed || (input.jumping && !self.jump.previous_jump_held) {
            self.jump.jump_edge_pending = true;
        }
        // Vanilla reads the jump button's current state each tick, so a press released before
        // the next tick runs neither jumps nor deploys an elytra, and that tick sends no
        // `Jumping`. Only a press still held when the tick runs keeps its edge.
        self.jump.jump_edge_pending &= input.jumping;
        self.jump.previous_jump_held = input.jumping;
        input.jump_pressed = self.jump.jump_edge_pending;

        let mut frame = fixed_ticks::frame(
            elapsed,
            &mut self.clock.accumulated_seconds,
            &mut self.clock.discard_next_elapsed,
        );
        let allowed = frame
            .due_ticks
            .min(MAX_LOCAL_PHYSICS_TICKS_PER_FRAME as u64) as usize;

        // Aim settlement and history capacity also apply between ticks. Speed updates,
        // travel inputs and controller history are consumed only by the first due tick.
        let view_aim = [input.yaw_degrees as f32, context.pitch];
        let mut rotation = self.easing.tick_aim(view_aim);
        // One tick more than writes can name: a rewind to the oldest frame starts from it.
        let retained_ticks = self
            .corrections
            .writes
            .addressable_ticks(self.retained.history_capacity)
            + 1;
        self.retained.history.set_capacity(retained_ticks);
        if allowed == 0 {
            return frame;
        }

        let physical_jump_held = input.jumping;
        let sprint_request = input.sprinting;
        let requested_movement_speed = input.movement_speed;
        let mut movement_speed = self
            .retained
            .controller_history
            .back()
            .map_or(Default::default(), |frame| frame.speed);
        let mut speed_updates: Vec<_> = context
            .movement_speed_attribute
            .map(super::super::speed_authority::MovementSpeedUpdate::Attribute)
            .into_iter()
            .chain(updates.iter().copied())
            .collect();
        for update in &speed_updates {
            update.apply(&mut movement_speed);
        }
        movement_speed.adopt_server_sprinting(Some(self.modes.sprinting()));
        let sneak_request = input.sneaking;
        input.descent_request = Some(input_requests::descent_request(
            context.input_mode,
            sneak_request,
            context.input.sneak_toggle_down,
        ));
        input.pitch_degrees = f64::from(context.pitch);
        input.fly_speed = context.mode_intent.fly_speed;
        input.vertical_fly_speed = context.mode_intent.vertical_fly_speed;
        input.creative_flight = context.mode_intent.creative_flight;
        input.spectator = context.mode_intent.spectator;
        input.no_clip = context.mode_intent.no_clip;
        input.depth_strider = context.mode_intent.depth_strider;
        input.soul_speed = context.mode_intent.soul_speed;
        input.swift_sneak = context.mode_intent.swift_sneak;
        input.sneak_profile = self.modes.sneak_profile();
        input.can_stand_on_snow = context.mode_intent.can_stand_on_snow;
        let item_use_modifier = input.item_use_movement_modifier;
        let mut rotation_changed = rotation != view_aim;
        for tick_index in 0..allowed {
            world.begin_tick(state.tick.saturating_add(1));
            // The frame repeats the size and flag writes accepted since the previous tick, so it
            // starts from what that tick left.
            let completed_sync = self
                .retained
                .controller_history
                .back()
                .filter(|frame| frame.tick == state.tick)
                .map_or(self.posture.sync_state, |frame| frame.sync_state);
            let entry = controller_frame::FrameEntry {
                state: state.clone(),
                modes: self.modes,
                speed: movement_speed,
                environment: self.last_environment,
                climber: self.posture.live_climber,
                eye: self.view.eye_offset,
                sync: completed_sync,
                network_height: self.easing.network_height,
            };
            // A vent boosts the bodies in its plume before they move.
            if state.in_geyser_plume(&input, world) {
                self.boosts.predict_geyser(state.tick + 1);
                if let Some(oldest) = self.retained.history.oldest_tick() {
                    self.boosts.forget_before(oldest + 1);
                }
            }
            let fall_distance_override = self
                .retained
                .history
                .state_at(state.tick)
                .filter(|captured| captured.fall_distance() != state.fall_distance())
                .map(|_| state.fall_distance());
            let mut context = context.for_tick(tick_index);
            let touch_descend_held = context
                .input
                .touch_descend_held
                .filter(|_| context.input_mode == PlayerInputMode::Touch)
                .map(|_| context.input.touch_descend_down());
            input.item_use_movement_modifier = context
                .release_use_modifier
                .filter(|(through_tick, _)| state.tick < *through_tick)
                .map(|(_, modifier)| item_use_factor(modifier))
                .or(item_use_modifier);
            // Even an item that speeds up movement blocks new sprints.
            if let Some(factor) = input.item_use_movement_modifier {
                context.mode_intent.sprint_start_blocked = factor != 1.0;
            }
            input.riptide = self
                .riptide_pending
                .filter(|request| state.tick >= request.after_tick)
                .map(|request| request.launch);
            input.skip_travel = self.skip_travel_pending;
            let mut tick_input = self.input_edges.sample(context.input);
            let mut flags = flag_frame::FrameFlags::capture(
                &mut self.posture.server_flags,
                &self.modes,
                state,
                &mut tick_input,
                self.posture.live_climber,
            );
            // Bedrock auto-jump semantics treat a held jump as a fresh request
            // once the player is grounded again. Keep the edge of a press made in
            // an earlier render frame and still held, but never inject the
            // repeated edge while airborne or during the jump-delay window.
            input.jumping = physical_jump_held || self.jump.jump_pulse_pending;
            // A Normal-mode MovePlayer ease steps before travel; rendering eases from the
            // position this tick started at.
            let movement_lerp = self.easing.movement_lerp;
            let entry_aim = sim::upright_aim(rotation);
            let look = context.keyboard_look;
            let preview_orbit = |eased| match look {
                KeyboardLook::Idle => None,
                _ => camera
                    .as_deref()
                    .and_then(|camera| camera.preview_turn(look, eased)),
            };
            let eased = movement_lerp.and_then(|lerp| lerp.step_rotation(rotation));
            let mut rig_aim = preview_orbit(eased);
            let mut tick_rotation = rig_aim
                .or_else(|| keyboard_aim(eased.unwrap_or(rotation), look))
                .or(eased);
            if rotation_changed {
                turn(&mut input, &mut context, rotation);
            }
            let unturned = (input.yaw_degrees, input.pitch_degrees, context);
            if let Some(eased) = tick_rotation {
                turn(&mut input, &mut context, eased);
            }
            let previous_height = self.easing.network_height;
            let mut lerp_entry = movement_lerp.map(|lerp| {
                let entry = (state.position, state.velocity);
                self.easing.movement_lerp = lerp.step(state, &mut self.easing.network_height);
                entry
            });
            input.eased = self.easing.movement_lerp.is_some();
            input.eased_from = movement_lerp
                .filter(movement_lerp::MovementLerp::moves)
                .and(lerp_entry.map(|(position, _)| position));
            let grounded_before_tick = state.on_ground;
            let mut jump_repeated = !input.immobile
                && input.jumping
                && grounded_before_tick
                && state.jump_delay == 0
                && !self.jump.jump_edge_pending;
            input.jump_pressed =
                self.jump.jump_edge_pending || self.jump.jump_pulse_pending || jump_repeated;
            input.effects = effects.snapshot();
            self.boosts.apply(state.tick + 1, &mut input.effects);
            input.sprinting = sprint_request;
            input.movement_speed = requested_movement_speed;
            input.liquid_contact_height =
                Some(self.posture.sync_state.body_height().unwrap_or_else(|| {
                    self.modes
                        .spin_aware_contact_height(state.spin_attack_ticks.is_some())
                }));
            input.liquid_flow_enabled = Some(self.modes.mode() != sim::MovementMode::Flying);
            let mut forced_sneak = false;
            let mut can_auto_jump = false;
            let mut start_sprinting = false;
            let mut refused_sprint = false;
            let mut refused_glide = false;
            let mut flight_request = None;
            let mut before_flight_action = None;
            let mut mode_error = None;
            let previous_modes = self.modes;
            let previous_speed = movement_speed;
            let mut live_input = None;
            input.pose_speed_factor = Some(self.modes.pose_speed_factor(sneak_request, || {
                starts_in_water(world, state, &input, self.last_environment.in_water)
            }));
            let [move_sideways, move_forward] = input
                .processed_controls()
                .move_vector
                .map(|axis| axis as f32);
            input.struck_mobs = state
                .spin_reach(&input)
                .map_or(0, |reach| world.mobs_within(reach));
            let observed = ModeObservation {
                feet: state.position,
                on_ground: state.on_ground,
                in_water: self.last_environment.in_water,
                sprinting: sprint_request,
                sprint_blinded: input.effects.blindness,
                sprint_down: context.input.sprint_down,
                input_mode: context.input_mode,
                requested_movement: state.requested_movement,
                move_sideways,
                move_forward,
                sneaking: sneak_request,
                pitch: context.pitch,
                yaw: input.yaw_degrees as f32,
                liquid_attach_height: self.view.eye_offset.height(0.0),
                liquid_contact_height: input.liquid_contact_height,
                jump_edge: self.jump.jump_edge_pending,
                jump_down: context.input.jump_down() || self.jump.jump_pulse_pending,
                touch_descend_down: context.input.touch_descend_down(),
                spinning: state.spins_through(&input),
            };
            match self.modes.select(context.mode_intent, observed, world) {
                Ok(choice) => {
                    input.mode = choice.mode;
                    input.travel_mode = choice.travel_mode;
                    input.sprinting = choice.sprinting;
                    start_sprinting = choice.start_sprinting;
                    refused_sprint = choice.refused_sprint;
                    refused_glide = choice.refused_glide;
                    input.glide_ascent = choice.glide_ascent;
                    input.sneaking = choice.sneaking;
                    forced_sneak = choice.forced_sneak;
                    can_auto_jump = choice.can_auto_jump;
                    flight_request = choice.flight_request;
                    if flight_request.is_some() {
                        before_flight_action = Some(state.clone());
                        state.clear_fall_distance();
                    }
                }
                Err(_) if input.immobile => {
                    // Missing terrain cannot turn an authoritative freeze into a blocked tick.
                    self.modes = previous_modes;
                    self.modes.wait_flight_tick();
                    input.mode = self.modes.mode();
                    input.travel_mode = None;
                    input.glide_ascent = false;
                    input.sneaking = sneak_request;
                }
                Err(error) => mode_error = Some(error),
            }
            input_requests::apply_sneak_control(&mut input, sneak_request, touch_descend_held);
            if input.skip_travel {
                self.modes.keep_sprint_origin(&previous_modes);
            }
            input.horizontal_pose = self.modes.pose_flags().horizontal();
            input.swim_flag = self.modes.pose_flags().swimming;
            input.swim_pose_active = Some(self.modes.pose_flags().swim_pose());
            if input.mode == sim::MovementMode::Riding {
                input.sneaking = false;
            }
            input.kept_body = self.posture.sync_state.kept_body(
                &input,
                self.modes.pose_flags(),
                state.spin_attack_ticks.is_some(),
            );
            speed::apply_sprint_speed(&mut movement_speed, &mut input, start_sprinting);
            let touch_auto_jump = context.touch_auto_jump && !input.jumping;
            if touch_auto_jump {
                jump_repeated =
                    input_requests::apply_auto_jump(state, &mut input, can_auto_jump, world);
            }
            self.modes.record_controls(input, context.input.sneak_down);
            // A rider's position is its seat on the mount, not a simulated result.
            let seated = if input.mode == sim::MovementMode::Riding {
                riding::seat_rider(
                    &mut self.vehicle,
                    state,
                    &input,
                    context.input.forward_down(),
                    &mut context.mode_intent,
                    world,
                    &mut mode_error,
                )
            } else {
                self.vehicle.leave();
                None
            };
            let mut before = riding::before_seat(state.position, seated, self.vehicle.continued());
            // The liquid probe uses the prior tick's pose-adjusted eye anchor.
            // Retain the height with this input so correction replay samples
            // the same material cell instead of the rendered interpolation.
            input.liquid_attach_height = Some(f64::from(self.view.eye_offset.height(1.0)));
            let mut entry_velocity = [
                state.velocity.x as f32,
                state.velocity.y as f32,
                state.velocity.z as f32,
            ];
            let mut predicted = match mode_error {
                Some(error) => Err(sim::PredictionError::Simulation(SimulationError::World(
                    error,
                ))),
                None => self.retained.history.predict_with_controls(
                    state,
                    input,
                    &self.simulator,
                    world,
                ),
            };
            let held = self
                .held_controls
                .as_ref()
                .filter(|held| {
                    terrain_wait::is_missing_terrain(&predicted)
                        && seated.is_none()
                        && ![input.mode, held.input.mode].contains(&sim::MovementMode::Riding)
                })
                .cloned();
            if let Some(held) = &held {
                // The held tick still completes, and reports what it waits for.
                if let Err(sim::PredictionError::Simulation(error)) = &predicted {
                    frame.blocked_tick_index = Some(tick_index);
                    frame.blocked = Some(error.clone());
                }
                if let Some(previous) = before_flight_action.take() {
                    state.keep_fall_distance(&previous);
                }
                if let Some((position, velocity)) = lerp_entry.take() {
                    state.set_position(position);
                    state.velocity = velocity;
                    before = position;
                    entry_velocity = [velocity.x as f32, velocity.y as f32, velocity.z as f32];
                    self.easing.movement_lerp = movement_lerp;
                    self.easing.network_height = previous_height;
                }
                (input.yaw_degrees, input.pitch_degrees, context) = unturned;
                // Travel and its ease wait together. Turn from the unstepped physical
                // aim, since the orbit's upright view loses pitch past vertical.
                rig_aim = preview_orbit(eased.map(|_| rotation));
                tick_rotation = rig_aim.or_else(|| keyboard_aim(rotation, look));
                if let Some(aim) = tick_rotation {
                    turn(&mut input, &mut context, aim);
                }
                self.modes = previous_modes;
                self.modes.wait_flight_tick();
                movement_speed = previous_speed;
                // A respawn or reanchor changes only one of the tracker and the held controls.
                // Replays read the tracker, so it takes the sprint this tick reports.
                self.modes
                    .restore_controls(held.input.sprinting, self.modes.sneaking());
                movement_speed.set_sprinting(held.input.sprinting);
                start_sprinting = false;
                refused_sprint = false;
                refused_glide = false;
                flight_request = None;
                forced_sneak = held.sample.processed.forced_sneak;
                jump_repeated = false;
                self.jump.jump_edge_pending = false;
                self.jump.jump_pulse_pending = false;
                let mut held_input = held.tick_input(&input);
                predicted = self.retained.history.predict_with_controls(
                    state,
                    held_input,
                    &self.simulator,
                    world,
                );
                std::mem::swap(&mut input, &mut held_input);
                live_input = Some(held_input);
            }
            match predicted {
                Ok(output) => {
                    if let Some(aim) = rig_aim
                        && let Some(camera) = camera.as_deref_mut()
                    {
                        camera.commit_turn(aim);
                    }
                    self.easing.network_height = self
                        .easing
                        .network_height
                        .filter(|height| height.matches(state.position.y));
                    if let Some(eased) = tick_rotation {
                        rotation = self.easing.carried_aim(eased);
                        rotation_changed = true;
                        self.easing.eased_rotation = Some(rotation);
                    }
                    // Only a tick with terrain uses up a teleport's skipped travel.
                    self.skip_travel_pending &= held.is_some();
                    let result = output.tick_result;
                    // A tick without terrain measures nothing, so the last known fluid stands.
                    if held.is_none() {
                        self.last_environment = result.environment;
                    }
                    let launched = input.riptide.is_some()
                        && input.mode != sim::MovementMode::Riding
                        && !input.spectator;
                    server_flags::note_spin_end(&mut self.posture.server_flags, launched, state);
                    let previous = self.posture.live_climber;
                    let climber = ClimberFlags::after_tick(&input, &result.environment, previous);
                    self.posture.live_climber = climber;
                    while self.retained.controller_history.len() >= retained_ticks {
                        self.retained.controller_history.pop_front();
                    }
                    flags.climber_write = std::mem::take(&mut self.posture.pending_climber);
                    let (spatial, edited) = self.corrections.writes.complete_frame();
                    let view = [input.yaw_degrees as f32, input.pitch_degrees as f32];
                    let mut controller = ControllerFrame {
                        tick: state.tick,
                        entry,
                        spatial,
                        overtaking: Vec::new(),
                        turn: self.corrections.writes.record_turn(view),
                        teleported_view: None,
                        edited,
                        settled: false,
                        speed: movement_speed,
                        start_sprinting,
                        sprinting_live: previous_modes.sprinting(),
                        sprinting_before: previous_modes.sprinting(),
                        snapshot_sprinting: tick_input
                            .server_sprinting
                            .unwrap_or(previous_modes.sprinting()),
                        refused_sprint,
                        refused_glide,
                        speed_updates: std::mem::take(&mut speed_updates),
                        sync_state: Default::default(),
                        sync_server: std::mem::take(&mut self.posture.sync_pending),
                        position_before_tick: before,
                        entry_velocity,
                        fall_distance_override,
                        eye_offset: self.view.eye_offset,
                        intent: context.mode_intent,
                        jump_edge: self.jump.jump_edge_pending,
                        jump_down: observed.jump_down,
                        touch_auto_jump,
                        requested_sneak: sneak_request,
                        sneak_down: context.input.sneak_down,
                        touch_descend_held,
                        requested_sprint: sprint_request,
                        sprint_down: context.input.sprint_down,
                        server_sprinting: tick_input.server_sprinting.or(self
                            .posture
                            .live_posture
                            .arrived_sprinting
                            .take()),
                        flags,
                        input_mode: context.input_mode,
                        mode_override: None,
                        sneak_override: None,
                        forced_sneak,
                        flight_request,
                        grounded_before_tick,
                        jump_repeated,
                        ride_delta: seated.map(|seated| seated.delta),
                        actor_position: self.corrections.actor_position_pending.take(),
                        movement_lerp,
                        network_height: self.easing.network_height,
                        entered_by_teleport: input.skip_travel,
                        input,
                        modes: self.modes,
                        environment: self.last_environment,
                        climber,
                    };
                    controller.finish_eye(&mut self.view.eye_offset, state);
                    self.posture.sync_state.complete_tick(&controller, state);
                    controller.sync_state = self.posture.sync_state;
                    self.retained.controller_history.push_back(controller);
                    effects.commit_successful_tick();
                    self.view.previous_position =
                        lerp_entry.map_or(before, |(position, _)| position);
                    self.view.previous_aim = Some(entry_aim);
                    self.view.visual_correction.tick();
                    let world_identity = result.world_identity;
                    self.retained.last_world_identity = Some(world_identity.clone());
                    frame.completed_ticks += 1;
                    self.prediction_sync.tick();
                    // The simulator owns initiation; held inputs alone cannot prove a jump.
                    let mut processed = ProcessedMovementState::next(
                        self.jump.processed_jump_arc_active,
                        output.jump_initiated,
                        state.on_ground,
                        input.sneaking,
                        input.sprinting,
                    );
                    processed.mode = input.mode;
                    processed.spectator = input.spectator;
                    processed.pose_flags = Some(self.modes.pose_flags());
                    processed.spinning = state.spin_attack_ticks.is_some();
                    processed.spin_started = input.riptide.is_some()
                        && input.mode != sim::MovementMode::Riding
                        && !input.spectator;
                    processed.ride = context.mode_intent.ride;
                    processed.vehicle = self
                        .vehicle
                        .commit(state.tick, self.retained.history_capacity);
                    if processed.vehicle.is_some() {
                        self.corrections.writes.lend_history(state.tick);
                    }
                    processed.forced_sneak = forced_sneak;
                    processed.flight_request = flight_request;
                    processed.refused_sprint = refused_sprint;
                    processed.refused_glide = refused_glide;
                    processed.sprinting_before = Some(previous_modes.sprinting());
                    if input.immobile || input.mode == sim::MovementMode::Riding {
                        // Frozen travel and mount-owned jumping cannot continue a local jump arc.
                        processed.jump_initiated = false;
                        processed.jump_arc_active = false;
                    }
                    self.jump.processed_jump_arc_active = processed.jump_arc_active;
                    tick_input.jump.held |= self.jump.jump_pulse_pending;
                    tick_input.jump.pressed |= self.jump.jump_pulse_pending;
                    tick_input.jump.released |= self.jump.jump_pulse_held && !tick_input.jump.held;
                    frame.samples.push(PhysicsMovementSample {
                        tick: state.tick,
                        position: movement_lerp::NetworkHeight::position(
                            self.easing.network_height,
                            state.position,
                        ),
                        movement: [
                            result.movement.x as f32,
                            result.movement.y as f32,
                            result.movement.z as f32,
                        ],
                        velocity: [
                            result.velocity.x as f32,
                            result.velocity.y as f32,
                            result.velocity.z as f32,
                        ],
                        move_vector: [
                            -output.controls.move_vector[0] as f32,
                            output.controls.move_vector[1] as f32,
                        ],
                        raw_move_vector: context.raw_move_vector,
                        analogue_move_vector: context.analogue_move_vector,
                        pitch: context.pitch,
                        yaw: input.yaw_degrees as f32,
                        head_yaw: context.head_yaw,
                        camera_orientation: context.camera_orientation,
                        jumping: input.jumping,
                        sneaking: input.sneaking,
                        input: tick_input,
                        sprinting: input.sprinting,
                        input_mode: context.input_mode,
                        grounded_before_tick,
                        grounded_after_tick: state.on_ground,
                        horizontal_collision: result.collisions.x || result.collisions.z,
                        vertical_collision: result.collisions.y,
                        jump_repeated,
                        processed,
                        world_identity,
                    });
                    if let (Some(seated), Some(sample)) = (seated, frame.samples.last_mut()) {
                        sample.movement = seated.delta;
                    }
                    let sample = frame
                        .samples
                        .last_mut()
                        .expect("completed tick appended a movement sample");
                    if let Some((held, live)) = held.as_ref().zip(live_input) {
                        held.restore(sample, live.yaw_degrees as f32);
                    } else {
                        self.held_controls = Some(terrain_wait::HeldControls {
                            input,
                            sample: sample.clone(),
                        });
                    }
                    while self.retained.sample_history.len() >= retained_ticks {
                        self.retained.sample_history.pop_front();
                    }
                    self.retained.sample_history.push_back(
                        frame
                            .samples
                            .last()
                            .expect("completed tick appended a movement sample")
                            .clone(),
                    );
                    self.posture.live_posture = Default::default();
                    motion_ticks::retain(
                        &mut self.motion.motion_ticks,
                        &mut self.motion.motion_anchor,
                        self.retained
                            .sample_history
                            .back()
                            .expect("completed sample retained"),
                        self.retained
                            .controller_history
                            .back()
                            .expect("completed controller retained"),
                    );
                    self.jump.jump_edge_pending = false;
                    if input.riptide.is_some() {
                        self.riptide_pending = None;
                    }
                    self.input_edges = Default::default();
                    self.jump.jump_pulse_held = self.jump.jump_pulse_pending;
                    self.jump.jump_pulse_pending = false;
                    input = live_input.unwrap_or(input);
                    input.jump_pressed = false;
                    if context.mode_intent.jump_leaves_mount
                        && input.mode == sim::MovementMode::Riding
                        && input.jumping
                    {
                        // The frame's later ticks run once the player got off.
                        let later = allowed - tick_index - 1;
                        self.clock.accumulated_seconds += later as f64 * LOCAL_PHYSICS_TICK_SECONDS;
                        frame.ride_ended = true;
                        break;
                    }
                }
                Err(error) => {
                    if let Some(previous) = before_flight_action.as_ref() {
                        state.keep_fall_distance(previous);
                    }
                    self.modes = previous_modes;
                    state.position = riding::unseated(state.position, seated, &self.vehicle);
                    if let Some((position, velocity)) = lerp_entry {
                        state.set_position(position);
                        state.velocity = velocity;
                        self.easing.movement_lerp = movement_lerp;
                        self.easing.network_height = previous_height;
                    }
                    self.vehicle.discard_pending();
                    let retryable_collision_blocked = matches!(
                        &error,
                        sim::PredictionError::Simulation(error)
                            if is_retryable_collision_block(error)
                    );
                    if retryable_collision_blocked {
                        // Prediction is transactional: the failed tick did
                        // not mutate state or history. Discard all elapsed
                        // time in this blocked frame instead of retaining a
                        // retry backlog that could become a false overflow
                        // or a large catch-up burst when collision data
                        // returns or motion fits the query limit. New elapsed
                        // time starts a fresh tick.
                        self.view.previous_position = state.position;
                        self.view.previous_aim = Some(entry_aim);
                        self.finish_render_interpolation();
                        self.clock.accumulated_seconds = 0.0;
                        frame.dropped_ticks = 0;
                    } else {
                        // Keep a failed non-transient tick pending. The
                        // existing overflow count remains authoritative for
                        // genuine overload with usable collision data.
                        let unconsumed_ticks = allowed - tick_index;
                        self.clock.accumulated_seconds +=
                            unconsumed_ticks as f64 * LOCAL_PHYSICS_TICK_SECONDS;
                    }
                    frame.blocked_tick_index = Some(tick_index);
                    frame.blocked = Some(match error {
                        sim::PredictionError::Simulation(error) => error,
                        sim::PredictionError::ZeroCapacity
                        | sim::PredictionError::StateHistoryDiverged { .. }
                        | sim::PredictionError::CorrectionNotRetained { .. } => {
                            unreachable!(
                                "local prediction uses a fresh non-zero sequential history"
                            )
                        }
                    });
                    break;
                }
            }
        }
        self.clock.dropped_tick_count = self
            .clock
            .dropped_tick_count
            .saturating_add(frame.dropped_ticks);
        frame
    }
}

/// Turns both axes independently. Center levels pitch without changing the player's heading.
fn keyboard_aim([yaw, pitch]: [f32; 2], look: KeyboardLook) -> Option<[f32; 2]> {
    match look {
        KeyboardLook::Idle => None,
        KeyboardLook::Center => Some([yaw, 0.0]),
        KeyboardLook::Turn { yaw: dx, pitch: dy } => {
            let yaw = if dx == 0.0 {
                yaw
            } else {
                sim::wrap_degrees(yaw + dx)
            };
            let pitch = if dy == 0.0 {
                pitch
            } else {
                (pitch + dy).clamp(-90.0, 90.0)
            };
            Some([yaw, pitch])
        }
    }
}

/// Points a tick's body, head and camera along a `[yaw, pitch]`.
fn turn(input: &mut MovementInput, context: &mut PhysicsSampleContext, [yaw, pitch]: [f32; 2]) {
    input.yaw_degrees = f64::from(yaw);
    input.pitch_degrees = f64::from(pitch);
    context.pitch = pitch;
    context.head_yaw = yaw;
    let (yaw_sin, yaw_cos) = yaw.to_radians().sin_cos();
    let (pitch_sin, pitch_cos) = pitch.to_radians().sin_cos();
    context.camera_orientation = [-yaw_sin * pitch_cos, -pitch_sin, yaw_cos * pitch_cos];
}

/// Whether the body touches water as a tick starts, before it moves or changes its pose.
/// Unreadable terrain keeps what the previous tick measured.
pub(super) fn starts_in_water(
    world: &(impl CollisionWorld + ?Sized),
    state: &PlayerState,
    input: &MovementInput,
    previous: bool,
) -> bool {
    let height = input.liquid_contact_height.unwrap_or(sim::PLAYER_HEIGHT);
    let position = input.eased_from.unwrap_or(state.position);
    let body = sim::Aabb::player_with_height_at(position, height);
    sim::sample_actor_liquids(world, body).map_or(previous, |(water, _)| water)
}

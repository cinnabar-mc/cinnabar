use super::*;

impl PhysicsSampleContext {
    /// The context of the frame's fixed tick `index`, the rider sitting where its mount is by then.
    pub(super) fn for_tick(mut self, index: usize) -> Self {
        if let Some(seat) = self.ride_seats.and_then(|seats| seats.get(index).copied()) {
            self.mode_intent.ride_seat = Some(seat);
        }
        self
    }
}

/// The player a frame started from, before the server writes kept with it.
#[derive(Debug, Clone)]
pub(super) struct FrameEntry {
    pub state: PlayerState,
    pub modes: ModeTracker,
    pub speed: crate::movement::speed_authority::EffectiveMovementSpeed,
    pub environment: sim::MovementEnvironment,
    pub climber: Option<ClimberFlags>,
    pub eye: eye::LocalEyeOffset,
    pub sync: posture::SyncState,
    pub network_height: Option<movement_lerp::NetworkHeight>,
}

/// Input edges and controller state retained alongside one completed simulation tick.
#[derive(Debug, Clone)]
pub(super) struct ControllerFrame {
    pub tick: u64,
    /// What a rewind to this frame restores. Rewinds from an earlier frame rewrite it.
    pub entry: FrameEntry,
    /// Server writes of the player's motion that this frame starts with, in arrival order.
    pub spatial: Vec<rewind::SpatialEdit>,
    /// Such writes from the first one stamped past this frame, which outrank the placement it
    /// started with.
    pub overtaking: Vec<rewind::SpatialEdit>,
    /// The recorded turn that led from the preceding tick's view to this one's.
    pub turn: Option<[f32; 2]>,
    /// The view of a teleport that arrived while this was the newest frame.
    pub teleported_view: Option<[f32; 2]>,
    /// Whether a server write changed how this frame starts since the last rewind.
    pub edited: bool,
    /// Whether a rewind already carried this frame's position writes to the live player.
    pub settled: bool,
    /// Modifier state and actor flag after this tick, including ticks before an attribute arrives.
    pub speed: crate::movement::speed_authority::EffectiveMovementSpeed,
    pub start_sprinting: bool,
    pub refused_sprint: bool,
    pub refused_glide: bool,
    /// Accepted attribute, effect and live metadata edits before this tick's local sprint edges.
    pub speed_updates: Vec<crate::movement::speed_authority::MovementSpeedUpdate>,
    pub sync_state: posture::SyncState,
    pub sync_server: Vec<posture::ServerWrite>,
    /// Feet position before travel, retained independently of live position updates.
    pub position_before_tick: Vec3,
    /// Velocity before this tick applies liquid travel and drag.
    pub entry_velocity: [f32; 3],
    /// A live fall-distance restoration consumed before this tick's movement actions.
    pub fall_distance_override: Option<f32>,
    pub eye_offset: eye::LocalEyeOffset,
    pub intent: ModeIntent,
    pub jump_edge: bool,
    pub jump_down: bool,
    /// Touch auto-jump was enabled and no button or mod requested a jump.
    pub touch_auto_jump: bool,
    pub requested_sneak: bool,
    /// The physical sneak control, which gates the next tick's sprint double tap.
    pub sneak_down: bool,
    /// The routed touch button without the walking crouch latch.
    pub touch_descend_held: Option<bool>,
    pub requested_sprint: bool,
    pub sprint_down: bool,
    /// Server sprint flag applied before this tick, live or from a delayed write.
    pub server_sprinting: Option<bool>,
    /// Flags and accepted writes at this input boundary.
    pub flags: flag_frame::FrameFlags,
    pub input_mode: PlayerInputMode,
    pub mode_override: Option<sim::MovementMode>,
    pub sneak_override: Option<bool>,
    pub forced_sneak: bool,
    pub flight_request: Option<bool>,
    pub grounded_before_tick: bool,
    pub jump_repeated: bool,
    pub ride_delta: Option<[f32; 3]>,
    pub actor_position: Option<super::actor_move::ActorPositionUpdate>,
    /// The ease toward a server move this tick started with.
    pub movement_lerp: Option<super::movement_lerp::MovementLerp>,
    /// Native height used by this tick's interpolation and completed sample.
    pub network_height: Option<super::movement_lerp::NetworkHeight>,
    /// Whether the player this frame started from had just been teleported, which holds the
    /// travel of the tick.
    pub entered_by_teleport: bool,
    /// The sprint flag this tick started with when it ran live.
    pub sprinting_live: bool,
    /// The sprint flag stamped writes are compared with: the one the frame was pushed with, or
    /// the replayed one once a rewind has passed it.
    pub snapshot_sprinting: bool,
    /// The sprint flag this tick's own decision started from, after the server's writes.
    pub sprinting_before: bool,
    pub input: MovementInput,
    pub modes: ModeTracker,
    pub environment: sim::MovementEnvironment,
    /// Block-climber flags reported by the prediction sync after this tick.
    pub climber: Option<ClimberFlags>,
}

impl ControllerFrame {
    /// Advances the pose eye once after a successful tick and retains its interpolation state.
    pub(super) fn finish_eye(&mut self, eye: &mut eye::LocalEyeOffset, state: &PlayerState) {
        // A body waiting for terrain keeps its pose, so the camera stands still.
        if self.input.terrain_wait {
            eye.finish_interpolation();
            self.eye_offset = *eye;
            return;
        }
        eye.tick(
            self.input.mode,
            self.input.sneaking,
            self.input.sneak_profile,
            state.spin_attack_ticks.is_some() || self.input.horizontal_pose,
        );
        self.eye_offset = *eye;
    }

    /// Repeats the placement a dismount made before this tick.
    pub(super) fn apply_live_writes(
        &self,
        state: &mut PlayerState,
        height: &mut Option<super::movement_lerp::NetworkHeight>,
    ) {
        if let Some(position) = self.actor_position {
            position.apply(state);
            *height = Some(position.height);
        }
    }

    /// Re-evaluates pose, jump edges and ride placement from the corrected pre-tick state,
    /// stepping the ease this frame retained or, without one, `movement_lerp`, the one the
    /// ticks before it left. `body` holds the
    /// size the body starts the tick with. A tick without terrain keeps its input, apart from
    /// the replayed sprint flag, and steps nothing.
    pub(super) fn prepare(
        &mut self,
        modes: &mut ModeTracker,
        environment: sim::MovementEnvironment,
        state: &mut PlayerState,
        input: &mut MovementInput,
        body: posture::SyncState,
        movement_speed: &mut crate::movement::speed_authority::EffectiveMovementSpeed,
        movement_lerp: &mut Option<super::movement_lerp::MovementLerp>,
        world: &dyn CollisionWorld,
    ) -> Result<(), SimulationError> {
        if let Some(distance) = self.fall_distance_override {
            state.restore_fall_distance(distance);
        }
        posture::replay_actor_modes(&self.sync_server, modes);
        input.skip_travel = self.input.skip_travel;
        if let Some(sprinting) = self.server_sprinting {
            modes.restore_controls(sprinting, modes.sneaking());
        }
        self.sprinting_before = modes.sprinting();
        if input.terrain_wait {
            // The live tick held its controls and its ease, and kept the server's posture.
            modes.wait_flight_tick();
            input.sprinting = modes.sprinting();
            self.grounded_before_tick = state.on_ground;
            self.record_entry(state, modes, input);
            return Ok(());
        }
        let lerp = self
            .movement_lerp
            .filter(super::movement_lerp::MovementLerp::is_retained)
            .or(*movement_lerp);
        self.movement_lerp = lerp;
        input.eased_from = lerp.filter(|lerp| lerp.moves()).map(|_| state.position);
        *movement_lerp = lerp.and_then(|lerp| lerp.step(state, &mut self.network_height));
        input.eased = movement_lerp.is_some();
        input.no_clip = self.intent.no_clip;
        let previous_sprinting = input.sprinting;
        self.grounded_before_tick = state.on_ground;
        if input.mode != self.input.mode {
            self.mode_override = Some(input.mode);
        }
        if input.sneaking != self.input.sneaking {
            self.sneak_override = Some(input.sneaking);
        }
        input.liquid_contact_height =
            Some(body.body_height().unwrap_or_else(|| {
                modes.spin_aware_contact_height(state.spin_attack_ticks.is_some())
            }));
        input.liquid_flow_enabled = Some(modes.mode() != sim::MovementMode::Flying);
        input.sprinting = modes.replay_sprint_request(self.sprinting_live, self.requested_sprint);
        let previous_modes = *modes;
        input.pose_speed_factor = Some(
            modes.pose_speed_factor(self.sneak_override.unwrap_or(self.requested_sneak), || {
                super::advance::starts_in_water(world, state, input, environment.in_water)
            }),
        );
        let [move_sideways, move_forward] = input
            .processed_controls()
            .move_vector
            .map(|axis| axis as f32);
        let observed = ModeObservation {
            feet: state.position,
            on_ground: state.on_ground,
            in_water: environment.in_water,
            sprinting: input.sprinting,
            sprint_blinded: input.effects.blindness,
            sprint_down: self.sprint_down,
            input_mode: self.input_mode,
            requested_movement: state.requested_movement,
            move_sideways,
            move_forward,
            sneaking: self.requested_sneak,
            pitch: input.pitch_degrees as f32,
            yaw: input.yaw_degrees as f32,
            liquid_attach_height: self.entry.eye.height(0.0),
            liquid_contact_height: input.liquid_contact_height,
            jump_edge: self.jump_edge,
            jump_down: self.jump_down,
            touch_descend_down: self.touch_descend_held.unwrap_or(self.sneak_down),
            spinning: state.spins_through(input),
        };
        let choice = modes.select(self.intent, observed, world);
        let choice = match choice {
            Ok(choice) => choice,
            Err(_) if input.immobile => {
                *modes = previous_modes;
                modes.wait_flight_tick();
                super::super::locomotion::ModeChoice {
                    can_auto_jump: false,
                    mode: modes.mode(),
                    travel_mode: None,
                    sneaking: self.requested_sneak || self.forced_sneak,
                    forced_sneak: self.forced_sneak,
                    sprinting: input.sprinting,
                    start_sprinting: false,
                    refused_sprint: false,
                    refused_glide: false,
                    flight_request: None,
                    glide_ascent: false,
                }
            }
            Err(error) => return Err(error.into()),
        };
        if input.skip_travel {
            modes.keep_sprint_origin(&previous_modes);
        }
        self.refused_sprint = choice.refused_sprint;
        self.refused_glide = choice.refused_glide;
        self.start_sprinting = choice.start_sprinting;
        input.mode = self.mode_override.unwrap_or(choice.mode);
        input.travel_mode = choice.travel_mode.filter(|_| self.mode_override.is_none());
        input_requests::apply_sneak_control(input, self.requested_sneak, self.touch_descend_held);
        input.sprinting = choice.sprinting;
        input.glide_ascent = choice.glide_ascent;
        modes.restore_mode(input.mode);
        input.horizontal_pose = modes.pose_flags().horizontal();
        input.swim_flag = modes.pose_flags().swimming;
        input.swim_pose_active = Some(modes.pose_flags().swim_pose());
        self.forced_sneak = choice.forced_sneak;
        self.flight_request = choice.flight_request;
        if self.flight_request.is_some() {
            state.clear_fall_distance();
        }
        input.sneaking = self
            .sneak_override
            .map_or(choice.sneaking, |sneaking| sneaking || choice.forced_sneak);
        if input.mode == sim::MovementMode::Crawling
            || (input.mode == sim::MovementMode::Riding && choice.mode != input.mode)
        {
            input.sprinting = false;
        }
        if input.mode == sim::MovementMode::Riding {
            input.sneaking = false;
        }
        input.kept_body =
            body.kept_body(input, modes.pose_flags(), state.spin_attack_ticks.is_some());
        modes.restore_controls(input.sprinting, input.sneaking);
        if self.speed.attribute().is_none()
            && (input.sprinting != previous_sprinting || self.mode_override.is_some())
        {
            crate::movement::speed_authority::preserve_effective_speed(input, previous_sprinting);
        }
        self.ride_delta = None;
        if input.mode == sim::MovementMode::Riding
            && let Some(seat) = self
                .intent
                .ride_seat
                .filter(|seat| seat.iter().all(|v| v.is_finite()))
        {
            let seat = Vec3::new(f64::from(seat[0]), f64::from(seat[1]), f64::from(seat[2]));
            self.ride_delta = Some([
                (seat.x - state.position.x) as f32,
                (seat.y - state.position.y) as f32,
                (seat.z - state.position.z) as f32,
            ]);
            state.position = seat;
        }
        speed::apply_sprint_speed(movement_speed, input, self.start_sprinting);
        if self.touch_auto_jump {
            self.jump_repeated =
                input_requests::apply_auto_jump(state, input, choice.can_auto_jump, world);
        } else {
            self.jump_repeated = !input.immobile
                && !self.jump_edge
                && input.jumping
                && state.on_ground
                && state.jump_delay == 0;
            input.jump_pressed = self.jump_edge || self.jump_repeated;
        }
        modes.record_controls(*input, self.sneak_down);
        self.record_entry(state, modes, input);
        Ok(())
    }

    /// Retains what this tick measured around the body. A tick without terrain measured nothing,
    /// so it keeps the environment `before` it.
    pub(super) fn finish_environment(
        &mut self,
        measured: sim::MovementEnvironment,
        before: sim::MovementEnvironment,
        climber: Option<ClimberFlags>,
    ) {
        self.environment = if self.input.terrain_wait {
            before
        } else {
            measured
        };
        self.climber = ClimberFlags::after_tick(&self.input, &measured, climber);
    }

    /// Retains the body, modes and input this tick starts with.
    fn record_entry(&mut self, state: &PlayerState, modes: &ModeTracker, input: &MovementInput) {
        self.entry_velocity = [
            state.velocity.x as f32,
            state.velocity.y as f32,
            state.velocity.z as f32,
        ];
        self.position_before_tick = state.position;
        self.modes = *modes;
        self.input = *input;
    }
}

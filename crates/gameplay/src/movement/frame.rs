//! Local movement frame coordination before ordered interaction admission.
use super::control_modes::{ControlModes, ControlObservation};
use super::local_facts::LocalMovementFacts;
use super::physics_authority_fault_for_frame;
use super::{
    KeyboardCamera, LocalMovementEffectTimeline, LocalMovementSpeedAuthority,
    LocalPhysicsController, ModeIntent, MovementTicker, PhysicsSampleContext,
    physics_movement_input,
};
use protocol::ClientInputLock;
use semantic_input::{ActionPhase, TouchSprintSteering};
use std::time::Duration;
use tracing::debug;

/// The camera's own yaw for a wrapped player yaw. Vanilla never wraps it, so it lies in
/// `(-270, 90]`.
#[must_use]
pub(super) fn camera_yaw(yaw: f32) -> f32 {
    if yaw > 90.0 { yaw - 360.0 } else { yaw }
}

/// Vanilla clamps each render frame's elapsed time to this and loses the rest,
/// so a stall runs at most two ticks instead of catching up.
const MAX_FRAME_ELAPSED: Duration = simulation_clock::MAX_FRAME_ELAPSED;

/// Whether a render frame of `delta` will simulate at least one fixed tick: the one answer
/// for the frame, which every system that consumes tick-bound state reads. A dismount
/// waiting for seated movement holds the frame's ticks ([`LocomotionState::holds_ticks`]).
pub fn frame_simulates_tick(
    physics: &LocalPhysicsController,
    ticker: &MovementTicker,
    locomotion: &LocomotionState,
    delta: Duration,
) -> bool {
    physics.is_active()
        && ticker.can_advance_physics_frame()
        && !locomotion.holds_ticks()
        && physics.ticks_due(delta.min(MAX_FRAME_ELAPSED)) > 0
}

/// Immutable input and modifier facts sampled at the existing physics phase.
#[derive(Clone)]
pub struct PhysicsFrameInput {
    pub delta: Duration,
    pub now: Duration,
    pub active: bool,
    /// Cancels retained presses when the semantic router releases input ownership.
    pub input_authority_released: bool,
    /// Negotiated mod controls resolved the buttons and bypass physical toggle latches.
    pub resolved_movement: bool,
    /// A personal mod supplied the walking vector for this frame; its buttons count as held
    /// bindings, so the player's control modes still apply.
    pub movement_override: bool,
    pub movement: [f32; 2],
    pub raw_movement: [f32; 2],
    pub analogue_movement: [f32; 2],
    pub movement_buttons: semantic_input::MovementButtons,
    /// The touch finger steering the player is still down, even back in the stick's dead zone.
    pub touch_steering: bool,
    pub yaw: f32,
    pub pitch: f32,
    pub camera_orientation: [f32; 3],
    /// Direction of the ray the last drawn frame left for clicks, without assistance. This frame's
    /// ticks report it as their interaction rotation; without one each reports its own aim.
    pub interaction_aim: Option<[f32; 3]>,
    /// Direction of the target that assisted that ray, which only the frame's first tick reports:
    /// a target is chosen for one tick at a time.
    pub assisted_aim: Option<[f32; 3]>,
    pub input_mode: protocol::PlayerInputMode,
    pub jump: ActionPhase,
    pub sprint: ActionPhase,
    pub sneak: ActionPhase,
    pub fly_up_slow: ActionPhase,
    pub fly_down_slow: ActionPhase,
    /// Held keyboard camera controls, independent of render-frame mouse motion.
    pub keyboard_look: semantic_input::KeyboardLook,
    pub toggle_sprint: bool,
    pub always_sprint: bool,
    pub toggle_sneak: bool,
    pub touch_auto_jump: bool,
    pub facts: LocalMovementFacts,
    pub item_use_modifier: Option<f64>,
    pub hold: Option<PhysicsFrameHold>,
}

impl PhysicsFrameInput {
    /// Splits the frame after its first tick, which `first` reaches; button edges stay with the
    /// part they arrived in.
    fn split_after_tick(self, first: Duration) -> (Self, Self) {
        let after = |phase: ActionPhase| ActionPhase {
            held: phase.held,
            ..ActionPhase::default()
        };
        let mut rest = Self {
            delta: self.delta.saturating_sub(first),
            assisted_aim: None,
            jump: after(self.jump),
            sprint: after(self.sprint),
            sneak: after(self.sneak),
            fly_up_slow: after(self.fly_up_slow),
            fly_down_slow: after(self.fly_down_slow),
            ..self.clone()
        };
        if let Some(seats) = &mut rest.facts.ride_seats {
            seats.copy_within(1.., 0);
        }
        let first = Self {
            delta: first,
            ..self
        };
        (first, rest)
    }
}

/// How one uninterrupted part of a frame ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpanEnd {
    Ran,
    /// The player jumped off its mount, so the frame's later ticks wait until it got off.
    RideEnded,
    /// Movement lost its authority.
    Failed,
}

/// Loading freezes movement; spawn search also suppresses wire input.
#[derive(Clone, Copy)]
pub struct PhysicsFrameHold {
    pub registry: sim::CollisionRegistryIdentity,
    pub withhold_input: bool,
}

/// Persistent movement-mode input latches and collision-blocker diagnostics.
#[derive(Default)]
pub struct LocomotionState {
    controls: ControlModes,
    /// Last active device; suspended input keeps reporting it.
    input_mode: protocol::PlayerInputMode,
    /// Last routed touch Sneak hold, retained when no input snapshot is available.
    touch_sneak_held: bool,
    previous_blocker: Option<String>,
    /// A deferred press belongs to one session and one vehicle.
    pending_dismount: Option<PendingDismount>,
    /// This frame runs no ticks while a requested dismount waits for seated movement already
    /// produced; [`Self::decide_frame_ticks`] sets it once per frame, before anything that
    /// depends on whether a tick runs.
    holds_ticks: bool,
    touch_sprint_steering: TouchSprintSteering,
    /// The client got the player off its mount and no controls were read since, so a sneak press
    /// still in the frame was the one that got off.
    got_off: bool,
}

/// A dismount press waiting to get the player off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PendingDismount {
    session: u64,
    mount: u64,
    trigger: ClientInputLock,
    /// The client places the player when it gets off this mount.
    client_places: bool,
}

/// Interaction work outside movement that may still report the seat once a stop-riding
/// request goes out.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SeatedInteractions {
    /// An attack pressed this frame, which reports the position before the frame's first tick.
    pub attack_pressed: bool,
    /// An attack press, or the block work it carries, still waiting to go out.
    pub attack_queued: bool,
    /// An item use's release still waiting to go out.
    pub item_release: bool,
    /// A block-use press still waiting to resolve.
    pub block_use: bool,
}

impl LocomotionState {
    /// Sprint and sneak button artwork follows the same toggle intent used by physics.
    pub fn latched_buttons(&self) -> (bool, bool) {
        self.controls.latched_buttons()
    }

    /// Current stamina in `0.0..=MAX_STAMINA` units, for the HUD bar.
    #[must_use]
    pub fn stamina(&self) -> f32 {
        self.controls.stamina()
    }

    /// Ends touch's sprint toggle once its finger lifts or a screen opens. Frames that run no tick
    /// need this too, as either can happen on one.
    pub fn observe_touch(&mut self, frame: &PhysicsFrameInput) {
        let touch = frame.input_mode == protocol::PlayerInputMode::Touch;
        self.controls.observe_touch(
            touch && frame.touch_steering,
            touch && frame.input_authority_released,
        );
    }

    /// Revokes a waiting dismount, including through its triggering category.
    pub fn revoke_input_requests(&mut self, locks: protocol::ClientInputLocks) {
        if self.pending_dismount.is_some_and(|pending| {
            locks.blocks(ClientInputLock::Dismount) || locks.blocks(pending.trigger)
        }) {
            self.pending_dismount = None;
        }
    }

    /// Admits a requested dismount ahead of movement, retaining it only on a full queue.
    pub fn flush_dismount(
        &mut self,
        position: [f32; 3],
        mut send: impl FnMut(protocol::Packet) -> Result<(), protocol::BatchSendError>,
    ) {
        let Some(PendingDismount { mount, .. }) = self.pending_dismount else {
            return;
        };
        let Ok(packet) = protocol::stop_riding_packet(mount, position) else {
            self.pending_dismount = None;
            return;
        };
        if send(packet) != Err(protocol::BatchSendError::Full) {
            self.pending_dismount = None;
        }
    }
    /// Clears input latches when local prediction is inactive.
    pub fn reset(&mut self) {
        self.controls.reset();
        self.touch_sneak_held = false;
        self.pending_dismount = None;
        self.holds_ticks = false;
        self.touch_sprint_steering = TouchSprintSteering::Off;
        self.got_off = false;
    }

    /// The last completed tick's stick steering can apply before a sprint starts.
    #[must_use]
    pub const fn touch_sprint_steering(&self) -> TouchSprintSteering {
        self.touch_sprint_steering
    }

    /// Leaves the state a tick with the sprint button down does.
    #[cfg(any(test, feature = "test-support"))]
    pub fn testing_press_sprint_button(&mut self) {
        self.touch_sprint_steering = TouchSprintSteering::ForwardAndBackward;
    }

    /// Only a dismount can hold ticks. A retired request also needs one pass to release them.
    pub const fn needs_tick_decision(&self) -> bool {
        self.pending_dismount.is_some() || self.holds_ticks
    }

    /// Decides once per frame, before anything that depends on whether a tick runs, whether
    /// this frame's ticks wait for a requested dismount: a press the client places waits while
    /// seated movement already produced is still going out, so no further seated movement
    /// queues behind it and the player's input does not move the mount meanwhile. A press
    /// first seen this frame waits from the next frame.
    pub fn decide_frame_ticks(&mut self, movement_ticker: &MovementTicker) {
        self.holds_ticks = self.pending_dismount.is_some_and(|pending| {
            pending.client_places && pending.session == movement_ticker.session_generation
        }) && Self::seated_movement_draining(movement_ticker);
    }

    /// Whether this frame's ticks wait for a requested dismount, as decided at the frame's
    /// start.
    #[must_use]
    pub const fn holds_ticks(&self) -> bool {
        self.holds_ticks
    }

    /// Retains a sneak press to leave `mount` in `session` that the client places.
    #[cfg(any(test, feature = "test-support"))]
    pub fn testing_request_dismount(&mut self, session: u64, mount: u64) {
        self.pending_dismount = Some(PendingDismount {
            session,
            mount,
            trigger: ClientInputLock::Sneak,
            client_places: true,
        });
    }

    /// Gets the player off the mount a pending press leaves, as vanilla's client does unless
    /// the server owns the mount's dismounts: just before the frame's first tick, the player
    /// stands where [`sim::Dismount`] puts it and `send` reports that position in the
    /// stop-riding request; the server accepts it. Call before [`Self::advance`] runs the
    /// frame.
    ///
    /// The player gets off only once [`Self::seated_work_outstanding`] finds nothing from the
    /// seat still on its way and transport takes the request, so the server sees everything
    /// from the seat, the request, then movement and interactions off the mount. Until then
    /// it stays seated and the press waits for a later tick; a request transport refuses for
    /// good drops the press. While seated movement is still going out, later frames run no
    /// ticks ([`Self::decide_frame_ticks`]), so a steady stream of new seated movement cannot
    /// hold the request back.
    ///
    /// Once the player gets off, `frame` no longer names the mount, and the caller tells the
    /// client world, whose mount state then keeps it off until the server's links for the
    /// player change.
    pub fn leave_mount(
        &mut self,
        frame: &mut PhysicsFrameInput,
        physics: &mut LocalPhysicsController,
        movement_ticker: &MovementTicker,
        world: &impl sim::CollisionWorld,
        interactions: SeatedInteractions,
        send: impl FnOnce(protocol::Packet) -> Result<(), protocol::BatchSendError>,
    ) -> bool {
        let session = movement_ticker.session_generation;
        self.observe_dismount(frame, session);
        let Some(PendingDismount { mount, .. }) = self
            .pending_dismount
            .filter(|pending| pending.session == session)
        else {
            return false;
        };
        let facts = frame.facts;
        let Some(placement) = facts.mount.filter(|_| facts.client_places_dismount()) else {
            return false;
        };
        if facts.ride.is_none()
            || facts.mount_runtime_id != Some(mount)
            || frame.hold.is_some()
            || !frame_simulates_tick(physics, movement_ticker, self, frame.delta)
            || self.seated_work_outstanding(movement_ticker, interactions)
        {
            return false;
        }
        let vec3 = |[x, y, z]: [f32; 3]| sim::Vec3::new(f64::from(x), f64::from(y), f64::from(z));
        // A boat the player steers moves as the client predicts it, unless the server placed
        // it since; then the boat and its seat stand where the server put them. New motion
        // from the server only steers its next tick, so the predicted pose stays current.
        let feed = physics
            .predicted_vehicle_feed()
            .filter(|feed| feed.runtime_id == mount);
        let current = feed
            .zip(facts.vehicle)
            .filter(|(feed, vehicle)| vehicle.revision.pose == feed.revision.pose);
        // Other mounts move with the actor stream, so the streamed seat is the current one.
        let predicted = physics.state().map(|state| state.position);
        let streamed = facts.ride_seat.map(vec3).filter(|_| current.is_none());
        let Some(seated) = streamed.or(predicted) else {
            return false;
        };
        let seat = placement
            .seat
            .filter(|_| current.is_none())
            .map_or(seated, vec3);
        let (origin, motion) =
            current.map_or((placement.position, placement.motion), |(feed, vehicle)| {
                let [x, feet, z] = feed.position;
                (
                    [x, feet + vehicle.body.height_offset(), z],
                    physics.predicted_vehicle_travel(),
                )
            });
        let [width, height] = physics
            .body_size()
            .map(|side| (side * placement.rider_scale).max(client_world::MIN_COLLISION_DIMENSION));
        // Blocks still streaming in around the mount keep the player seated until they arrive.
        let Some(position) = (sim::Dismount {
            vehicle: vec3(origin),
            vehicle_motion: vec3(motion),
            seat,
            seated,
            rider_width: f64::from(width),
            rider_height: f64::from(height),
        })
        .exit_position(world) else {
            return false;
        };
        let Ok(packet) = protocol::stop_riding_packet(mount, position) else {
            self.pending_dismount = None;
            return false;
        };
        match send(packet) {
            Ok(()) => self.pending_dismount = None,
            Err(protocol::BatchSendError::Full) => return false,
            Err(protocol::BatchSendError::Closed) => {
                self.pending_dismount = None;
                return false;
            }
        }
        physics.apply_server_actor_position(position, None);
        // Corrections for the boat the player steered no longer move the player.
        if feed.is_some() {
            physics.leave_vehicle();
        }
        frame.facts = frame.facts.off_mount();
        self.got_off = true;
        true
    }

    /// Whether movement from the seat is still on its way without needing another tick, which
    /// is what a waiting dismount holds the ticks for; interaction work, blocked ticks and a
    /// release facing a tick still to come may need further ticks, so they never hold them:
    /// queued movement, movement sent but not yet written to the socket (transport may cancel
    /// it and it goes out again), or a held item release behind a seated tick already produced.
    fn seated_movement_draining(movement_ticker: &MovementTicker) -> bool {
        movement_ticker.pending_count() > 0 || movement_ticker.held_release_awaits_written_tick()
    }

    /// Whether anything from the seat could still reach the server after a stop-riding
    /// request sent now, or the player's place is not settled: seated movement still going
    /// out, a held item release, interaction work still waiting, or a last tick that waited
    /// for collision data.
    fn seated_work_outstanding(
        &self,
        movement_ticker: &MovementTicker,
        interactions: SeatedInteractions,
    ) -> bool {
        let SeatedInteractions {
            attack_pressed,
            attack_queued,
            item_release,
            block_use,
        } = interactions;
        Self::seated_movement_draining(movement_ticker)
            || movement_ticker.has_held_release()
            || attack_pressed
            || attack_queued
            || item_release
            || block_use
            || self.previous_blocker.is_some()
    }

    /// Runs each fixed tick and admits its sample before any interaction producers run.
    pub fn advance(
        &mut self,
        frame: PhysicsFrameInput,
        physics: &mut LocalPhysicsController,
        movement_ticker: &mut MovementTicker,
        movement_effects: &mut LocalMovementEffectTimeline,
        movement_speed: &mut LocalMovementSpeedAuthority,
        world: &impl sim::CollisionWorld,
    ) -> bool {
        self.advance_with_keyboard_camera(
            frame,
            physics,
            movement_ticker,
            movement_effects,
            movement_speed,
            world,
            None,
        )
    }

    /// Runs the frame's ticks, routing any keyboard turns through the supplied camera rig.
    #[allow(clippy::too_many_arguments)]
    pub fn advance_with_keyboard_camera(
        &mut self,
        mut frame: PhysicsFrameInput,
        physics: &mut LocalPhysicsController,
        movement_ticker: &mut MovementTicker,
        movement_effects: &mut LocalMovementEffectTimeline,
        movement_speed: &mut LocalMovementSpeedAuthority,
        world: &impl sim::CollisionWorld,
        mut camera: Option<&mut dyn KeyboardCamera>,
    ) -> bool {
        movement_effects.begin_frame();
        self.observe_touch(&frame);
        frame.delta = frame.delta.min(MAX_FRAME_ELAPSED);
        // A rewind asked for by the next tick runs before the one after it, even when a slow
        // frame completes both.
        if frame.hold.is_none() && physics.next_tick_rewinds() && physics.ticks_due(frame.delta) > 1
        {
            let (first, rest) = frame.split_after_tick(physics.time_to_next_tick());
            match self.advance_span(
                first,
                physics,
                movement_ticker,
                movement_effects,
                movement_speed,
                world,
                &mut camera,
            ) {
                SpanEnd::Failed => return false,
                SpanEnd::RideEnded => {
                    physics.defer(rest.delta);
                    movement_effects.frame_remainder = Some(physics.tick_remainder());
                    return true;
                }
                SpanEnd::Ran => {}
            }
            movement_effects.frame_remainder = None;
            frame = rest;
        }
        self.advance_span(
            frame,
            physics,
            movement_ticker,
            movement_effects,
            movement_speed,
            world,
            &mut camera,
        ) != SpanEnd::Failed
    }

    /// Runs the ticks due in one uninterrupted part of a frame.
    #[allow(clippy::too_many_arguments)]
    fn advance_span(
        &mut self,
        frame: PhysicsFrameInput,
        physics: &mut LocalPhysicsController,
        movement_ticker: &mut MovementTicker,
        movement_effects: &mut LocalMovementEffectTimeline,
        movement_speed: &mut LocalMovementSpeedAuthority,
        world: &impl sim::CollisionWorld,
        camera: &mut Option<&mut dyn KeyboardCamera>,
    ) -> SpanEnd {
        if frame.hold.is_none() && physics.ticks_due(frame.delta) > 0 {
            super::settle_server_writes(movement_ticker, physics, world);
        }
        physics.publish_replayed_movement_speed(movement_speed);
        movement_ticker.settle_riptide_input(physics);
        self.observe_dismount(&frame, movement_ticker.session_generation);
        // A correction that had to snap waits for transport to give up the inputs it cancelled.
        if frame.hold.is_none()
            && movement_ticker.physics_is_authorized()
            && !movement_ticker.accepting_physics_admissions()
        {
            return SpanEnd::Ran;
        }
        let PhysicsFrameInput {
            now,
            active,
            movement,
            raw_movement,
            analogue_movement,
            yaw,
            interaction_aim,
            mut assisted_aim,
            input_mode,
            jump,
            sprint,
            sneak,
            fly_up_slow,
            fly_down_slow,
            facts,
            always_sprint,
            ..
        } = frame;
        if active {
            self.input_mode = input_mode;
            self.touch_sneak_held = input_mode == protocol::PlayerInputMode::Touch && sneak.held;
        }
        let input_mode = self.input_mode;
        // Vanilla normalizes what the locks leave, so a locked side never shortens the other axis.
        let movement = if facts.input_locks.movement(raw_movement) == raw_movement {
            facts.input_locks.movement(movement)
        } else {
            semantic_input::clamp_movement_vector(facts.input_locks.movement(raw_movement))
        };
        // Vanilla turns the head and the body together and wraps both.
        let head_yaw = yaw;
        let delta = frame.delta;
        let jump_leaves_mount =
            facts.jump_leaves_mount && !facts.input_locks.blocks(ClientInputLock::Dismount);
        let withhold_input = frame.hold.is_some_and(|hold| hold.withhold_input);
        let has_speed_history = physics.latest_movement_speed().is_some();
        let movement_speed_attribute = if has_speed_history {
            None
        } else {
            movement_speed.attribute()
        };
        let requested_speed;
        let frame = if let Some(hold) = frame.hold {
            self.reset();
            movement_speed.rebase_for_loading();
            requested_speed = movement_speed.prediction_speed();
            physics.advance_dimension_wait(
                delta,
                yaw,
                PhysicsSampleContext {
                    movement_speed_attribute,
                    pitch: frame.pitch,
                    head_yaw,
                    camera_orientation: frame.camera_orientation,
                    input_mode,
                    input: super::TickInput {
                        jump,
                        sneak,
                        fly_up_slow,
                        fly_down_slow,
                        ..Default::default()
                    },
                    ..PhysicsSampleContext::default()
                },
                hold.registry,
                movement_effects,
            )
        } else {
            if !active {
                self.controls.suspend(input_mode.persists_sneak());
            }
            let server = physics.take_server_control_flags();
            if let Some(server) = server {
                movement_speed.adopt_server_sprinting(server.sprinting);
                if let Some(sprinting) = server.sprinting
                    && physics.unrecorded_live_sprinting().is_some()
                {
                    movement_speed.record_live_sprinting(sprinting);
                }
                self.controls
                    .adopt_server_flags(server.sprinting, server.sneaking);
            }
            let retain_sprint = physics
                .retains_swim_sprint(world)
                .unwrap_or_else(|_| physics.mode() == sim::MovementMode::Swimming);
            let movement_override =
                frame.movement_override && active && !frame.input_authority_released;
            let sprint_direction = if movement_override {
                [0.0, movement[0].hypot(movement[1])]
            } else {
                movement
            };
            let got_off = std::mem::take(&mut self.got_off);
            let controlled = self.controls.update(ControlObservation {
                now,
                resolved_movement: frame.resolved_movement,
                forward: sprint_direction[1],
                sideways: sprint_direction[0],
                touch_input: input_mode == protocol::PlayerInputMode::Touch,
                sprint_pressed: sprint.pressed,
                sprint_held: sprint.held,
                sneak_pressed: sneak.pressed,
                sneak_held: sneak.held,
                toggle_sprint: frame.toggle_sprint,
                always_sprint: active && always_sprint,
                toggle_sneak: frame.toggle_sneak,
                sprint_blocked: facts.sprint_blocked || self.controls.stamina_blocked(),
                hunger_fraction: facts.hunger_fraction,
                sprint_start_blocked: facts.sprint_start_blocked,
                flying: physics.mode() == sim::MovementMode::Flying,
                in_water: physics.in_water() || physics.mode() == sim::MovementMode::Swimming,
                mounted: facts.ride.is_some() || got_off,
                retain_sprint,
                hold_sneak: !active && input_mode.persists_sneak(),
            });
            let mut input = physics_movement_input(
                movement,
                yaw,
                active,
                jump.held,
                controlled.sneaking && !facts.input_locks.blocks(ClientInputLock::Sneak),
                controlled.sprint_request,
                frame.item_use_modifier,
            );
            if retain_sprint || movement_override {
                input.sprinting = controlled.sprint_request;
            }
            if !active {
                input.sneaking =
                    controlled.sneaking && !facts.input_locks.blocks(ClientInputLock::Sneak);
            }
            input.immobile = facts.immobile;
            input.fly_up_slow = active && fly_up_slow.held;
            input.fly_down_slow = active && fly_down_slow.held;
            input.vertical_physics = facts.vertical_physics;
            input.push_towards_closest_space = facts.push_towards_closest_space;
            input.movement_speed = movement_speed.requested_prediction_speed(input.sprinting);
            let liquid = movement_speed.liquid();
            input.underwater_movement_speed = liquid.underwater;
            input.lava_movement_speed = liquid.lava;
            requested_speed = input.movement_speed;
            physics.advance_with_speed_updates(
                delta,
                input,
                PhysicsSampleContext {
                    // The router has already quarantined stale controls. A new key in
                    // the same frame as a binding change can still be held here.
                    keyboard_look: if active {
                        frame.keyboard_look
                    } else {
                        Default::default()
                    },
                    touch_auto_jump: frame.touch_auto_jump
                        && frame.touch_steering
                        && !frame.resolved_movement
                        && !movement_override
                        && active
                        && !frame.input_authority_released
                        && input_mode == protocol::PlayerInputMode::Touch,
                    movement_speed_attribute,
                    pitch: frame.pitch,
                    head_yaw,
                    camera_orientation: frame.camera_orientation,
                    input_mode,
                    raw_move_vector: raw_movement,
                    analogue_move_vector: analogue_movement,
                    mode_intent: ModeIntent {
                        movement_override,
                        spectator: facts.spectator,
                        no_clip: facts.no_clip,
                        ride: facts.ride,
                        mount_unique_id: facts.mount_unique_id,
                        ride_seat: facts.ride_seat,
                        vehicle: facts.vehicle,
                        vehicle_controlled_locally: facts.vehicle_controlled_locally,
                        jump_leaves_mount,
                        can_fly: facts.can_fly,
                        flight: facts.flight,
                        ability_sequence: facts.ability_sequence,
                        fly_speed: facts.fly_speed,
                        vertical_fly_speed: facts.vertical_fly_speed,
                        creative_flight: facts.creative_flight,
                        elytra_ready: facts.elytra_ready,
                        instabuild: facts.instabuild,
                        can_stand_on_snow: facts.can_stand_on_snow,
                        depth_strider: facts.depth_strider,
                        soul_speed: facts.soul_speed,
                        swift_sneak: facts.swift_sneak,
                        swim_hunger_blocked: facts.swim_hunger_blocked,
                        sprint_blocked: facts.sprint_blocked
                            || (self.controls.stamina_blocked()
                                && physics.mode() != sim::MovementMode::Flying),
                        sprint_start_blocked: facts.sprint_start_blocked,
                        stop_sprinting: controlled.stop_sprinting,
                    },
                    ride_seats: facts.ride_seats,
                    release_use_modifier: movement_ticker.release_use_modifier(),
                    input: super::TickInput {
                        movement_buttons: filtered_movement_buttons(
                            frame.movement_buttons,
                            facts.input_locks,
                        ),
                        jump,
                        sneak,
                        fly_up_slow,
                        fly_down_slow,
                        locks: facts.input_locks,
                        terrain_wait: None,
                        sprint_down: controlled.sprint_down,
                        kept_sprint: false,
                        sneak_down: input.sneaking,
                        touch_descend_held: (input_mode == protocol::PlayerInputMode::Touch)
                            .then_some(self.touch_sneak_held),
                        // A gamepad's sneak control is vanilla's toggle-sneak
                        // control under either sneak setting.
                        sneak_toggle_down: (controlled.sneak_toggles
                            || input_mode == protocol::PlayerInputMode::GamePad)
                            && sneak.held,
                        server_sprinting: physics.unrecorded_live_sprinting(),
                        server_sneaking: server.and_then(|flags| flags.sneaking),
                        server_mode: None,
                        server_pose_flags: None,
                        server_spinning: None,
                    },
                },
                if has_speed_history {
                    movement_speed.pending_updates()
                } else {
                    &[]
                },
                world,
                movement_effects,
                camera,
            )
        };
        if let Some(sample) = frame.samples.last() {
            self.touch_sprint_steering = match (sample.input.sprint_down, always_sprint) {
                (false, _) => TouchSprintSteering::Off,
                (true, true) => TouchSprintSteering::Forward,
                (true, false) => TouchSprintSteering::ForwardAndBackward,
            };
            if let Some(mount) = facts.mount_runtime_id
                && frame.ride_ended
            {
                self.pending_dismount.get_or_insert(PendingDismount {
                    session: movement_ticker.session_generation,
                    mount,
                    trigger: ClientInputLock::Jump,
                    client_places: facts.client_places_dismount(),
                });
            }
            self.controls
                .adopt_tick_sprinting(sample.processed.sprinting);
            if let Some(speed) = physics.latest_movement_speed() {
                movement_speed.adopt_recorded_speed(speed);
            } else {
                movement_speed.set_sprinting(sample.processed.sprinting);
            }
        }
        super::control_trace::trace_physics_frame(
            movement_ticker.session_generation,
            now,
            requested_speed,
            movement_speed.current(),
            &frame,
        );
        let blocker = frame.blocked.as_ref().map(ToString::to_string);
        if frame.dropped_ticks != 0 {
            // Time starvation keeps the retained samples contiguous and monotonic,
            // so the outbound stream remains a valid 20 Hz sequence and the server
            // can still reconcile it. Record the stall instead of permanently
            // revoking authority over a load symptom; a live Venity session died
            // exactly here when join-time streaming stalls dropped seven of
            // fifteen due ticks.
            debug!(
                due = frame.due_ticks,
                dropped = frame.dropped_ticks,
                "local physics dropped excess catch-up ticks"
            );
        }
        let authority_fault = physics_authority_fault_for_frame(&frame);
        if blocker != self.previous_blocker {
            if authority_fault.is_none()
                && let Some(blocker) = blocker.as_deref()
            {
                debug!(%blocker, "local physics is waiting for collision data or a bounded query");
            }
            self.previous_blocker = blocker;
        }
        if let Some(fault) = authority_fault
            && movement_ticker.physics_is_authorized()
        {
            movement_ticker.record_physics_fault(fault);
            physics.deactivate();
            return SpanEnd::Failed;
        }
        // The effect history already ends at the last tick of this span, even while the
        // outbox is still admitting its first tick.
        let completed = frame.samples.last().map_or(0, |sample| sample.tick);
        let mut sprint_jumps = 0u32;
        for sample in frame.samples {
            if sample.processed.jump_initiated && sample.processed.sprinting {
                sprint_jumps += 1;
            }
            let admitted = if withhold_input {
                movement_ticker.withhold_respawn_input(sample)
            } else {
                let aim = assisted_aim.take().or(interaction_aim);
                let (before, _) = movement_effects.mining_tick(sample.tick, completed);
                movement_ticker.enqueue_completed_physics_at(sample, Some(now), aim, Some(before))
            };
            if let Err(fault) = admitted {
                debug!(?fault, "local Physics movement authority failed closed");
                physics.deactivate();
                return SpanEnd::Failed;
            }
        }
        self.controls.charge_sprint_jumps(sprint_jumps);
        if frame.blocked.is_none() {
            movement_effects.frame_remainder = Some(physics.tick_remainder());
        }
        if frame.ride_ended {
            SpanEnd::RideEnded
        } else {
            SpanEnd::Ran
        }
    }

    /// Retains riding input even when transport admission pauses physics, preserving server links.
    pub fn observe_dismount(&mut self, frame: &PhysicsFrameInput, session: u64) {
        if frame.facts.ride.is_none() {
            self.pending_dismount = None;
            return;
        }
        // A boat maps both jump and sneak to dismount. A jump that leaves another mount ends its
        // ride with the jumping tick instead.
        // A press counts through whichever pressed button its locks still allow.
        let boat = frame.facts.ride == Some(super::RideKind::Boat);
        let allowed = |lock| !frame.facts.input_locks.blocks(lock);
        let trigger = [
            (boat && frame.jump.pressed, ClientInputLock::Jump),
            (frame.sneak.pressed, ClientInputLock::Sneak),
        ]
        .into_iter()
        .find(|(pressed, lock)| *pressed && allowed(*lock))
        .map(|(_, lock)| lock);
        let mount = frame
            .facts
            .ride
            .and(frame.facts.mount_runtime_id)
            .filter(|mount| *mount != 0)
            .filter(|_| frame.active && !frame.input_authority_released && frame.hold.is_none())
            .map(|mount| (session, mount));
        // A retained press survives later frames on the same mount, whichever button made it.
        if self
            .pending_dismount
            .map(|pending| (pending.session, pending.mount))
            != mount
        {
            self.pending_dismount = None;
        }
        // Who places the player can change while the press waits.
        if let Some(pending) = &mut self.pending_dismount {
            pending.client_places = frame.facts.client_places_dismount();
        }
        if let (Some(trigger), Some((session, mount))) = (trigger, mount)
            && allowed(ClientInputLock::Dismount)
        {
            self.pending_dismount = Some(PendingDismount {
                session,
                mount,
                trigger,
                client_places: frame.facts.client_places_dismount(),
            });
        }
    }
}

/// Filters digital directions independently of raw and analogue device vectors.
fn filtered_movement_buttons(
    buttons: semantic_input::MovementButtons,
    locks: protocol::ClientInputLocks,
) -> semantic_input::MovementButtons {
    let forward_locked = locks.blocks(ClientInputLock::MoveForward);
    let left_locked = locks.blocks(ClientInputLock::MoveLeft);
    let right_locked = locks.blocks(ClientInputLock::MoveRight);
    // A diagonal with one locked side presses the plain button of its other side.
    let forward = buttons.forward
        || (buttons.forward_left && left_locked)
        || (buttons.forward_right && right_locked);
    semantic_input::MovementButtons {
        forward: forward && !forward_locked,
        backward: buttons.backward && !locks.blocks(ClientInputLock::MoveBackward),
        left: (buttons.left || (buttons.forward_left && forward_locked)) && !left_locked,
        right: (buttons.right || (buttons.forward_right && forward_locked)) && !right_locked,
        forward_left: buttons.forward_left && !forward_locked && !left_locked,
        forward_right: buttons.forward_right && !forward_locked && !right_locked,
    }
}

//! Selects the simulated locomotion mode (flight, glide, swim, crawl) each tick.
//!
//! The chosen mode feeds simulation and mode edges. Flight requests remain
//! separate from effective flight when an ability layer fixes its value.

use client_world::game_mode_capabilities::FlightAuthority;
use sim::{CollisionWorld, MovementMode, SneakProfile, Vec3, WorldQueryError, pose_fits};

mod sprint_trigger;
mod swimming_trigger;

/// Decremented before checking the next press, so ticks one through six qualify.
const FLY_TRIGGER_TICKS: u8 = 7;
/// Gliding ticks after which a fresh jump press ends the glide without Instabuild,
/// and held jump makes an Instabuild glide climb.
const GLIDE_CANCEL_TICKS: u32 = 11;
/// Squared move vector below which a swimmer under a sneak-high ceiling crouches instead.
const MIN_SWIM_INPUT_SQUARED: f32 = 0.499_999_97;

/// What the local player is mounted on; only the steering-relevant classes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RideKind {
    /// Jump-charge mounts: horse, donkey, mule and undead horses.
    Horse,
    Boat,
    Minecart,
    /// Item-steered or otherwise server-driven mounts (pig, strider, and the rest).
    Other,
}

impl RideKind {
    /// Uses the actor's admitted native class, including a custom entity's base.
    #[must_use]
    pub const fn from_native_class(class: assets::facts::entity::NativeEntityClass) -> Self {
        use assets::facts::entity::NativeEntityClass;
        match class {
            NativeEntityClass::Boat => Self::Boat,
            NativeEntityClass::Minecart => Self::Minecart,
            NativeEntityClass::Horse => Self::Horse,
            _ => Self::Other,
        }
    }
}

/// Render-frame facts the tick-level selector cannot derive from simulation.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ModeIntent {
    /// The supplied control vector already resolves sprint against its movement direction.
    pub movement_override: bool,
    /// Spectator flight stays active independently of the ordinary flight toggle.
    pub spectator: bool,
    /// Terrain collision is independent of the selected travel mode.
    pub no_clip: bool,
    /// The mount the player currently rides, if any.
    pub ride: Option<RideKind>,
    /// Identity of that mount, whose change is the player getting on another one.
    pub mount_unique_id: Option<i64>,
    /// Feet position of the rider's seat on that mount, when the mount's placement is known.
    pub ride_seat: Option<[f32; 3]>,
    /// The boat the player steers, which the client predicts.
    pub vehicle: Option<super::vehicle::SteeredVehicle>,
    /// The mounted vehicle selects this local player as its controller.
    pub vehicle_controlled_locally: bool,
    /// A riding tick the player jumps in is its last on the mount.
    pub jump_leaves_mount: bool,
    /// Abilities permit flight.
    pub can_fly: bool,
    /// Effective flight value and authority retained from the winning ability layer.
    pub flight: FlightAuthority,
    /// Arrival order of the server ability update behind `flight`.
    pub ability_sequence: Option<u64>,
    /// Ability flight speed, when the server sent a usable one.
    pub fly_speed: Option<f64>,
    pub vertical_fly_speed: Option<f64>,
    /// Game mode is creative, which selects the stronger hover damping.
    pub creative_flight: bool,
    /// An unbroken elytra is equipped in the chest slot.
    pub elytra_ready: bool,
    /// The Instabuild ability, which keeps a jump press from ending a glide.
    pub instabuild: bool,
    /// Leather boots let the wearer stand on powder snow, which then also ends
    /// a glide and climbs like a ladder.
    pub can_stand_on_snow: bool,
    /// Boot enchantment levels the simulator reads.
    pub depth_strider: u8,
    pub soul_speed: u8,
    /// Leggings enchantment that raises the sneak/crawl input multiplier.
    pub swift_sneak: u8,
    /// Native sprint-stop request caused by unavailable/low hunger without flight permission.
    pub swim_hunger_blocked: bool,
    pub sprint_blocked: bool,
    pub sprint_start_blocked: bool,
    /// A user setting explicitly ended the sprint latch.
    pub stop_sprinting: bool,
}

/// Per-tick simulation facts read before the tick runs.
#[derive(Debug, Clone, Copy)]
pub(super) struct ModeObservation {
    pub feet: Vec3,
    pub on_ground: bool,
    pub in_water: bool,
    pub sprinting: bool,
    pub sprint_blinded: bool,
    pub sprint_down: bool,
    pub input_mode: protocol::PlayerInputMode,
    /// Previous tick displacement requested before collision clipping.
    pub requested_movement: Vec3,
    pub move_sideways: f32,
    pub move_forward: f32,
    pub sneaking: bool,
    pub pitch: f32,
    pub yaw: f32,
    /// Retained pre-tick pose offset, shared with swimming steering and replay.
    pub liquid_attach_height: f32,
    /// The preceding pose's liquid body probe, shared with this tick's travel input.
    pub liquid_contact_height: Option<f64>,
    /// A fresh jump press arrived this tick.
    pub jump_edge: bool,
    /// Jump state sent as `JumpDown` this tick, which the flight double-tap reads.
    pub jump_down: bool,
    /// Held touch button that sends `ChangeHeight` in ordinary flight.
    pub touch_descend_down: bool,
    /// A Riptide spin was active before this tick.
    pub spinning: bool,
}

/// One tick's selected mode plus whether a low ceiling forces the sneak pose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ModeChoice {
    /// This tick has ordinary walking controls and a surface that permits a ledge jump.
    pub can_auto_jump: bool,
    pub mode: MovementMode,
    /// Set on a flight toggle tick, whose physics keep the preceding flight state.
    pub travel_mode: Option<MovementMode>,
    pub sneaking: bool,
    pub forced_sneak: bool,
    pub sprinting: bool,
    /// A local start runs before any stop on this tick.
    pub start_sprinting: bool,
    /// The sprint started on this tick also stopped on it.
    pub refused_sprint: bool,
    /// The glide started on this tick also stopped on it.
    pub refused_glide: bool,
    /// The double-tap requested starting (true) or stopping (false) flight this tick.
    pub flight_request: Option<bool>,
    /// Instabuild jump input pushes this tick's glide upward.
    pub glide_ascent: bool,
}

/// What the player asks of this tick's pose before the space around them is considered.
#[derive(Debug, Clone, Copy)]
struct PoseRequest {
    swimming: bool,
    sneak: bool,
    /// Spinning, gliding and free movement ignore the space.
    unconfined: bool,
}

#[derive(Debug, Clone, Copy)]
struct PoseChoice {
    sneaking: bool,
    forced_sneak: bool,
    crawling: bool,
    swimming: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum FlightControl {
    #[default]
    Jump,
    ChangeHeight,
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct ModeTracker {
    mode: MovementMode,
    /// Accepted pose flags can coexist with each other and with flight.
    poses: super::PoseFlags,
    /// Effective flight ability, independent of whether a mount owns travel.
    flying: bool,
    /// The mount ridden on the previous tick.
    mount_unique_id: Option<i64>,
    last_flight: FlightAuthority,
    last_ability_sequence: Option<u64>,
    /// `Jumping` sent on the previous tick; a flight press needs it clear, and
    /// a wet non-swimmer's sprint stops on it.
    previous_jumping: bool,
    /// The previous tick started in flight, whose travel leaves no jump behind.
    previous_flight: bool,
    sprinting: bool,
    sneaking: bool,
    /// Swift Sneak level the next move vector uses, sampled only while already sneaking or
    /// crawling, so the first slowed tick keeps the plain factor.
    pose_swift_sneak: u8,
    previous_feet: Option<Vec3>,
    sprint_trigger: sprint_trigger::SprintTrigger,
    /// The two controls share one window, but a pair must use the same control.
    fly_countdown: u8,
    fly_control: FlightControl,
    fly_window_opened_in_touch_flight: bool,
    previous_touch_descend_down: bool,
    /// Consecutive gliding ticks, including the one that started the glide.
    fall_fly_ticks: u32,
    /// A liquid stop released the latched sprint request. Until sprint restarts,
    /// only a held, toggled or automatic sprint control requests it.
    sprint_request_released: bool,
    /// Level sneaking dimensions; a session constant that resets keep.
    sneak_profile: SneakProfile,
    /// The level predates crawling through low gaps; a session constant that resets keep.
    crawl_unavailable: bool,
}

impl ModeTracker {
    /// Adopts actor-owned modes and controls.
    pub(super) fn adopt_actor_flags(&mut self, flags: client_world::MovementFlagUpdate) {
        let mut poses = self.pose_flags();
        for (flag, mode) in [
            (flags.gliding, MovementMode::Gliding),
            (flags.swimming, MovementMode::Swimming),
            (flags.crawling, MovementMode::Crawling),
        ] {
            if let Some(value) = flag {
                poses.set(mode, value);
            }
        }
        self.adopt_pose_flags(poses);
        self.restore_controls(
            flags.sprinting.unwrap_or(self.sprinting()),
            flags.sneaking.unwrap_or(self.sneaking()),
        );
    }

    /// Clears pose state while keeping the level's pose rules.
    pub(super) fn reset(&mut self) {
        *self = Self {
            sneak_profile: self.sneak_profile,
            crawl_unavailable: self.crawl_unavailable,
            ..Self::default()
        };
    }

    /// Installs the pose rules selected by the level's base game version.
    pub(super) fn set_base_game_version(&mut self, version: Option<[u16; 3]>) {
        self.sneak_profile = SneakProfile::for_base_game_version(version);
        self.crawl_unavailable = !sim::crawls_in_low_spaces(version);
    }

    /// Returns the level profile retained across movement-state resets.
    pub(super) const fn sneak_profile(&self) -> SneakProfile {
        self.sneak_profile
    }

    pub(super) const fn mode(&self) -> MovementMode {
        self.mode
    }

    /// Returns the independent flags used by pose triggers and frame captures.
    pub(super) const fn pose_flags(&self) -> super::PoseFlags {
        self.poses
    }

    /// Applies raw pose flags while preserving mount travel and flight.
    pub(super) fn adopt_pose_flags(&mut self, poses: super::PoseFlags) {
        self.poses = poses;
        if matches!(self.mode, MovementMode::Flying | MovementMode::Riding) {
            return;
        }
        self.mode = if poses.gliding {
            MovementMode::Gliding
        } else if poses.swimming {
            MovementMode::Swimming
        } else if poses.crawling {
            MovementMode::Crawling
        } else {
            MovementMode::Walking
        };
    }

    /// Returns the accepted flight ability even while riding selects another travel mode.
    pub(super) const fn flying(&self) -> bool {
        self.flying
    }

    pub(super) const fn fall_fly_ticks(&self) -> u32 {
        self.fall_fly_ticks
    }

    /// Measures the next sprint decision from where `live` last made one.
    pub(super) fn keep_sprint_origin(&mut self, live: &Self) {
        self.previous_feet = live.previous_feet;
    }

    /// Sets the glide counter, which vanilla keeps in its own component.
    pub(super) fn set_glide_counter(&mut self, ticks: u32) {
        self.fall_fly_ticks = ticks;
    }

    pub(super) fn contact_height(&self) -> f64 {
        if self.poses.horizontal() {
            sim::PLAYER_WIDTH
        } else {
            self.mode.hitbox_height(self.sneaking, self.sneak_profile)
        }
    }

    /// The compact spin body's height while spinning, as the simulator's
    /// hitbox uses, and the pose's contact height otherwise. Liquid sensing
    /// and anchor recovery read it.
    pub(super) fn spin_aware_contact_height(&self, spinning: bool) -> f64 {
        if spinning {
            sim::PLAYER_WIDTH
        } else {
            self.contact_height()
        }
    }

    pub(super) const fn sneaking(&self) -> bool {
        self.sneaking
    }

    pub(super) const fn sprinting(&self) -> bool {
        self.sprinting
    }

    /// Move vector factor for the coming tick, which must be read before `select`.
    ///
    /// Vanilla slows the vector before it updates the pose, so the held control counts at once
    /// but a finished crouch or crawl still slows one more tick. Water exempts from the tick
    /// that starts in it, so `in_water` is asked only where a pose would slow the player.
    pub(super) fn pose_speed_factor(
        &self,
        sneak_control: bool,
        in_water: impl FnOnce() -> bool,
    ) -> f32 {
        let exempt =
            matches!(self.mode, MovementMode::Flying | MovementMode::Riding) || self.poses.swimming;
        if !exempt && (sneak_control || self.sneaking || self.poses.crawling) && !in_water() {
            sim::sneak_factor(self.pose_swift_sneak)
        } else {
            1.0
        }
    }

    pub(super) fn restore_controls(&mut self, sprinting: bool, sneaking: bool) {
        self.sprinting = sprinting;
        self.sneaking = sneaking;
        self.sprint_request_released &= !sprinting;
    }

    /// Retains controls after frozen travel clears the jumping state.
    pub(super) fn record_controls(&mut self, input: sim::MovementInput, sneak_down: bool) {
        self.previous_jumping = input.jumping && !input.immobile;
        self.sprint_trigger
            .record_controls(input.processed_controls().move_vector[1] as f32, sneak_down);
    }

    /// Sprint request for a replayed tick that ran live from `sprinting_live` with `requested`.
    ///
    /// Vanilla replays the sprint decision from the flag the replayed tick starts with. A sprint
    /// that is on continues without a request, and only the sprint control or a double tap
    /// starts one, so the live request stands only where the tick starts as it did live.
    pub(super) const fn replay_sprint_request(
        &self,
        sprinting_live: bool,
        requested: bool,
    ) -> bool {
        if self.sprinting == sprinting_live {
            requested
        } else {
            self.sprinting
        }
    }

    /// Restores a retained authoritative mode override during correction replay.
    pub(super) fn restore_mode(&mut self, mode: MovementMode) {
        if mode != MovementMode::Gliding {
            self.fall_fly_ticks = 0;
        }
        self.mode = mode;
        self.poses.set(mode, true);
    }

    /// Picks this tick's mode.
    pub(super) fn select(
        &mut self,
        intent: ModeIntent,
        observed: ModeObservation,
        world: &(impl CollisionWorld + ?Sized),
    ) -> Result<ModeChoice, WorldQueryError> {
        self.pose_swift_sneak = if self.sneaking || self.poses.crawling {
            intent.swift_sneak
        } else {
            0
        };
        // Moving straight from one mount to another gets on the second.
        let boarded =
            intent.mount_unique_id.is_some() && intent.mount_unique_id != self.mount_unique_id;
        self.mount_unique_id = intent.mount_unique_id;
        if intent.spectator {
            let sprint = self.sprint_trigger.select(
                self.sprinting,
                self.previous_feet,
                intent,
                true,
                observed,
            );
            self.sprinting = sprint.sustained;
            if !self.sprinting {
                self.sprint_trigger.clear_latch();
            }
            self.mode = MovementMode::Flying;
            self.poses = Default::default();
            self.flying = true;
            self.previous_flight = true;
            self.last_flight = intent.flight;
            self.last_ability_sequence = intent.ability_sequence;
            self.fly_countdown = 0;
            self.previous_touch_descend_down = observed.input_mode
                == protocol::PlayerInputMode::Touch
                && observed.touch_descend_down;
            self.fall_fly_ticks = 0;
            self.previous_feet = Some(observed.feet);
            self.sneaking = false;
            return Ok(ModeChoice {
                can_auto_jump: false,
                mode: self.mode,
                travel_mode: None,
                sneaking: false,
                forced_sneak: false,
                sprinting: self.sprinting,
                start_sprinting: sprint.started,
                refused_sprint: sprint.started && !self.sprinting,
                refused_glide: false,
                flight_request: None,
                glide_ascent: false,
            });
        }
        // Every ability update overwrites local flight, even when it repeats the previous value.
        let server_update = intent.flight != self.last_flight
            || intent.ability_sequence != self.last_ability_sequence;
        // Getting on ends ordinary flight before the double tap reads it; a higher layer's
        // value stands.
        let held_flight = if boarded && matches!(intent.flight, FlightAuthority::Mutable(_)) {
            false
        } else if server_update {
            intent.flight.is_flying()
        } else {
            self.flying
        };
        let jumped = self.previous_jumping && !self.previous_flight;
        self.previous_flight = held_flight;
        let fly_toggle = self.fly_trigger(intent, held_flight, observed);
        let flight_request = fly_toggle.then_some(!held_flight);
        self.flying = match intent.flight {
            FlightAuthority::Fixed(value) => value,
            FlightAuthority::Mutable(server_flying) => {
                (intent.can_fly || server_flying) && held_flight != fly_toggle
            }
        };
        if intent.ride.is_some() {
            let sprint = self.sprint_trigger.select(
                self.sprinting,
                self.previous_feet,
                intent,
                held_flight,
                observed,
            );
            self.last_flight = intent.flight;
            self.last_ability_sequence = intent.ability_sequence;
            self.mode = MovementMode::Riding;
            self.poses.gliding = false;
            self.poses.swimming = false;
            // The mounted sneak producer stops an accepted crawl.
            self.poses.crawling = false;
            self.sprinting = sprint.sustained;
            if !self.sprinting {
                self.sprint_trigger.clear_latch();
            }
            self.sneaking = false;
            self.previous_feet = Some(observed.feet);
            self.fall_fly_ticks = 0;
            return Ok(ModeChoice {
                can_auto_jump: false,
                mode: MovementMode::Riding,
                travel_mode: None,
                sneaking: false,
                forced_sneak: false,
                sprinting: self.sprinting,
                start_sprinting: sprint.started,
                refused_sprint: sprint.started && !self.sprinting,
                refused_glide: false,
                flight_request,
                glide_ascent: false,
            });
        }
        // Flight survives ground contact; server flight does not require MayFly.
        let flying = self.flying;
        let sampled = sim::Simulator::default().movement_environment_with_liquid_contact(
            observed.feet,
            if self.poses.horizontal() {
                MovementMode::Crawling
            } else {
                self.mode
            },
            self.sneaking,
            self.sneak_profile,
            observed.liquid_contact_height,
            world,
        )?;
        // After a liquid stop, a stale latched request cannot restart the sprint.
        // Native samples the sprint button state each tick; presses between ticks
        // do not accumulate.
        let fresh_request = observed.sprint_down;
        let observed = ModeObservation {
            in_water: sampled.value.in_water,
            sprinting: observed.sprinting && (fresh_request || !self.sprint_request_released),
            ..observed
        };
        // The sprint trigger runs before the swim trigger and keeps the previous actor
        // sprint flag while its previous swimming pose still contacts water; once that
        // pose leaves the water, the same intent stops the sprint.
        let sprint = self.sprint_trigger.select(
            self.sprinting,
            self.previous_feet,
            intent,
            held_flight,
            observed,
        );
        let swim_retains = self.poses.swimming && observed.in_water;
        let sprinting = sprint.sustained || (swim_retains && (self.sprinting || sprint.started));
        let liquid_stop = self.liquid_sprint_stop(observed.in_water, jumped);
        let stopped = liquid_stop || !sprinting;
        if stopped {
            self.sprint_trigger.clear_latch();
        }
        self.previous_feet = Some(observed.feet);
        // The swim trigger reads the sprint intent before the stop request applies.
        let observed = ModeObservation {
            sprinting,
            ..observed
        };
        // A fresh jump press deploys the elytra even while rising; once the glide
        // has lasted long enough, another press ends it unless Instabuild is
        // granted. Water, ground, flight and climbable feet end it too, including
        // on the tick it would start. The ticks of a glide the server just ended still
        // count, so a press on the next tick starts a glide and ends it at once.
        let may_glide = !flying
            && intent.elytra_ready
            && !observed.on_ground
            && !observed.in_water
            && (self.poses.gliding || observed.jump_edge)
            && !feet_end_glide(world, observed.feet, intent.can_stand_on_snow)?;
        let outlasted = !intent.instabuild && self.fall_fly_ticks >= GLIDE_CANCEL_TICKS;
        let gliding = may_glide && !(observed.jump_edge && outlasted);
        let refused_glide = may_glide && !gliding && !self.poses.gliding;
        // Flight only keeps a swim from starting.
        let swimming = (self.poses.swimming || !held_flight)
            && swimming_trigger::select(
                self.poses.swimming,
                sprint.released,
                self.contact_height(),
                intent,
                observed,
                world,
            )?;
        let pose = self.select_pose(
            PoseRequest {
                swimming,
                // Unlike the travel, the sneak reads the flight the tick asks for.
                sneak: observed.sneaking && held_flight == fly_toggle,
                unconfined: observed.spinning || intent.no_clip || (self.poses.gliding && gliding),
            },
            observed,
            world,
        )?;
        let poses = super::PoseFlags {
            gliding,
            swimming: pose.swimming,
            crawling: pose.crawling,
        };
        let mode_for = |flying| {
            if flying {
                MovementMode::Flying
            } else if gliding {
                MovementMode::Gliding
            } else if pose.swimming {
                MovementMode::Swimming
            } else if pose.crawling {
                MovementMode::Crawling
            } else {
                MovementMode::Walking
            }
        };
        let mode = mode_for(flying);
        let travel_mode =
            (flying == !held_flight && flight_request.is_some()).then(|| mode_for(held_flight));
        self.last_flight = intent.flight;
        self.last_ability_sequence = intent.ability_sequence;
        // Holding jump climbs instead once the glide has outlasted its cancel window.
        let glide_ascent = gliding
            && intent.instabuild
            && observed.jump_down
            && self.fall_fly_ticks >= GLIDE_CANCEL_TICKS;
        // The first tick without a glide resets the count.
        self.fall_fly_ticks = match (self.poses.gliding, poses.gliding) {
            (true, true) => self.fall_fly_ticks.saturating_add(1),
            (false, true) => 1,
            _ => 0,
        };
        self.poses = poses;
        self.mode = mode;
        self.sneaking = pose.sneaking;
        self.sprinting = sprinting
            && !liquid_stop
            && !matches!(mode, MovementMode::Crawling | MovementMode::Riding);
        self.sprint_request_released =
            (self.sprint_request_released || liquid_stop) && !self.sprinting;
        Ok(ModeChoice {
            can_auto_jump: mode.is_walking()
                && travel_mode.is_none()
                && !intent.no_clip
                && !observed.sneaking
                && !pose.sneaking
                && !observed.spinning
                && !sampled.value.in_water
                && !sampled.value.in_lava
                && !sampled.value.on_climbable
                && !sampled.value.in_scaffolding
                && !sampled.value.in_powder_snow
                && !sampled.value.in_cobweb
                && sampled.value.surface_response != sim::SurfaceResponse::Honey,
            mode,
            travel_mode,
            sneaking: pose.sneaking,
            forced_sneak: pose.forced_sneak,
            sprinting: self.sprinting,
            start_sprinting: sprint.started,
            refused_sprint: sprint.started && stopped,
            refused_glide,
            flight_request,
            glide_ascent,
        })
    }

    /// Chooses the sneaking, crawling and swimming flags from the tallest pose that fits.
    ///
    /// A space too low to stand in forces a pose but never ends one that still fits, so the
    /// sneak flag can outlive its control there.
    fn select_pose(
        &self,
        request: PoseRequest,
        observed: ModeObservation,
        world: &(impl CollisionWorld + ?Sized),
    ) -> Result<PoseChoice, WorldQueryError> {
        let kept = PoseChoice {
            sneaking: self.sneaking,
            forced_sneak: false,
            crawling: self.poses.crawling,
            swimming: request.swimming,
        };
        let was_swimming = self.poses.swimming;
        if request.unconfined || self.fits(world, observed.feet, MovementMode::Walking, false)? {
            return Ok(PoseChoice {
                sneaking: request.sneak,
                crawling: false,
                ..kept
            });
        }
        if self.fits(world, observed.feet, MovementMode::Walking, true)? {
            let forced = PoseChoice {
                sneaking: true,
                forced_sneak: true,
                crawling: false,
                ..kept
            };
            let speed_squared = observed.move_sideways * observed.move_sideways
                + observed.move_forward * observed.move_forward;
            return Ok(if self.poses.crawling || !was_swimming {
                forced
            } else if speed_squared < MIN_SWIM_INPUT_SQUARED {
                PoseChoice {
                    swimming: false,
                    ..forced
                }
            } else {
                kept
            });
        }
        if self.crawl_unavailable
            || !self.fits(world, observed.feet, MovementMode::Crawling, false)?
            || (was_swimming && observed.in_water)
        {
            return Ok(PoseChoice {
                sneaking: self.sneaking || request.sneak,
                ..kept
            });
        }
        Ok(PoseChoice {
            crawling: !observed.in_water,
            swimming: observed.in_water,
            ..kept
        })
    }

    /// Native sprint intent's liquid stop request, applied after any start on the
    /// same tick. It reads the preceding swimming flag and jump state with this
    /// tick's body-water contact: a swimmer whose body left the water stops, and so
    /// does a wet non-swimmer who `jumped` on the previous tick. A tick that starts
    /// in flight clears the jumping state, also when it ends the flight.
    fn liquid_sprint_stop(&self, in_water: bool, jumped: bool) -> bool {
        if self.poses.swimming {
            !in_water
        } else {
            in_water && jumped
        }
    }

    /// Whether `mode` fits at `feet` with this level's sneaking dimensions.
    pub(super) fn fits(
        &self,
        world: &(impl CollisionWorld + ?Sized),
        feet: Vec3,
        mode: MovementMode,
        sneaking: bool,
    ) -> Result<bool, WorldQueryError> {
        pose_fits(world, feet, mode, sneaking, self.sneak_profile)
    }

    /// A completed wait tick still uses one tick of the ordinary touch flight window.
    pub(super) fn wait_flight_tick(&mut self) {
        if self.fly_window_opened_in_touch_flight {
            self.fly_countdown = self.fly_countdown.saturating_sub(1);
        }
    }

    /// Counts rising edges on fixed ticks. Jump wins a tie, but both controls count as held.
    fn fly_trigger(&mut self, intent: ModeIntent, flying: bool, observed: ModeObservation) -> bool {
        self.fly_countdown = self.fly_countdown.saturating_sub(1);
        let touch = observed.input_mode == protocol::PlayerInputMode::Touch;
        let descend_down = touch && observed.touch_descend_down;
        let descend_pressed = descend_down && !self.previous_touch_descend_down;
        // Keep the held state through takeoff so a held crouch cannot become a fresh press.
        self.previous_touch_descend_down = descend_down;
        let control = if observed.jump_down
            && !self.previous_jumping
            && (flying || (intent.can_fly && intent.ride.is_none()))
        {
            FlightControl::Jump
        } else if flying && intent.ride.is_none() && descend_pressed {
            FlightControl::ChangeHeight
        } else {
            return false;
        };
        if self.fly_countdown == 0 || self.fly_control != control {
            self.fly_countdown = FLY_TRIGGER_TICKS;
            self.fly_control = control;
            self.fly_window_opened_in_touch_flight = touch && flying && intent.ride.is_none();
            return false;
        }
        self.fly_countdown = 0;
        true
    }
}

/// Whether the block at the feet ends a glide: anything climbable, or powder
/// snow for a wearer who can stand on it.
fn feet_end_glide(
    world: &(impl CollisionWorld + ?Sized),
    feet: Vec3,
    can_stand_on_snow: bool,
) -> Result<bool, WorldQueryError> {
    let block = [feet.x, feet.y, feet.z].map(|axis| axis.floor());
    if block
        .iter()
        .any(|axis| !axis.is_finite() || *axis < f64::from(i32::MIN) || *axis > f64::from(i32::MAX))
    {
        return Err(WorldQueryError::CoordinateOutOfRange);
    }
    Ok(world
        .block_physics(block.map(|axis| axis as i32))?
        .primary()
        .flags
        .climbable_for(can_stand_on_snow))
}

#[cfg(test)]
mod tests;

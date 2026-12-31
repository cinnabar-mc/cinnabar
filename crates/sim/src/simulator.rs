mod boat;
mod boat_inside;
mod buoyancy;
mod collision;
mod controls;
mod depenetration;
mod effects;
mod environment;
mod fall;
mod flight;
mod geyser;
mod immobile;
mod input;
mod inside;
mod ledge;
mod met_shapes;
mod mode;
mod mount;
mod move_limits;
#[cfg(test)]
mod numeric_tests;
mod piston;
mod powder_snow;
mod raising_floor;
mod riptide;
pub use riptide::RiptideLaunch;
mod scaffolding;
pub use scaffolding::{descends_through_block, mover_collision_boxes_with_provenance};
mod spectator;
mod state;
mod travel;
mod water;

use crate::{
    Aabb, CollisionWorld, Vec3,
    math::{minecraft_cos, minecraft_sin},
};
use collision::{guard_sneak_edge, resolve_motion};
use environment::sample;
use met_shapes::{KeptShapes, MoveShapes};

pub use boat::{
    BoatBody, BoatBuoyancy, BoatPaddles, BoatRecord, BoatState, BoatTick, boat_paddle_power,
    tick_boat,
};
pub use buoyancy::FloatDecision;
pub use controls::{ControlledTickResult, ProcessedControls, sneak_factor};
pub use effects::{MovementEffects, VerticalPhysics};
pub use environment::MAX_BLOCK_SAMPLES_PER_TICK;
pub use input::{KeptBody, MovementInput};
pub use mode::{
    MovementMode, SNEAKING_HEIGHT_CHANGE_VERSION, SneakProfile, crawls_in_low_spaces, pose_fits,
};
pub use mount::{
    HorseAttributes, HorseBuoyancy, HorseInput, HorseState, HorseTick, MountBody, MountJump,
    MountTravel, tick_horse,
};
pub use state::{AxisCollisions, MovementEnvironment, PlayerState, SimulationError, TickResult};
pub use water::{sample_actor_liquid_submersion, sample_liquid_submersion, sample_water_head};

pub(crate) fn validate_player_state(state: &PlayerState) -> Result<(), SimulationError> {
    state::validate(state)
}

const DEFAULT_JUMP_HEIGHT: f32 = 0.42;
const DEFAULT_AIR_FRICTION: f64 = 0.91;
const NORMAL_GRAVITY_MULTIPLIER: f64 = 0.98;
pub const NORMAL_GRAVITY: f64 = 0.08;
/// Height of a player's network position above its feet.
pub const PLAYER_NETWORK_OFFSET: f32 = 1.62001;
const STEP_HEIGHT: f64 = 0.5625;
/// Player movement-speed attribute before any modifier.
pub const DEFAULT_MOVEMENT_SPEED: f64 = 0.1;
const DEFAULT_AIR_SPEED: f64 = 0.02;
/// Default `minecraft:underwater_movement` and `minecraft:lava_movement` value.
pub const DEFAULT_LIQUID_MOVEMENT_SPEED: f64 = 0.02;
/// Swimming with a dolphin boost doubles water travel speed.
const DOLPHIN_SWIM_SPEED_MULTIPLIER: f32 = 2.0;
// A boosted swimmer's speed scales by `level / 3 * 0.3 + 0.7` instead of Depth Strider's blend.
const BOOSTED_DEPTH_STRIDER_SCALE: f32 = 0.3;
const BOOSTED_SWIM_BASE_SCALE: f32 = 0.7;
/// One float step below `0.026_f32`, which rounds differently in the first airborne tick.
const SPRINT_AIR_SPEED: f64 = 0.025_999_999;
/// Native total/current sprint attribute modifier, applied once on sprint entry.
pub const SPRINT_SPEED_MULTIPLIER: f64 = 1.3;
const SNEAK_INPUT_MULTIPLIER: f64 = 0.3;
const CONSUMABLE_INPUT_MULTIPLIER: f64 = 0.1225;
const INPUT_IMPULSE_MULTIPLIER: f64 = 0.98;
const SPRINT_JUMP_IMPULSE: f64 = 0.2;
/// Simulator post-jump cooldown length in ticks. A consumed request sets
/// this and each subsequent tick decrements it; prediction replays rebuild
/// initiations against the same gate, so it is part of the public contract.
pub const JUMP_DELAY_TICKS: u8 = 10;
// Vanilla move finalization uses the f32 epsilon.
const COLLISION_EPSILON: f64 = f32::EPSILON as f64;
/// `bedsim v0.1.3` `ClimbSpeed`, vanilla's ladder ascent speed.
const CLIMB_SPEED: f64 = 0.2_f32 as f64;
/// Jump power scale for blocks that prevent jumping (honey).
const HONEY_JUMP_FACTOR: f32 = 0.6;
const SOUL_SAND_ACCELERATION_FRICTION: f32 = 1.225;
const GROUND_BASE_FRICTION: f32 = 0.546_000_06;
const DEPTH_STRIDER_MAX_LEVEL: u8 = 3;
const WATER_DRAG: f64 = 0.8;
/// Ground drag depth strider blends water drag toward (default ground friction times air friction).
const DEPTH_STRIDER_TARGET_DRAG: f64 = GROUND_BASE_FRICTION as f64;

/// Bounds each axis to finite `f32` values, turning NaN into rest.
fn saturated(velocity: Vec3) -> Vec3 {
    let axis = |value: f64| {
        if value.is_nan() {
            0.0
        } else {
            value.clamp(f64::from(f32::MIN), f64::from(f32::MAX))
        }
    };
    Vec3::new(axis(velocity.x), axis(velocity.y), axis(velocity.z))
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Simulator {
    _private: (),
}

impl Simulator {
    /// Samples current body contact before selecting this tick's pose. Reusing
    /// the movement sampler keeps trigger queries and travel on the same liquid
    /// contact rules, without carrying the previous position's contact forward.
    pub fn movement_environment(
        &self,
        position: Vec3,
        mode: MovementMode,
        sneaking: bool,
        profile: SneakProfile,
        world: &(impl CollisionWorld + ?Sized),
    ) -> Result<crate::CollisionQuery<MovementEnvironment>, crate::WorldQueryError> {
        self.movement_environment_with_liquid_contact(
            position, mode, sneaking, profile, None, world,
        )
    }

    /// Samples pose triggers with the same preceding liquid body height used by travel.
    pub fn movement_environment_with_liquid_contact(
        &self,
        position: Vec3,
        mode: MovementMode,
        sneaking: bool,
        profile: SneakProfile,
        liquid_contact_height: Option<f64>,
        world: &(impl CollisionWorld + ?Sized),
    ) -> Result<crate::CollisionQuery<MovementEnvironment>, crate::WorldQueryError> {
        let height = mode.hitbox_height(sneaking, profile);
        let mut sampled = sample(
            world,
            position,
            PLAYER_NETWORK_OFFSET.into(),
            crate::PLAYER_WIDTH,
            height,
            liquid_contact_height,
        )?;
        // Pose triggers read only feet-layer scaffolding; the remaining
        // block-climber flags need the tick's snow-standing capability.
        sampled.movement.in_scaffolding = scaffolding::sample_feet_scaffolding(
            world,
            Aabb::player_with_height_at(position, height),
            &mut sampled,
        )?;
        Ok(crate::CollisionQuery {
            value: sampled.movement,
            identity: sampled.identity,
        })
    }

    /// Advances exactly one 20 Hz Bedrock movement tick transactionally.
    pub fn tick(
        &self,
        state: &mut PlayerState,
        input: MovementInput,
        world: &impl CollisionWorld,
    ) -> Result<TickResult, SimulationError> {
        self.tick_with_controls(state, input, world)
            .map(|output| output.tick_result)
    }

    /// Advances the same transactional tick and publishes its primary controls.
    pub fn tick_with_controls(
        &self,
        state: &mut PlayerState,
        input: MovementInput,
        world: &impl CollisionWorld,
    ) -> Result<ControlledTickResult, SimulationError> {
        // Vanilla moves pistons before its players.
        world.begin_tick(state.tick.saturating_add(1));
        self.tick_as_shown(state, input, world)
    }

    /// Advances one tick against `world` as it already stands, as a replay does.
    pub(crate) fn tick_as_shown(
        &self,
        state: &mut PlayerState,
        input: MovementInput,
        world: &impl CollisionWorld,
    ) -> Result<ControlledTickResult, SimulationError> {
        let rotation = [input.pitch_degrees as f32, input.yaw_degrees as f32];
        let start = state.climber;
        let mut next = state.clone();
        let mut output = self.advance(&mut next, input, world)?;
        scaffolding::finish_tick(world, &mut next, &input, start, &mut output.tick_result)?;
        next.previous_rotation = Some(rotation);
        // Server modifiers can scale a velocity past f32, which the next tick would refuse.
        for velocity in [&mut next.velocity, &mut output.tick_result.velocity] {
            *velocity = saturated(*velocity);
        }
        *state = next;
        Ok(output)
    }

    fn advance(
        &self,
        state: &mut PlayerState,
        input: MovementInput,
        world: &impl CollisionWorld,
    ) -> Result<ControlledTickResult, SimulationError> {
        state::validate(state)?;
        input::validate(input)?;
        if state.replayed_terrain.is_none() {
            state.kept_shapes = KeptShapes::NONE;
        }
        let controls = controls::process(input);
        if input.terrain_wait {
            return immobile::wait_for_terrain(state, controls, world.registry_identity());
        }
        if input.immobile {
            if state
                .climber
                .is_some_and(|contact| contact.descends(&input))
            {
                state.clear_fall_distance();
            }
            // The descent action and block climber still run in place; see
            // `scaffolding::finish_tick`. Without a move request, there is no fall check.
            let output =
                immobile::tick(state, input.travel(), controls, world.registry_identity())?;
            riptide::launch(state, input, false);
            riptide::settle(state, input.struck_mobs);
            return Ok(output);
        }
        let mut next = state.clone();
        next.position = next.position.rounded();
        next.velocity = next.velocity.rounded();
        if input.glide_ascent && input.travel() == MovementMode::Gliding {
            next.velocity = travel::glide_ascent(next.velocity);
        }
        next.swim_amount = water::advance_swim_amount(next.swim_amount, next.swim_pose_active);
        next.swim_pose_active = input.swim_pose_active.unwrap_or(matches!(
            input.travel(),
            MovementMode::Swimming | MovementMode::Crawling
        ));
        next.tick = next
            .tick
            .checked_add(1)
            .ok_or(SimulationError::TickOverflow)?;

        // Pistons skip spectators because they cannot interact with other actors.
        let bounced_by = if input.spectator {
            None
        } else {
            piston::bounce(world, &mut next, input)?
        };
        let raised = raising_floor::lift(world, &mut next)?;
        if input.spectator {
            riptide::settle(&mut next, input.struck_mobs);
            return spectator::tick(next, state, input, world.registry_identity());
        }

        if !input.jumping {
            next.jump_delay = 0;
        }
        next.seated = input.travel() == MovementMode::Riding;
        let grounded_at_start = next.on_ground;
        // A mount keeps its position at its feet, a player at eye height.
        let origin_height = match next.mount {
            Some(_) => 0.0,
            None => PLAYER_NETWORK_OFFSET.into(),
        };
        let mut sampled = sample(
            world,
            next.position,
            origin_height,
            next.body_width(),
            next.moving_height(next.hitbox_height(input)),
            input.liquid_contact_height,
        )?;
        for moved in [bounced_by, raised].into_iter().flatten() {
            sampled.identity.merge_in_place(&moved)?;
        }
        let liquid_position = if let Some(from) = input.eased_from {
            let left = sample(
                world,
                from,
                origin_height,
                next.body_width(),
                next.moving_height(next.hitbox_height(input)),
                input.liquid_contact_height,
            );
            // A move can leave terrain that is not loaded, which holds no liquid.
            let left = match left {
                Err(crate::WorldQueryError::UnloadedChunk(_)) => None,
                left => Some(left?),
            };
            if let Some(left) = &left {
                sampled.identity.merge_in_place(&left.identity)?;
            }
            sampled.movement.in_water = left.as_ref().is_some_and(|left| left.movement.in_water);
            sampled.movement.in_lava = left.as_ref().is_some_and(|left| left.movement.in_lava);
            left.map(|_| from)
        } else {
            Some(next.position)
        };
        fall::sense_liquid(&mut next.fall_distance, &sampled.movement);
        // Mounts do not climb.
        sampled.movement.on_climbable &= next.mount.is_none();
        let shallow_water = if input.riptide.is_some_and(RiptideLaunch::is_supported)
            && next.on_ground
            && sampled.movement.in_water
            && let Some(position) = liquid_position
        {
            let head = water::sample_water_head(
                world,
                position,
                input.liquid_attach_height.unwrap_or(crate::PLAYER_HEIGHT),
            )?;
            sampled.identity.merge_in_place(&head.identity)?;
            sampled.block_samples += 1;
            !head.value
        } else {
            false
        };
        riptide::launch(&mut next, input, shallow_water);
        riptide::settle(&mut next, input.struck_mobs);
        if input.travel() != MovementMode::Riding
            && input.eased_from.is_none()
            && input
                .liquid_flow_enabled
                .unwrap_or(input.travel() != MovementMode::Flying)
        {
            let contact_height = input
                .liquid_contact_height
                .unwrap_or_else(|| next.moving_height(next.hitbox_height(input)));
            let contact = next.standing_box(contact_height);
            // Adding the palette's zero impulse also rounds and clears negative zero.
            let unchanged = [next.velocity.x, next.velocity.y, next.velocity.z]
                .into_iter()
                .all(|v| f64::from(v as f32 + 0.0).to_bits() == v.to_bits());
            if (!unchanged || !sampled.current_known_dry(contact))
                && let Some(current) = world.liquid_current(contact)?
            {
                sampled.identity.merge_in_place(&current.identity)?;
                next.velocity = Vec3::new(
                    f64::from(next.velocity.x as f32 + current.value.x as f32),
                    f64::from(next.velocity.y as f32 + current.value.y as f32),
                    f64::from(next.velocity.z as f32 + current.value.z as f32),
                );
            }
        }
        // Liquid sensing reads the preceding tick's box, everything from here on the new pose's.
        let height = next.hitbox_height(input);
        next.reshape_collision_box(height);
        let head_in_water = if input.jumping
            && input.travel() == MovementMode::Swimming
            && let Some(attach_height) = input.liquid_attach_height
        {
            if let Some(position) = liquid_position {
                if sampled.block_samples == MAX_BLOCK_SAMPLES_PER_TICK {
                    return Err(crate::WorldQueryError::QueryExtentExceeded.into());
                }
                let head = water::sample_water_head(world, position, attach_height)?;
                sampled.identity.merge_in_place(&head.identity)?;
                sampled.block_samples += 1;
                Some(head.value)
            } else {
                Some(false)
            }
        } else {
            None
        };
        // Powder snow climbs like a ladder for a wearer who can stand on it.
        let snow_climb = input.can_stand_on_snow
            && !sampled.movement.on_climbable
            && scaffolding::primary(world, &mut sampled, environment::block_at(next.position)?)?
                .flags
                .contains(crate::BlockPhysicsFlags::POWDER_SNOW);
        sampled.movement.on_climbable |= snow_climb;
        // The descent action, climb jump and gravity read the contact the block
        // climber measured after the previous move; without one, measure here.
        let scaffold = match next.climber {
            Some(contact) => contact,
            None => scaffolding::sample_climber(
                world,
                next.collision_box(height),
                input.can_stand_on_snow,
                &mut sampled,
            )?,
        };
        if input.flight_controls() {
            flight::apply_vertical_control(&mut next.velocity, &input, controls.move_vector);
        }
        if sampled.movement.in_water
            && !matches!(input.travel(), MovementMode::Flying | MovementMode::Riding)
            && (input.sneak_control() || input.fly_down_slow)
        {
            water::sink(&mut next.velocity.y);
        }
        // Sneaking over a climbable block descends through it at a fixed speed,
        // even on a tick whose travel is suppressed.
        sampled.descend_through = scaffold.descends(&input);
        sampled.movement.descending_through_block = sampled.descend_through;
        if sampled.descend_through {
            next.velocity.y = -scaffolding::CLIMB_SPEED;
            next.fall_distance = 0.0;
        }
        let jump_suppressed =
            water::jump_suppressed(input.travel(), next.swim_amount, head_in_water);
        // The climbing-block ascent precedes every other jump response, then the
        // ladder climb, whichever travel follows.
        let scaffold_jump = input.jumping
            && input.travel() != MovementMode::Flying
            && !jump_suppressed
            && !sampled.descend_through
            && (scaffold.inside || scaffold.ascending);
        if input.jumping && input.travel() != MovementMode::Flying {
            if jump_suppressed {
                if sampled.movement.in_water {
                    next.velocity.y = 0.0;
                }
            } else if scaffold_jump {
                next.velocity.y = scaffolding::CLIMB_SPEED;
                next.jump_delay = JUMP_DELAY_TICKS;
            } else if sampled.movement.on_climbable && input.travel() != MovementMode::Riding {
                next.velocity.y = CLIMB_SPEED;
            } else if sampled.movement.in_water || sampled.movement.in_lava {
                water::jump(&mut next.velocity.y);
            }
        }
        if input.skip_travel && input.travel() != MovementMode::Riding {
            let jump_initiated =
                jump_from_ground(&mut next, &input, &sampled, scaffold_jump, jump_suppressed);
            return travel::tick_without_travel(
                next,
                state,
                input,
                controls,
                sampled,
                jump_initiated,
                world,
            );
        }
        // Vanilla selects water travel by the previous tick's in-water flag,
        // independent of the retained swimming pose on a dry low ceiling.
        // Water and lava travel also take precedence over gliding.
        let liquid = sampled.movement.in_water || sampled.movement.in_lava;
        if matches!(input.travel(), MovementMode::Flying | MovementMode::Riding)
            || (input.travel() == MovementMode::Gliding && !liquid)
            || (input.travel() == MovementMode::Swimming && sampled.movement.in_water)
        {
            return travel::tick_mode(
                next,
                state,
                input,
                controls,
                sampled,
                grounded_at_start,
                world,
            );
        }
        let block_friction = if grounded_at_start {
            sampled.friction as f32
        } else {
            1.0
        };
        let hover_friction = flight::hover_friction(&input, controls.move_vector);
        // Liquid and ground speeds come from attributes and friction only; block
        // speed factors never scale the acceleration.
        let relative_speed = if sampled.movement.in_water {
            water_travel_speed(&input, grounded_at_start)
        } else if sampled.movement.in_lava {
            input
                .lava_movement_speed
                .unwrap_or(DEFAULT_LIQUID_MOVEMENT_SPEED)
        } else if grounded_at_start {
            ground_relative_speed(input, &sampled)
        } else if let Some(mount) = input.mount {
            f64::from(mount.air_speed)
        } else if input.sprinting {
            SPRINT_AIR_SPEED
        } else {
            DEFAULT_AIR_SPEED
        };

        let jump_initiated =
            jump_from_ground(&mut next, &input, &sampled, scaffold_jump, jump_suppressed);

        apply_relative_movement(
            &mut next.velocity,
            movement_impulse(&input, controls.move_vector[0]),
            movement_impulse(&input, controls.move_vector[1]),
            input.yaw_degrees,
            relative_speed,
        );

        if sampled.movement.on_climbable && !liquid {
            next.fall_distance = 0.0;
            next.velocity.y = next.velocity.y.max(-CLIMB_SPEED);
            // Only climbable blocks carry the hold property; powder snow does not, and a custom
            // block may decline it.
            let holds = !snow_climb && !sampled.no_climb_hold;
            if input.sneak_control() && next.velocity.y < 0.0 && holds {
                next.velocity.y = 0.0;
            }
        }
        if sampled.movement.in_water || sampled.movement.in_lava {
            next.velocity.y =
                f64::from(next.velocity.y as f32 * (sampled.movement.vertical_speed_factor) as f32);
        }
        let stuck = inside::stuck_multiplier(
            inside::entry_contact(next.stuck, sampled.stuck, &input),
            &input,
        );
        let mut retained_velocity =
            move_limits::limit_request(&mut next.velocity, stuck, input.no_clip);
        let mut identity = sampled.take_identity();
        let collision_box = next.collision_box(height);
        // The move, its auto-step and the sneak edge share one mover context.
        let view = scaffolding::ScaffoldingView::new(world, collision_box, sampled.descend_through)
            .with_powder_snow(next.fall_distance, input.can_stand_on_snow);
        let step_height = next.step_height(sampled.honey_jump);
        let shapes = MoveShapes::of_player(&view, &mut next, collision_box, step_height);
        if input.sneak_control() && !input.no_clip && grounded_at_start {
            guard_sneak_edge(
                &shapes,
                &mut next,
                &mut retained_velocity,
                height,
                &mut identity,
            )?;
        }

        let pre_collision_velocity = next.velocity;
        next.requested_movement = pre_collision_velocity;
        let impact = retained_velocity.unwrap_or(pre_collision_velocity);
        let reflected = |axis| input.vertical_physics.reflected(axis, input.sneaking);
        let motion = resolve_motion(
            &shapes,
            collision_box,
            next.velocity,
            input.can_step(grounded_at_start || next.climbs_from_liquid),
            step_height,
            input.no_clip,
            next.depenetration.player_limit(),
        )?;
        identity.merge_in_place(&motion.identity)?;
        next.position = motion.position;
        next.retain_collision_box(motion.aabb, height);
        next.raising_floor = motion.raising_floor;
        // Ground comes only from a vertical collision under a downward request,
        // so a step taken while rising leaves the ground; a free move keeps it
        // only for an exactly zero vertical request.
        next.on_ground = if input.no_clip {
            false
        } else if motion.collisions.y {
            pre_collision_velocity.y < 0.0
        } else {
            grounded_at_start && pre_collision_velocity.y == 0.0
        };
        fall::check(
            world,
            &mut next,
            input,
            &mut sampled,
            &mut identity,
            motion.resolved.y,
        )?;

        let landing_surface = if motion.collisions.y && pre_collision_velocity.y < 0.0 {
            let surface =
                inside::landing_surface(world, motion.support, &mut sampled, &mut identity)?;
            if !matches!(
                sampled.movement.surface_response,
                crate::SurfaceResponse::BubbleUp | crate::SurfaceResponse::BubbleDown
            ) {
                sampled.movement.surface_response = surface;
            }
            surface
        } else {
            sampled.movement.surface_response
        };

        next.movement = motion.resolved;
        next.velocity = retained_velocity.unwrap_or(motion.resolved);
        if motion.stepped {
            next.velocity.y = 0.0;
        }
        if motion.collisions.x {
            next.velocity.x = reflected(impact.x);
        }
        if motion.collisions.y {
            next.velocity.y = inside::rebound(landing_surface, impact.y, &input);
        }
        if motion.collisions.z {
            next.velocity.z = reflected(impact.z);
        }
        // A slowed move leaves no residual velocity or fall distance.
        if stuck.is_some() {
            next.velocity = Vec3::ZERO;
            next.fall_distance = 0.0;
        }
        let bounced = motion.collisions.y && next.velocity.y.abs() > f64::from(f32::EPSILON);
        let bounce_corrected_gravity = |gravity| {
            if bounced {
                effects::gravity_after_bounce(gravity, pre_collision_velocity.y, motion.resolved.y)
            } else {
                gravity
            }
        };

        let liquid_ledge_exit = (sampled.movement.in_water || sampled.movement.in_lava)
            && (motion.collisions.x || motion.collisions.z);
        let auto_climb = if !sampled.movement.in_water
            && !sampled.movement.in_lava
            && (motion.collisions.x || motion.collisions.z)
        {
            let feet = environment::sample_primary(
                world,
                environment::block_at(next.position)?,
                &mut sampled.block_samples,
            )?;
            identity.merge_in_place(&feet.identity)?;
            next.mount.is_none() && feet.value.flags.climbable_for(input.can_stand_on_snow)
        } else {
            false
        };
        if auto_climb {
            next.velocity.y = CLIMB_SPEED;
        }
        let vertical = input.vertical_physics;
        if sampled.movement.in_water || sampled.movement.in_lava {
            // When both liquid facts overlap, the pinned v0.1.5 slice follows
            // water travel rather than composing water gravity with lava drag.
            if sampled.movement.in_water {
                water::apply_drag(&mut next.velocity, &input, next.on_ground);
            } else {
                let drag = 0.5 * hover_friction.unwrap_or(1.0);
                next.velocity.x = f64::from(next.velocity.x as f32 * drag);
                next.velocity.y = f64::from(next.velocity.y as f32 * 0.5_f32);
                next.velocity.z = f64::from(next.velocity.z as f32 * drag);
            }
            // Pinned v0.1.5 open-water and ledge controls distinguish water's
            // non-swimming gravity from lava's ordinary liquid gravity.
            let gravity = if sampled.movement.in_water && next.mount.is_none() {
                0.005
            } else if !vertical.has_gravity
                && environment::blocks_above_and_below(world, next.position, height, &mut identity)?
            {
                0.0
            } else {
                0.02
            };
            effects::apply_vertical(
                &mut next.velocity.y,
                input.effects,
                bounce_corrected_gravity(gravity),
                1.0,
            );
        } else {
            let skips_gravity = sampled.descend_through && (scaffold.inside || scaffold.over);
            if !skips_gravity && input.effects.slow_falling && next.velocity.y < 0.0 {
                // Slow falling clears the fall distance while it slows a descent.
                next.fall_distance = 0.0;
            }
            let gravity = if skips_gravity {
                // Descending through scaffolding keeps only the vertical drag.
                0.0
            } else if input.effects.slow_falling && next.velocity.y < 0.0 {
                0.01
            } else {
                NORMAL_GRAVITY
            };
            effects::apply_vertical(
                &mut next.velocity.y,
                input.effects,
                if auto_climb {
                    0.0
                } else {
                    bounce_corrected_gravity(vertical.gravity(gravity))
                },
                if auto_climb {
                    1.0
                } else {
                    f64::from(vertical.vertical_drag_retention())
                },
            );
            let friction =
                vertical.horizontal_retention(block_friction, hover_friction, grounded_at_start);
            next.velocity.x = effects::damp_horizontal(next.velocity.x, friction);
            next.velocity.z = effects::damp_horizontal(next.velocity.z, friction);
        }
        if liquid_ledge_exit {
            if motion.collisions.x {
                next.movement.x = 0.0;
            }
            if motion.collisions.z {
                next.movement.z = 0.0;
            }
            let exit = water::climb_out(
                world,
                motion.aabb,
                state.position.y,
                next.position.y,
                &mut next.velocity,
                &mut sampled.block_samples,
            )?;
            identity.merge_in_place(&exit.identity)?;
        }
        inside::after_move(
            world,
            motion.aabb,
            &mut next,
            &input,
            &mut sampled,
            &mut identity,
        )?;
        depenetration::finish_tick(
            world,
            &mut next,
            &input,
            motion.overlapped,
            sampled.descend_through,
            &mut identity,
        )?;
        next.jump_delay = next.jump_delay.saturating_sub(1);
        next.collisions = motion.collisions;

        let result = TickResult {
            tick: next.tick,
            position: next.position,
            velocity: next.velocity,
            movement: next.movement,
            collisions: motion.collisions,
            on_ground: next.on_ground,
            environment: sampled.movement,
            world_identity: identity,
        };
        *state = next;
        Ok(ControlledTickResult {
            tick_result: result,
            controls,
            jump_initiated,
        })
    }
}

/// Vanilla water travel speed from the underwater movement attribute. Depth
/// Strider blends it toward the ground speed, multiplying the effective level
/// before division; a dolphin-boosted swimmer scales it instead.
fn water_travel_speed(input: &MovementInput, grounded: bool) -> f64 {
    let base = input
        .underwater_movement_speed
        .unwrap_or(DEFAULT_LIQUID_MOVEMENT_SPEED) as f32;
    let multiplier = swim_speed_multiplier(input);
    let max_level = f32::from(DEPTH_STRIDER_MAX_LEVEL);
    if multiplier > 1.0 {
        let level = f32::from(input.depth_strider.min(DEPTH_STRIDER_MAX_LEVEL));
        return f64::from(
            base * multiplier
                * ((level / max_level) * BOOSTED_DEPTH_STRIDER_SCALE + BOOSTED_SWIM_BASE_SCALE),
        );
    }
    let depth_strider = depth_strider_level(input.depth_strider, grounded) as f32;
    let ground = effective_movement_speed(input);
    f64::from(base + ((ground - base) * depth_strider) / max_level)
}

/// Swimming with a dolphin boost doubles water speed and disables Depth Strider's drag blend.
fn swim_speed_multiplier(input: &MovementInput) -> f32 {
    if input.travel() == MovementMode::Swimming && input.effects.dolphin_boost {
        DOLPHIN_SWIM_SPEED_MULTIPLIER
    } else {
        1.0
    }
}

/// Caps Depth Strider's level and halves it while airborne, before interpolation.
fn depth_strider_level(level: u8, grounded: bool) -> f64 {
    let level = f32::from(level.min(DEPTH_STRIDER_MAX_LEVEL));
    f64::from(if grounded { level } else { level * 0.5 })
}

/// Reconstructs the attribute current from the simulator's pre-sprint input.
/// Both land travel and Depth Strider read the same effective native speed.
fn effective_movement_speed(input: &MovementInput) -> f32 {
    let speed = input.movement_speed.unwrap_or(DEFAULT_MOVEMENT_SPEED);
    if input.sprinting {
        (speed * f64::from(SPRINT_SPEED_MULTIPLIER as f32)) as f32
    } else {
        speed as f32
    }
}

/// Applies the current client's f32 steering products before widening retained motion.
fn apply_relative_movement(
    velocity: &mut Vec3,
    strafe: f64,
    forward: f64,
    yaw_degrees: f64,
    relative_speed: f64,
) {
    let strafe = strafe as f32;
    let forward = forward as f32;
    let force_squared = forward * forward + strafe * strafe;
    if force_squared < 1.0e-4 {
        return;
    }
    let force = relative_speed as f32 / force_squared.sqrt().max(1.0);
    // Scaling both axes before rotating them keeps the last bit equal to vanilla.
    let strafe = strafe * force;
    let forward = forward * force;
    let yaw = (yaw_degrees as f32).to_radians();
    let sin = yaw.sin();
    let cos = yaw.cos();
    velocity.x = f64::from((strafe * cos - forward * sin) + velocity.x as f32);
    velocity.z = f64::from((strafe * sin + forward * cos) + velocity.z as f32);
}

/// Uses the current ground-speed ratio; Soul Speed removes only the terrain penalty here.
fn ground_relative_speed(input: MovementInput, sampled: &environment::SampledEnvironment) -> f64 {
    let soul_sand = sampled.friction_surface == crate::SurfaceResponse::SoulSand;
    let mut acceleration_friction = sampled.friction as f32;
    if soul_sand && input.soul_speed == 0 {
        acceleration_friction *= SOUL_SAND_ACCELERATION_FRICTION;
    }
    let drag = acceleration_friction * DEFAULT_AIR_FRICTION as f32;
    let ratio = if drag == 0.0 {
        1.0
    } else {
        GROUND_BASE_FRICTION / drag
    };
    let speed = effective_movement_speed(&input);
    f64::from(speed * (ratio * ratio * ratio))
}

/// Rounds the control impulse before the relative-movement calculation. A mount takes its
/// rider's input whole.
fn movement_impulse(input: &MovementInput, axis: f64) -> f64 {
    if input.mount.is_some() {
        axis
    } else {
        f64::from(axis as f32 * INPUT_IMPULSE_MULTIPLIER as f32)
    }
}

#[cfg(test)]
mod environment_review_tests;

/// Ground jump impulse before surface modifiers or existing upward motion.
fn ground_jump_velocity(effects: MovementEffects) -> f32 {
    let boost = effects
        .jump_boost
        .map_or(0.0, |amplifier| 0.1_f32 * (amplifier as f32 + 1.0));
    DEFAULT_JUMP_HEIGHT + boost
}

/// Applies ground-jump motion independently of travel, including its cooldown and sprint impulse.
fn jump_from_ground(
    next: &mut PlayerState,
    input: &MovementInput,
    sampled: &environment::SampledEnvironment,
    scaffold_jump: bool,
    jump_suppressed: bool,
) -> bool {
    if let Some(mount) = input.mount {
        return mount.jump(next, input, sampled.honey_jump);
    }
    // A held jump on a climbable feet cell climbs instead: no ground jump,
    // sprint impulse, jump delay or start-jump report.
    let climb_jump = input.jumping && !scaffold_jump && sampled.movement.on_climbable;
    let jump_initiated = !matches!(input.travel(), MovementMode::Flying | MovementMode::Riding)
        && input.jump_pressed
        && !scaffold_jump
        && !climb_jump
        && !jump_suppressed
        && next.on_ground
        && next.jump_delay == 0
        && !sampled.movement.in_water
        && !sampled.movement.in_lava;
    if jump_initiated {
        let honey = if sampled.honey_jump {
            HONEY_JUMP_FACTOR
        } else {
            1.0
        };
        let impulse = ground_jump_velocity(input.effects) * honey;
        next.velocity.y = f64::from((next.velocity.y as f32).max(impulse));
        next.jump_delay = JUMP_DELAY_TICKS;
        if input.sprinting {
            let yaw = f64::from((input.yaw_degrees as f32).to_radians());
            next.velocity.x = f64::from(
                next.velocity.x as f32 - minecraft_sin(yaw) as f32 * SPRINT_JUMP_IMPULSE as f32,
            );
            next.velocity.z = f64::from(
                next.velocity.z as f32 + minecraft_cos(yaw) as f32 * SPRINT_JUMP_IMPULSE as f32,
            );
        }
    }
    jump_initiated
}

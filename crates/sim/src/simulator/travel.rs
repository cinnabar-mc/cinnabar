//! Non-walking locomotion: ability flight, pose-swimming and elytra gliding.
//!
//! Flight controls, liquid movement and glide steering follow the current vanilla client.

use crate::{
    CollisionWorld, Vec3,
    math::{minecraft_cos, minecraft_sin},
};

use super::{
    ControlledTickResult, MovementInput, MovementMode, NORMAL_GRAVITY, PlayerState,
    SimulationError, TickResult, apply_relative_movement,
    collision::{guard_sneak_edge, resolve_motion},
    controls, effects,
    environment::SampledEnvironment,
    met_shapes::MoveShapes,
    scaffolding::ScaffoldingView,
};

// Vanilla glide coefficients, applied in f32 in the order of `glide_velocity`.
const GLIDE_LIFT_SCALE: f32 = 0.75;
const GLIDE_LOOK_LENGTH_DIVISOR: f32 = 0.4;
const GLIDE_FALL_CONVERSION: f32 = -0.1;
const GLIDE_CLIMB_CONVERSION: f32 = -0.04;
const GLIDE_CLIMB_VERTICAL_BOOST: f32 = 3.2;
const GLIDE_ALIGNMENT: f32 = 0.1;
const GLIDE_HORIZONTAL_DRAG: f32 = 0.99;
const GLIDE_VERTICAL_DRAG: f32 = 0.98;
// Gliding gravity is signed downward; slow falling replaces it regardless of vertical direction.
const GLIDE_GRAVITY: f32 = -0.08;
const GLIDE_SLOW_FALLING_GRAVITY: f32 = -0.01;
// Firework boost steers toward `look * 1.5` by half the difference, plus `look * 0.1`.
const GLIDE_BOOST_TARGET: f32 = 1.5;
const GLIDE_BOOST_BLEND: f32 = 0.5;
const GLIDE_BOOST_PUSH: f32 = 0.1;
/// Upward push the glide input adds each tick for an Instabuild player holding jump.
const GLIDE_ASCENT: f32 = 0.1;

/// Adds the Instabuild glide ascent to `velocity` in f32, as the glide input
/// does before this tick's travel.
pub(super) fn glide_ascent(velocity: Vec3) -> Vec3 {
    Vec3::new(
        velocity.x,
        f64::from(velocity.y as f32 + GLIDE_ASCENT),
        velocity.z,
    )
}

/// Completes a stationary tick while retaining independent motion and block contacts.
/// `requested_movement` keeps the last tick that travelled.
pub(super) fn tick_without_travel(
    mut next: PlayerState,
    state: &mut PlayerState,
    input: MovementInput,
    controls: controls::ProcessedControls,
    mut sampled: SampledEnvironment,
    jump_initiated: bool,
    world: &impl CollisionWorld,
) -> Result<ControlledTickResult, SimulationError> {
    let controls = if input.travel() == MovementMode::Flying {
        controls::process(MovementInput {
            sneaking: false,
            ..input
        })
    } else {
        controls
    };
    next.movement = Vec3::ZERO;
    let mut identity = sampled.take_identity();
    let height = next.hitbox_height(input);
    super::inside::after_move(
        world,
        next.collision_box(height),
        None,
        &mut next,
        &input,
        &mut sampled,
        &mut identity,
    )?;
    next.jump_delay = next.jump_delay.saturating_sub(1);
    let result = TickResult {
        tick: next.tick,
        position: next.position,
        velocity: next.velocity,
        movement: next.movement,
        collisions: next.collisions,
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

pub(super) fn tick_mode(
    mut next: PlayerState,
    state: &mut PlayerState,
    input: MovementInput,
    controls: controls::ProcessedControls,
    mut sampled: SampledEnvironment,
    grounded_at_start: bool,
    world: &impl CollisionWorld,
) -> Result<ControlledTickResult, SimulationError> {
    if input.travel() == MovementMode::Riding {
        // Vehicles reset their passengers' fall distance.
        next.fall_distance = 0.0;
        if state.seated {
            next.velocity = Vec3::ZERO;
        }
        next.movement = Vec3::ZERO;
        next.requested_movement = Vec3::ZERO;
        next.jump_delay = 0;
        let result = TickResult {
            tick: next.tick,
            position: next.position,
            velocity: next.velocity,
            movement: Vec3::ZERO,
            // A seated rider never moves on its own, so its last contacts stay reported.
            collisions: next.collisions,
            on_ground: next.on_ground,
            environment: sampled.movement,
            world_identity: sampled.identity,
        };
        *state = next;
        return Ok(ControlledTickResult {
            tick_result: result,
            controls,
            jump_initiated: false,
        });
    }
    let mut controls = controls;
    let in_water = sampled.movement.in_water;
    let mut identity = sampled.take_identity();
    let flight_ground_friction = if input.travel() == MovementMode::Flying && grounded_at_start {
        sampled.friction
    } else {
        1.0
    };
    match input.travel() {
        MovementMode::Flying => {
            // Sneak descends while flying instead of slowing the walk.
            controls = controls::process(MovementInput {
                sneaking: false,
                ..input
            });
            apply_relative_movement(
                &mut next.velocity,
                super::movement_impulse(&input, controls.move_vector[0]),
                super::movement_impulse(&input, controls.move_vector[1]),
                input.yaw_degrees,
                super::flight::horizontal_speed(&input),
            );
            if input.swim_flag && in_water {
                let rises = super::water::flight_swim_rises(world, &next, &input, &mut sampled)?;
                identity.merge_in_place(&rises.identity)?;
                super::water::steer(
                    &mut next.velocity.y,
                    &input,
                    next.previous_rotation,
                    rises.value,
                );
            }
            super::flight::lift_off(&mut next.velocity, grounded_at_start);
        }
        MovementMode::Swimming if in_water => {
            apply_relative_movement(
                &mut next.velocity,
                super::movement_impulse(&input, controls.move_vector[0]),
                super::movement_impulse(&input, controls.move_vector[1]),
                input.yaw_degrees,
                super::water_travel_speed(&input, grounded_at_start),
            );
            if !input.jumping {
                let attach = input
                    .liquid_attach_height
                    .map(|height| {
                        super::water::sample_attach(
                            world,
                            next.position,
                            height,
                            sampled.block_samples,
                        )
                    })
                    .transpose()?;
                if let Some(attach) = &attach {
                    identity.merge_in_place(&attach.identity)?;
                    sampled.block_samples += 1;
                }
                super::water::steer(
                    &mut next.velocity.y,
                    &input,
                    next.previous_rotation,
                    attach.is_none_or(|sample| sample.value),
                );
            }
        }
        MovementMode::Gliding => {
            // A slow glide keeps the fall distance at one block.
            if next.velocity.y > -0.5 {
                next.fall_distance = 1.0;
            }
            next.velocity = glide_velocity(next.velocity, &input, next.previous_rotation);
        }
        _ => {}
    }

    let height = next.hitbox_height(input);
    let collision_box = next.collision_box(height);
    let view = ScaffoldingView::new(world, collision_box, sampled.descend_through)
        .with_powder_snow(next.fall_distance, input.can_stand_on_snow);
    let stuck = super::inside::stuck_multiplier(next.stuck.unwrap_or(sampled.stuck), &input);
    let mut retained_velocity =
        super::move_limits::limit_request(&mut next.velocity, stuck, input.no_clip);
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
    next.requested_movement = next.velocity;
    let motion = resolve_motion(
        &shapes,
        collision_box,
        next.velocity,
        input.can_step(grounded_at_start),
        step_height,
        input.no_clip,
        next.depenetration.player_limit(),
    )?;
    identity.merge_in_place(&motion.identity)?;
    let pre_collision_velocity = next.velocity;
    next.position = motion.position;
    next.retain_collision_box(motion.aabb, height);
    next.raising_floor = motion.raising_floor;
    next.on_ground = if input.no_clip {
        false
    } else if motion.collisions.y {
        pre_collision_velocity.y < 0.0
    } else {
        grounded_at_start && pre_collision_velocity.y == 0.0
    };
    super::fall::check(
        world,
        &mut next,
        input,
        &mut sampled,
        &mut identity,
        motion.resolved.y,
    )?;
    next.movement = motion.resolved;
    let impact = retained_velocity.unwrap_or(pre_collision_velocity);
    next.velocity = retained_velocity.unwrap_or(motion.resolved);
    if motion.stepped {
        next.velocity.y = 0.0;
    }
    if motion.collisions.y {
        let surface =
            super::inside::landing_surface(world, motion.support, &mut sampled, &mut identity)?;
        next.velocity.y = super::inside::rebound(surface, impact.y, &input);
    }
    let reflected = |axis| input.vertical_physics.reflected(axis, input.sneaking);
    if motion.collisions.x {
        next.velocity.x = reflected(impact.x);
    }
    if motion.collisions.z {
        next.velocity.z = reflected(impact.z);
    }
    if stuck.is_some() {
        next.velocity = Vec3::ZERO;
        next.fall_distance = 0.0;
    }

    match input.travel() {
        MovementMode::Flying => {
            // Flight drag clears the fall distance.
            next.fall_distance = 0.0;
            super::flight::apply_drag(
                &mut next.velocity,
                &input,
                controls.move_vector,
                flight_ground_friction,
            );
        }
        MovementMode::Swimming if in_water => {
            super::water::apply_drag(&mut next.velocity, &input, next.on_ground);
            effects::apply_vertical(&mut next.velocity.y, input.effects, 0.0, 1.0);
        }
        MovementMode::Gliding => {}
        _ => {
            effects::apply_vertical(
                &mut next.velocity.y,
                input.effects,
                NORMAL_GRAVITY,
                super::NORMAL_GRAVITY_MULTIPLIER,
            );
            let horizontal =
                Vec3::new(next.velocity.x, 0.0, next.velocity.z) * super::DEFAULT_AIR_FRICTION;
            next.velocity.x = horizontal.x;
            next.velocity.z = horizontal.z;
        }
    }
    if input.travel() == MovementMode::Swimming
        && in_water
        && (motion.collisions.x || motion.collisions.z)
    {
        if motion.collisions.x {
            next.movement.x = 0.0;
        }
        if motion.collisions.z {
            next.movement.z = 0.0;
        }
        let exit = super::water::climb_out(
            world,
            motion.aabb,
            state.position.y,
            next.position.y,
            &mut next.velocity,
            &mut sampled.block_samples,
        )?;
        identity.merge_in_place(&exit.identity)?;
    }
    super::inside::after_move(
        world,
        motion.aabb,
        motion.support,
        &mut next,
        &input,
        &mut sampled,
        &mut identity,
    )?;
    super::depenetration::finish_tick(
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
        jump_initiated: false,
    })
}

/// The previous rotation advanced by the wrapped difference to the current one.
pub(super) fn interpolated_degrees(previous: f32, current: f32) -> f32 {
    crate::wrap_degrees(current - previous) + previous
}

/// Elytra travel: lift from the current pitch, look steering from the interpolated rotation.
fn glide_velocity(
    velocity: Vec3,
    input: &MovementInput,
    previous_rotation: Option<[f32; 2]>,
) -> Vec3 {
    let pitch = input.pitch_degrees as f32;
    let yaw = input.yaw_degrees as f32;
    let [previous_pitch, previous_yaw] = previous_rotation.unwrap_or([pitch, yaw]);
    let look_yaw =
        interpolated_degrees(previous_yaw, yaw) * -1.0_f32.to_radians() + -std::f32::consts::PI;
    let look_pitch = interpolated_degrees(previous_pitch, pitch) * -1.0_f32.to_radians();
    let sin = |angle: f32| minecraft_sin(f64::from(angle)) as f32;
    let cos = |angle: f32| minecraft_cos(f64::from(angle)) as f32;
    let horizontal = -cos(look_pitch);
    let look = [
        horizontal * sin(look_yaw),
        sin(look_pitch),
        cos(look_yaw) * horizontal,
    ];
    let look_horizontal_squared = look[0] * look[0] + look[2] * look[2];
    let look_horizontal = look_horizontal_squared.sqrt();
    let look_length = (look[1] * look[1] + look[0] * look[0] + look[2] * look[2]).sqrt()
        / GLIDE_LOOK_LENGTH_DIVISOR;
    let pitch_radians = pitch.to_radians();
    let pitch_cos = cos(pitch_radians);
    let lift = look_length.min(1.0) * pitch_cos * pitch_cos;

    let [mut x, mut y, mut z] = [velocity.x as f32, velocity.y as f32, velocity.z as f32];
    let speed_horizontal = (x * x + z * z).sqrt();
    let gravity = if input.effects.slow_falling {
        GLIDE_SLOW_FALLING_GRAVITY
    } else {
        GLIDE_GRAVITY
    };
    y -= (GLIDE_LIFT_SCALE * lift + -1.0) * gravity;
    if look_horizontal_squared > 0.0 && y < 0.0 {
        let converted = lift * (GLIDE_FALL_CONVERSION * y);
        x += (look[0] * converted) / look_horizontal;
        y += converted;
        z += (look[2] * converted) / look_horizontal;
    }
    // Vanilla leaves this unguarded; a zero horizontal look would only produce NaN here.
    if pitch_radians < 0.0 && look_horizontal_squared > 0.0 {
        let converted = sin(pitch_radians) * speed_horizontal * GLIDE_CLIMB_CONVERSION;
        x -= (converted * look[0]) / look_horizontal;
        y += GLIDE_CLIMB_VERTICAL_BOOST * converted;
        z -= (converted * look[2]) / look_horizontal;
    }
    if look_horizontal_squared > 0.0 {
        x += ((look[0] / look_horizontal) * speed_horizontal - x) * GLIDE_ALIGNMENT;
        z += ((look[2] / look_horizontal) * speed_horizontal - z) * GLIDE_ALIGNMENT;
    }
    if input.effects.glide_boost {
        let boost = |axis: f32, look: f32| {
            axis + ((GLIDE_BOOST_TARGET * look - axis) * GLIDE_BOOST_BLEND
                + look * GLIDE_BOOST_PUSH)
        };
        x = boost(x, look[0]);
        y = boost(y, look[1]);
        z = boost(z, look[2]);
    }
    Vec3::new(
        f64::from(x * GLIDE_HORIZONTAL_DRAG),
        f64::from(y * GLIDE_VERTICAL_DRAG),
        f64::from(z * GLIDE_HORIZONTAL_DRAG),
    )
}

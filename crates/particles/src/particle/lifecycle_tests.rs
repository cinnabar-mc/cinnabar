//! Authored fixtures exercise particle lifetime and motion contracts.
use super::*;
use crate::{
    atlas::ParticleAtlas,
    def::parse_effect,
    emitter::SpawnRequest,
    world::{BlockIdentity, EmptyWorld},
};

struct CellWorld(&'static str);
impl ParticleWorld for CellWorld {
    fn solid_boxes(&self, _: [f32; 3], _: [f32; 3], _: &mut Vec<[f32; 6]>) {}
    fn light(&self, _: [i32; 3]) -> (u8, u8) {
        (0, 15)
    }
    fn fluid(&self, _: [i32; 3]) -> Fluid {
        if self.0 == "minecraft:water" {
            Fluid::Water
        } else {
            Fluid::None
        }
    }
    fn block_identity(&self, _: [i32; 3]) -> Option<BlockIdentity<'_>> {
        Some(BlockIdentity(self.0))
    }
}

/// Creates one particle from independent authored component JSON.
fn emitter(components: serde_json::Value) -> Emitter {
    let mut common = serde_json::json!({
        "minecraft:emitter_lifetime_once": {"active_time": 0.01},
        "minecraft:emitter_rate_instant": {"num_particles": 1},
        "minecraft:emitter_shape_point": {"direction": [1, 0, 0]},
        "minecraft:particle_lifetime_expression": {"max_lifetime": 10},
        "minecraft:particle_appearance_billboard": {"size": [0.1, 0.1]}
    });
    common
        .as_object_mut()
        .unwrap()
        .extend(components.as_object().unwrap().clone());
    let json = serde_json::json!({"particle_effect": {
        "description": {"identifier": "fixture:lifecycle", "basic_render_parameters": {"material": "particles_alpha", "texture": "fixture"}},
        "components": common
    }});
    let def = Arc::new(parse_effect(&serde_json::to_vec(&json).unwrap()).unwrap());
    let mut emitter = Emitter::new(
        1,
        def,
        ParticleAtlas::default().fallback(),
        &SpawnRequest::default(),
        1,
    );
    emitter.advance(0.001, &mut Outputs::default(), 100);
    assert_eq!(emitter.particles.len(), 1);
    emitter
}

/// Advances a fixture through the live particle update path.
fn update(emitter: &mut Emitter, dt: f32, world: &dyn ParticleWorld) {
    emitter.update_particles(dt, world, &mut Vec::new(), &mut Outputs::default());
}

#[test]
fn block_lists_match_exact_identity_in_both_directions() {
    for block in [
        "minecraft:stone",
        "minecraft:water",
        "custom:water_decor",
        "minecraft:air",
    ] {
        for (condition, expected) in [
            (
                "minecraft:particle_expire_if_in_blocks",
                block != "minecraft:stone",
            ),
            (
                "minecraft:particle_expire_if_not_in_blocks",
                block == "minecraft:stone",
            ),
        ] {
            let mut effect = emitter(serde_json::json!({condition: ["minecraft:stone"]}));
            update(&mut effect, 0.1, &CellWorld(block));
            assert_eq!(
                !effect.particles.is_empty(),
                expected,
                "{condition}, {block}"
            );
        }
    }
    let mut effect =
        emitter(serde_json::json!({"minecraft:particle_expire_if_in_blocks": ["minecraft:water"]}));
    update(&mut effect, 0.1, &CellWorld("custom:water_decor"));
    assert_eq!(effect.particles.len(), 1);
    update(&mut effect, 0.1, &CellWorld("minecraft:water"));
    assert!(effect.particles.is_empty());
}

#[test]
fn expiration_uses_updated_variables_without_one_second_cutoff() {
    let mut effect = emitter(serde_json::json!({
        "minecraft:particle_lifetime_expression": {"expiration_expression": "v.expire"},
        "minecraft:particle_initialization": {"per_update_expression": "v.expire = v.particle_age >= 2;"}
    }));
    update(&mut effect, 1.5, &EmptyWorld);
    assert_eq!(effect.particles.len(), 1);
    update(&mut effect, 0.5, &EmptyWorld);
    assert!(effect.particles.is_empty());
}

#[test]
fn maximum_age_expires_when_expression_is_false() {
    let mut effect = emitter(
        serde_json::json!({"minecraft:particle_lifetime_expression": {"max_lifetime": 0.5, "expiration_expression": 0}}),
    );
    update(&mut effect, 0.5, &EmptyWorld);
    assert!(effect.particles.is_empty());
}

#[test]
fn parametric_direction_preserves_speed_and_handles_initial_rest() {
    for (speed, expected) in [(2.0, [0.0, 2.0, 0.0]), (0.0, [0.0, 3.0, 0.0])] {
        let mut effect = emitter(serde_json::json!({
            "minecraft:particle_initial_speed": speed,
            "minecraft:particle_motion_parametric": {"relative_position": ["v.particle_age", 0, 0], "direction": [0, 3, 0], "rotation": 45}
        }));
        update(&mut effect, 0.25, &EmptyWorld);
        let particle = &effect.particles[0];
        assert_eq!(particle.pos, [0.25, 0.0, 0.0]);
        assert_eq!(particle.vel, expected);
        assert_eq!(particle.rotation, 45.0);
    }
}

#[test]
fn absent_direction_retains_velocity_and_zero_direction_is_safe() {
    for (motion, expected) in [
        (
            serde_json::json!({"relative_position": [0, 0, 0]}),
            [2.0, 0.0, 0.0],
        ),
        (serde_json::json!({"direction": [0, 0, 0]}), [0.0; 3]),
    ] {
        let mut effect = emitter(
            serde_json::json!({"minecraft:particle_initial_speed": 2, "minecraft:particle_motion_parametric": motion}),
        );
        update(&mut effect, 0.1, &EmptyWorld);
        assert_eq!(effect.particles[0].vel, expected);
    }
}

#[test]
fn authored_direction_is_evaluated_again_on_each_update() {
    let mut effect = emitter(serde_json::json!({
        "minecraft:particle_initial_speed": 2,
        "minecraft:particle_motion_parametric": {"direction": ["v.particle_age < 0.5", "v.particle_age >= 0.5", 0]}
    }));
    update(&mut effect, 0.25, &EmptyWorld);
    assert_eq!(effect.particles[0].vel, [2.0, 0.0, 0.0]);
    update(&mut effect, 0.25, &EmptyWorld);
    assert_eq!(effect.particles[0].vel, [0.0, 2.0, 0.0]);
}

#[test]
fn direction_only_motion_preserves_existing_position_and_rotation() {
    let mut effect = emitter(
        serde_json::json!({"minecraft:particle_motion_parametric": {"direction": [0, 1, 0]}}),
    );
    effect.particles[0].pos = [3.0, 4.0, 5.0];
    effect.particles[0].rotation = 30.0;
    update(&mut effect, 0.1, &EmptyWorld);
    assert_eq!(effect.particles[0].pos, [3.0, 4.0, 5.0]);
    assert_eq!(effect.particles[0].rotation, 30.0);
}

#[test]
fn negligible_direction_stops_a_moving_particle() {
    let mut effect = emitter(serde_json::json!({
        "minecraft:particle_initial_speed": 2,
        "minecraft:particle_motion_parametric": {"direction": [0, 0.00005, 0]}
    }));
    update(&mut effect, 0.1, &EmptyWorld);
    assert_eq!(effect.particles[0].vel, [0.0; 3]);
}

#[test]
fn only_speed_below_float_epsilon_uses_the_authored_vector_directly() {
    for (speed, expected) in [
        (f32::EPSILON / 2.0, 3.0),
        (f32::EPSILON * 2.0, f32::EPSILON * 2.0),
    ] {
        let mut effect = emitter(serde_json::json!({
            "minecraft:particle_initial_speed": speed,
            "minecraft:particle_motion_parametric": {"direction": [0, 3, 0]}
        }));
        update(&mut effect, 0.1, &EmptyWorld);
        assert_eq!(effect.particles[0].vel, [0.0, expected, 0.0]);
    }
}

#[test]
fn authored_empty_block_lists_do_not_expire_particles() {
    for (condition, survives) in [
        ("minecraft:particle_expire_if_in_blocks", true),
        ("minecraft:particle_expire_if_not_in_blocks", true),
    ] {
        let mut effect = emitter(serde_json::json!({condition: []}));
        update(&mut effect, 0.1, &CellWorld("minecraft:stone"));
        assert_eq!(!effect.particles.is_empty(), survives);
    }
}

/// Water in every cell west of this one.
#[derive(Default)]
struct Shore {
    x: i32,
    reads: std::cell::Cell<usize>,
}
impl ParticleWorld for Shore {
    fn solid_boxes(&self, _: [f32; 3], _: [f32; 3], _: &mut Vec<[f32; 6]>) {}
    fn light(&self, _: [i32; 3]) -> (u8, u8) {
        (0, 15)
    }
    fn fluid(&self, [x, ..]: [i32; 3]) -> Fluid {
        if x < self.x {
            Fluid::Water
        } else {
            Fluid::None
        }
    }
    fn block_identity(&self, cell: [i32; 3]) -> Option<BlockIdentity<'_>> {
        self.reads.set(self.reads.get() + 1);
        Some(BlockIdentity(match self.fluid(cell) {
            Fluid::Water => "minecraft:water",
            _ => "minecraft:air",
        }))
    }
}

#[test]
fn a_burst_checks_each_consecutive_cell_once_and_rereads_it_next_step() {
    let mut effect = emitter(serde_json::json!({
        "minecraft:particle_expire_if_in_blocks": ["minecraft:water"]
    }));
    effect.particles.clear();
    for x in [-1.5, 0.5] {
        for _ in 0..32 {
            effect.particles.push_back(Particle::new(
                [x, 0.0, 0.0],
                [0.0; 3],
                1.0,
                ParticleVars::copy_from(&[]),
            ));
        }
    }
    let mut world = Shore::default();
    update(&mut effect, 0.01, &world);
    assert_eq!(world.reads.get(), 2);
    assert_eq!(effect.particles.len(), 32);
    world.x = 1;
    update(&mut effect, 0.01, &world);
    assert_eq!(world.reads.get(), 3);
    assert!(effect.particles.is_empty());
}

#[test]
fn only_compiled_water_queries_sample_the_world() {
    #[derive(Default)]
    struct Counted(std::cell::Cell<usize>);
    impl ParticleWorld for Counted {
        fn solid_boxes(&self, _: [f32; 3], _: [f32; 3], _: &mut Vec<[f32; 6]>) {}
        fn light(&self, _: [i32; 3]) -> (u8, u8) {
            (0, 15)
        }
        fn fluid(&self, _: [i32; 3]) -> Fluid {
            self.0.set(self.0.get() + 1);
            Fluid::Water
        }
    }
    for (query, expected) in [
        ("v.is_in_water", 0),
        ("query.is_in_water_or_rain", 0),
        ("Q.IS_IN_WATER", 1),
        ("query.is_in_water", 1),
    ] {
        let mut effect = emitter(serde_json::json!({
            "minecraft:particle_lifetime_expression": {"max_lifetime": 10, "expiration_expression": query}
        }));
        let world = Counted::default();
        update(&mut effect, 0.01, &world);
        assert_eq!(world.0.get(), expected, "{query}");
        assert_eq!(effect.particles.is_empty(), expected == 1, "{query}");
    }
}

#[test]
fn an_effect_is_in_the_block_it_is_drawn_in() {
    // 32-bit positions are 1/64 block apart here, so all of these round to the shore.
    for (remainder, wet) in [(-0.004, true), (0.0, false), (0.004, false)] {
        let mut effect = emitter(serde_json::json!({
            "minecraft:particle_expire_if_in_blocks": ["minecraft:water"],
            "minecraft:particle_initialization": {"per_update_expression": "v.wet = query.is_in_water;"}
        }));
        effect.place([150_000.0, 64.5, 0.5], [remainder, 0.0, 0.0], effect.basis);
        (effect.particles[0].pos, effect.particles[0].remainder) = (effect.pos, effect.remainder);
        let shore = Shore {
            x: 150_000,
            ..Default::default()
        };
        update(&mut effect, 0.1, &shore);
        assert_eq!(effect.queries.is_in_water, f32::from(wet), "{remainder}");
        assert_eq!(effect.particles.is_empty(), wet, "{remainder}");
    }
}

#[test]
fn absent_lifetime_component_preserves_existing_admission() {
    let json = serde_json::json!({"particle_effect": {
        "description": {"identifier": "fixture:absent", "basic_render_parameters": {
            "material": "particles_alpha", "texture": "fixture"}},
        "components": {"minecraft:particle_appearance_billboard": {"size": [0.1, 0.1]}}
    }});
    assert!(parse_effect(&serde_json::to_vec(&json).unwrap()).is_none());
}

/// A place where 32-bit positions are 1/64 block apart.
const FAR: [f32; 3] = [150_000.5, 64.0, -150_000.5];

/// How far one particle has moved from `origin` after each of 100 updates, rounding included.
fn drift(
    components: serde_json::Value,
    origin: [f32; 3],
    world: &dyn ParticleWorld,
) -> Vec<[f64; 3]> {
    let mut effect = emitter(components);
    effect.pos = origin;
    effect.particles[0].pos = origin;
    (0..100)
        .map(|_| {
            update(&mut effect, 0.01, world);
            let particle = &effect.particles[0];
            [0, 1, 2].map(|axis| {
                f64::from(particle.pos[axis]) + f64::from(particle.remainder[axis])
                    - f64::from(origin[axis])
            })
        })
        .collect()
}

fn assert_same_drift(near: &[[f64; 3]], far: &[[f64; 3]]) {
    assert_eq!(near.len(), far.len());
    for (update, (near, far)) in near.iter().zip(far).enumerate() {
        for axis in 0..3 {
            assert!(
                (near[axis] - far[axis]).abs() < 1.0e-5,
                "update {update}: {near:?} {far:?}"
            );
        }
    }
}

/// Far from the origin a slow particle's step per frame is smaller than the spacing of 32-bit
/// positions. It still drifts as it does near the origin.
#[test]
fn slow_particles_drift_alike_near_and_far_from_the_origin() {
    for motion in [
        serde_json::json!({"minecraft:particle_motion_dynamic": {}}),
        serde_json::json!({"minecraft:particle_motion_parametric": {"relative_position": ["v.particle_age * 0.3", 0, 0]}}),
    ] {
        let mut components = motion;
        components["minecraft:particle_initial_speed"] = 0.3.into();
        let near = drift(components.clone(), [0.0; 3], &EmptyWorld);
        assert!(near[99][0] > 0.29, "{:?}", near[99]);
        assert_same_drift(&near, &drift(components, FAR, &EmptyWorld));
    }
}

/// A contact places the particle on the face itself, so nothing is left to add when drawing.
#[test]
fn a_particle_resting_on_a_face_keeps_no_remainder_there() {
    struct Ground;
    impl ParticleWorld for Ground {
        fn solid_boxes(&self, min: [f32; 3], _: [f32; 3], out: &mut Vec<[f32; 6]>) {
            out.push([
                min[0] - 9.0,
                63.0,
                min[2] - 9.0,
                min[0] + 9.0,
                64.0,
                min[2] + 9.0,
            ]);
        }
        fn light(&self, _: [i32; 3]) -> (u8, u8) {
            (0, 15)
        }
        fn fluid(&self, _: [i32; 3]) -> Fluid {
            Fluid::None
        }
    }
    let mut effect = emitter(serde_json::json!({
        "minecraft:particle_initial_speed": 0.3,
        "minecraft:particle_motion_dynamic": {"linear_acceleration": [0, -10, 0]},
        "minecraft:particle_motion_collision": {"collision_radius": 0.1}
    }));
    effect.particles[0].pos = [150_000.5, 64.5, 0.5];
    for _ in 0..100 {
        update(&mut effect, 0.01, &Ground);
    }
    let particle = &effect.particles[0];
    assert!(
        (particle.pos[1] - 64.1).abs() < 1.0e-3,
        "{:?}",
        particle.pos
    );
    assert_eq!(particle.remainder[1], 0.0);
}

/// Two walls facing each other along x. As in the world, a wall is found only by a query that
/// reaches into it.
struct Corridor([f32; 2]);
impl ParticleWorld for Corridor {
    fn solid_boxes(&self, min: [f32; 3], max: [f32; 3], out: &mut Vec<[f32; 6]>) {
        let [west, east] = self.0;
        if min[0] < west {
            out.push([west - 1.0, f32::MIN, f32::MIN, west, f32::MAX, f32::MAX]);
        }
        if max[0] > east {
            out.push([east, f32::MIN, f32::MIN, east + 1.0, f32::MAX, f32::MAX]);
        }
    }
    fn light(&self, _: [i32; 3]) -> (u8, u8) {
        (0, 15)
    }
    fn fluid(&self, _: [i32; 3]) -> Fluid {
        Fluid::None
    }
}

/// A step smaller than the spacing of 32-bit positions can carry a particle into a wall while its
/// rounded position stays in front of it. It still bounces in the same update as near the origin,
/// and keeps the motion along the wall that was too small to show.
#[test]
fn particles_bounce_off_walls_alike_near_and_far_from_the_origin() {
    let bounce = |origin: [f32; 3]| {
        drift(
            serde_json::json!({
                "minecraft:emitter_shape_point": {"direction": [4, 0, 3]},
                "minecraft:particle_initial_speed": 1,
                "minecraft:particle_motion_dynamic": {},
                "minecraft:particle_motion_collision": {
                    "collision_radius": 0.125, "coefficient_of_restitution": 1
                }
            }),
            origin,
            &Corridor([origin[0] - 0.375, origin[0] + 0.375]),
        )
    };
    let near = bounce([0.0; 3]);
    let farthest = |sign: f64| near.iter().map(|at| at[0] * sign).fold(0.0, f64::max);
    assert_eq!([farthest(-1.0), farthest(1.0)], [0.25; 2]);
    assert_same_drift(&near, &bounce(FAR));
}

/// The place where a particle touches a wall is rounded too, which must not put the particle
/// inside the wall, where it would no longer collide.
#[test]
fn a_particle_pressed_against_a_far_wall_stays_in_front_of_it() {
    for push in [-10, 10] {
        let walls = [FAR[0] - 0.5, FAR[0] + 0.5];
        for at in drift(
            serde_json::json!({
                "minecraft:particle_motion_dynamic": {"linear_acceleration": [push, 0, 0]},
                "minecraft:particle_motion_collision": {"collision_radius": 0.1}
            }),
            FAR,
            &Corridor(walls),
        ) {
            assert!(at[0].abs() < 0.41, "pushed by {push}: {at:?}");
        }
    }
}

#[test]
fn parametric_rotation_does_not_discard_dynamic_translation() {
    let mut effect = emitter(serde_json::json!({
        "minecraft:particle_initial_speed": 2,
        "minecraft:particle_motion_dynamic": {},
        "minecraft:particle_motion_parametric": {"rotation": "90 * v.particle_age"}
    }));
    update(&mut effect, 0.25, &EmptyWorld);
    assert_eq!(effect.particles[0].pos, [0.5, 0.0, 0.0]);
    assert_eq!(effect.particles[0].rotation, 22.5);
}

#[test]
fn local_translation_and_rotation_follow_independent_axes() {
    for (rotate, expected) in [(false, [4.5, 0.0, 0.0]), (true, [3.0, 1.5, 0.0])] {
        let mut effect = emitter(serde_json::json!({
            "minecraft:emitter_local_space": {"position": true, "rotation": rotate},
            "minecraft:emitter_shape_point": {"offset": [1,0,0], "direction": [1,0,0]},
            "minecraft:particle_initial_speed": 2,
            "minecraft:particle_motion_dynamic": {}
        }));
        let turned = [[0., 1., 0.], [-1., 0., 0.], [0., 0., 1.]];
        effect.place([3., 0., 0.], [0.; 3], turned);
        update(&mut effect, 0.25, &EmptyWorld);
        assert_eq!(effect.world_position(0).0, expected);
    }
}

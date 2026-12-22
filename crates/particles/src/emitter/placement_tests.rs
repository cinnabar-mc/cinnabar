//! However far from the origin, effects are drawn where their wearer or the particle that spawned
//! them is.

use render_model::ActorEmitterTransform;
use serde_json::{Value, json};

use super::{SpawnRequest, offset_exact};
use crate::{
    EmptyWorld, Fluid, ParticleInstance, ParticleSystem, ParticleView, ParticleWorld, Queries,
    actor::{ActorAttachment, ActorAttachmentUpdate},
    event_tests::document,
};

/// 32-bit positions are 1/128 block apart here.
const FAR: [f32; 3] = [100_000.0, 64.0, -100_000.0];
/// Axes turned a little, so every offset is rounded on both horizontal axes.
const TURNED: [[f32; 3]; 3] = [[0.8, 0.0, 0.6], [0.0, 1.0, 0.0], [-0.6, 0.0, 0.8]];

/// Updates while the emitter creeps along `x`, each step below the spacing of far 32-bit positions.
const STEPS: u8 = 20;
const STEP: f32 = 0.0031;

/// The size that tells the particles of `test:child` from the smaller ones of their parent.
const CHILD_SIZE: f32 = 0.3;

/// Ground whose surface is at this height.
struct Ground(f32);

impl ParticleWorld for Ground {
    fn solid_boxes(&self, min: [f32; 3], max: [f32; 3], out: &mut Vec<[f32; 6]>) {
        let Self(top) = *self;
        if min[1] < top {
            let (west, north) = (min[0] - 1.0, min[2] - 1.0);
            out.push([west, top - 1.0, north, max[0] + 1.0, top, max[2] + 1.0]);
        }
    }
    fn light(&self, _: [i32; 3]) -> (u8, u8) {
        (0, 15)
    }
    fn fluid(&self, _: [i32; 3]) -> Fluid {
        Fluid::None
    }
}

/// `components` over a default that emits one particle beside its emitter.
fn beside(components: &Value) -> Value {
    let mut all = json!({
        "minecraft:emitter_shape_point": {"offset": [0.1, 0.2, 0], "direction": [1, 0, 0]}
    });
    all.as_object_mut()
        .unwrap()
        .extend(components.as_object().unwrap().clone());
    all
}

/// A system near `origin` that knows `test:budget`, made of `components` and `events`, and
/// `test:child`, which leaves one resting particle.
fn system(components: Value, events: Value, origin: [f32; 3]) -> ParticleSystem {
    let mut child: Value = serde_json::from_slice(&document(
        json!({"minecraft:particle_appearance_billboard": {"size": [CHILD_SIZE, CHILD_SIZE]}}),
        json!({}),
    ))
    .unwrap();
    child["particle_effect"]["description"]["identifier"] = json!("test:child");
    let mut system = ParticleSystem::default();
    assert!(system.register_effect(&document(components, events)));
    assert!(system.register_effect(&serde_json::to_vec(&child).unwrap()));
    system.set_camera(origin);
    system
}

/// What a camera looking at `origin` draws.
fn draw(system: &mut ParticleSystem, origin: [f32; 3]) -> Vec<ParticleInstance> {
    let view = ParticleView {
        position: [origin[0], origin[1], origin[2] + 8.0],
        right: [1.0, 0.0, 0.0],
        up: [0.0, 1.0, 0.0],
        forward: [0.0, 0.0, -1.0],
        half_diagonal: 1.0,
    };
    system.build_draw(&view, &EmptyWorld).opaque
}

fn is_child(particle: &ParticleInstance) -> bool {
    particle.axis_x[0] > CHILD_SIZE / 2.0
}

/// Where the particles are drawn after each step of a worn effect, as offsets from `origin`.
/// Children come last.
fn drawn(
    components: &Value,
    events: &Value,
    world: &dyn ParticleWorld,
    origin: [f32; 3],
) -> Vec<Vec<(bool, [f64; 3])>> {
    let mut system = system(components.clone(), events.clone(), origin);
    let place = |step: u8| offset_exact(origin, [0.0; 3], [STEP * f32::from(step), 0.0, 0.0]);
    let (position, position_remainder) = place(1);
    let id = system
        .spawn(&SpawnRequest {
            effect: "test:budget".into(),
            position,
            position_remainder,
            basis: Some(TURNED),
            ..SpawnRequest::default()
        })
        .unwrap();
    (1..=STEPS)
        .map(|step| {
            // The first update draws from where the effect was started.
            if step > 1 {
                let (position, remainder) = place(step);
                system.set_transform(id, position, remainder, TURNED);
            }
            system.tick(0.1, world);
            let mut offsets: Vec<_> = draw(&mut system, origin)
                .iter()
                .map(|particle| {
                    let offset = [0, 1, 2].map(|axis| {
                        f64::from(particle.center_light[axis])
                            + f64::from(particle.center_remainder()[axis])
                            - f64::from(origin[axis])
                    });
                    (is_child(particle), offset)
                })
                .collect();
            offsets.sort_by(|(a_child, a), (b_child, b)| {
                a_child.cmp(b_child).then(a[0].total_cmp(&b[0]))
            });
            offsets
        })
        .collect()
}

fn assert_drawn_alike(kind: &str, near: &[Vec<(bool, [f64; 3])>], far: &[Vec<(bool, [f64; 3])>]) {
    for (step, (near, far)) in near.iter().zip(far).enumerate() {
        assert_eq!(near.len(), far.len(), "{kind}, step {step}");
        for ((near_child, near), (far_child, far)) in near.iter().zip(far) {
            assert_eq!(near_child, far_child, "{kind}, step {step}");
            let alike = (0..3).all(|axis| (near[axis] - far[axis]).abs() < 1.0e-5);
            assert!(alike, "{kind}, step {step}: {near:?} {far:?}");
        }
    }
}

#[test]
fn worn_effects_are_drawn_alike_near_and_far_from_the_origin() {
    for (kind, extra) in [
        (
            "following its emitter",
            json!({
                "minecraft:emitter_local_space": {"position": true, "rotation": true},
                "minecraft:particle_initial_speed": 0.3,
                "minecraft:particle_motion_dynamic": {}
            }),
        ),
        (
            "placed around its emitter",
            json!({"minecraft:particle_motion_parametric": {
                "relative_position": ["v.particle_age * 0.3", 0, 0]
            }}),
        ),
        (
            "left behind by its emitter",
            json!({
                "minecraft:particle_initial_speed": 0.3,
                "minecraft:particle_motion_dynamic": {}
            }),
        ),
        (
            "left behind up to a plane beside its emitter",
            json!({
                "minecraft:particle_initial_speed": 0.3,
                "minecraft:particle_motion_dynamic": {},
                "minecraft:particle_kill_plane": [1, 0, 0, -0.212]
            }),
        ),
    ] {
        let mut components = beside(&extra);
        for (name, value) in [
            (
                "minecraft:emitter_rate_steady",
                json!({"spawn_rate": 10, "max_particles": 30}),
            ),
            (
                "minecraft:emitter_lifetime_once",
                json!({"active_time": 10}),
            ),
            (
                "minecraft:particle_lifetime_expression",
                json!({"max_lifetime": 10}),
            ),
        ] {
            components[name] = value;
        }
        let near = drawn(&components, &json!({}), &EmptyWorld, [0.0; 3]);
        assert!(near.last().unwrap().len() >= 5, "{kind}: {near:?}");
        let far = drawn(&components, &json!({}), &EmptyWorld, FAR);
        assert_drawn_alike(kind, &near, &far);
    }
}

#[test]
fn effects_spawned_by_events_start_where_their_particle_is_drawn() {
    let events =
        json!({"leave": {"particle_effect": {"effect": "test:child", "type": "particle"}}});
    let moving = json!({
        "minecraft:particle_initial_speed": 0.3,
        "minecraft:particle_motion_dynamic": {}
    });
    let on_lifetime = |event: Value| {
        let mut components = beside(&moving);
        components["minecraft:particle_lifetime_events"] = event;
        components
    };
    let mut cases = Vec::new();
    for (kind, event) in [
        ("creation", json!({"creation_event": "leave"})),
        ("timeline", json!({"timeline": {"0.25": "leave"}})),
        ("expiration", json!({"expiration_event": "leave"})),
        (
            "travel",
            json!({"travel_distance_events": [{"distance": 0.05, "events": ["leave"]}]}),
        ),
        (
            "looping travel",
            json!({"looping_travel_distance_events": [{"distance": 0.05, "events": ["leave"]}]}),
        ),
    ] {
        let components = on_lifetime(event);
        let mut local = components.clone();
        local["minecraft:emitter_local_space"] = json!({"position": true, "rotation": true});
        cases.push((format!("{kind} in world space"), components));
        cases.push((format!("{kind} in local space"), local));
    }
    let mut landing = beside(&moving);
    landing["minecraft:particle_motion_collision"] =
        json!({"collision_radius": 0.05, "events": [{"event": "leave"}]});
    landing["minecraft:emitter_shape_point"]["direction"] = json!([1, -1, 0]);
    cases.push(("contact".into(), landing));

    for (kind, components) in cases {
        let near = drawn(&components, &events, &Ground(0.0), [0.0; 3]);
        let children = near.iter().flatten().filter(|(child, _)| *child).count();
        assert!(children > 0, "{kind}: {near:?}");
        let far = drawn(&components, &events, &Ground(FAR[1]), FAR);
        assert_drawn_alike(&kind, &near, &far);
    }
}

/// The host places a bound effect by the actor's position and the offset the effect was given.
#[test]
fn effects_bound_by_events_keep_the_exact_offset_of_their_particle() {
    const OFFSET: [f32; 3] = [0.0, 1.0, 0.0];
    const IDENTITY: [[f32; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    let moved = [FAR[0] + 1.0, FAR[1], FAR[2]];
    for attached in [false, true] {
        let mut system = system(
            beside(&json!({"minecraft:particle_lifetime_events": {"creation_event": "bind"}})),
            json!({"bind": {"particle_effect": {"effect": "test:child", "type": "emitter_bound"}}}),
            FAR,
        );
        let (position, position_remainder) = offset_exact(FAR, [0.0; 3], [STEP, 1.0, STEP]);
        system.spawn(&SpawnRequest {
            effect: "test:budget".into(),
            position,
            position_remainder,
            basis: Some(TURNED),
            bound: (!attached).then_some((7, OFFSET)),
            actor_attachment: attached.then(|| ActorAttachment {
                runtime_id: 7,
                spawn_revision: 1,
                locator: None,
                queries: Box::default(),
                entered_tick: 0,
                world_offset: OFFSET,
            }),
            ..SpawnRequest::default()
        });
        system.tick(0.01, &EmptyWorld);
        let mut offsets = Vec::new();
        if attached {
            system.update_actor_attachments(|attachment| {
                offsets.push(attachment.world_offset);
                let transform = ActorEmitterTransform {
                    position: moved,
                    basis: IDENTITY,
                };
                ActorAttachmentUpdate::Placed(transform, Queries::default())
            });
        } else {
            system.update_bound_emitters(|_, offset| {
                offsets.push(offset);
                Some((moved, IDENTITY))
            });
        }
        let [parent, child] = offsets[..] else {
            panic!("attached {attached}: {offsets:?}");
        };
        assert_eq!(parent, OFFSET);
        for (axis, expected) in [0.08, 1.2, 0.06].into_iter().enumerate() {
            assert!(
                (child[axis] - expected).abs() < 1.0e-5,
                "attached {attached}: {child:?}"
            );
        }

        // Its next particle appears exactly where the host moved it.
        system.tick(0.01, &EmptyWorld);
        let drawn = draw(&mut system, FAR);
        let child = drawn.iter().find(|particle| is_child(particle)).unwrap();
        assert_eq!(child.center_light[..3], moved, "attached {attached}");
        assert_eq!(child.center_remainder(), [0.0; 3], "attached {attached}");
    }
}

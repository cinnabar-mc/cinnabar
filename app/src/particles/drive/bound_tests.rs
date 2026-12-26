//! An effect that a packet binds to an actor keeps its exact offset, however far from the origin.
use super::*;
use particles::{EmptyWorld, ParticleView, TOTEM_PARTICLE_EFFECT};

#[test]
fn packet_effects_are_drawn_at_their_exact_offset_from_a_far_actor() {
    const OFFSET: [f32; 3] = [0.0031, 1.5, -0.0023];
    let mut stream = totem_tests::stream();
    stream
        .submit(
            3,
            protocol::WorldEvent::Actor(protocol::ActorEvent::Move(protocol::ActorMoveEvent {
                dimension: 0,
                runtime_id: 42,
                // 32-bit positions are 1/128 block apart here.
                position: [Some(100_000.0), Some(64.0), Some(-100_000.0)],
                position_origin: protocol::ActorPositionOrigin::Feet,
                pitch: None,
                yaw: None,
                head_yaw: None,
                on_ground: None,
                teleported: true,
                force_local_move: false,
                player_mode: None,
                source_tick: None,
                interpolation: Default::default(),
            })),
        )
        .unwrap();
    stream.advance_actor_interpolation_ticks(1);
    let actor = stream.authority().actor(42).unwrap().position;
    assert_eq!(actor[0], 100_000.0);

    let mut system = totem_tests::system();
    system.set_camera(actor);
    route_spawn(
        &mut system,
        &stream,
        &SpawnParticleEffectEvent {
            dimension: 0,
            actor_unique_id: Some(42),
            position: OFFSET,
            effect: TOTEM_PARTICLE_EFFECT.into(),
            molang_variables: None,
        },
        None,
    );
    follow_bound_emitters(&mut system, &stream);
    system.tick(0.025, &EmptyWorld);
    let [x, y, z] = actor.map(f64::from);
    let view = ParticleView {
        position: [x, y, z + 4.0],
        right: [1.0, 0.0, 0.0],
        up: [0.0, 1.0, 0.0],
        forward: [0.0, 0.0, -1.0],
        half_diagonal: 1.0,
    };
    let drawn = system.build_draw(&view, &EmptyWorld).opaque;
    assert!(!drawn.is_empty());
    for particle in drawn {
        for axis in 0..3 {
            let offset = f64::from(particle.center_light[axis])
                + f64::from(particle.center_remainder()[axis])
                - f64::from(actor[axis]);
            assert!(
                (offset - f64::from(OFFSET[axis])).abs() < 1.0e-6,
                "axis {axis}: {offset}"
            );
        }
    }
}

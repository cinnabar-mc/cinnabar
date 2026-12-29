use super::*;
use assets::facts::ParticleEffect;
use protocol::{
    ActorActionEvent, ActorActionKind, ActorEvent, ActorKind, ActorMetadata, ActorMetadataValue,
    ActorRemoveEvent, ActorSpawnEvent, ItemActorEvent, WorldBootstrap, WorldEvent,
};
use protocol_ids::ActorDataKey;
use std::time::Duration;

/// Starts the real drive with one visible particle per authored effect.
fn scene(count: u64, far: f32) -> App {
    let mut stream = WorldStream::new(WorldBootstrap {
        dimension: 0,
        local_player_runtime_id: 1,
        local_player_unique_id: 1,
        player_position: [far, 0.0, far],
        world_spawn_position: [0; 3],
        air_network_id: 0,
        block_network_ids_are_hashes: true,
    });
    for id in 2..2 + count {
        spawn(&mut stream, id - 1, id, "minecraft:wither", far);
    }
    let mut simulation = ParticleSimulation::default();
    for (effect, color) in [
        (ParticleEffect::BasicSmokeParticle, "[1,0,0,1]"),
        (ParticleEffect::WitherBossInvulnerable, "[0,1,0,1]"),
        (ParticleEffect::CriticalHitEmitter, "[0,0,1,1]"),
    ] {
        let name = effect.identifier();
        let json = format!(
            r#"{{"particle_effect":{{"description":{{"identifier":"{name}","basic_render_parameters":{{"material":"particles_alpha","texture":"test"}}}},"components":{{"minecraft:emitter_rate_instant":{{"num_particles":1}},"minecraft:emitter_lifetime_once":{{"active_time":1}},"minecraft:emitter_shape_point":{{}},"minecraft:particle_lifetime_expression":{{"max_lifetime":1}},"minecraft:particle_appearance_billboard":{{"size":[0.05,0.05]}},"minecraft:particle_appearance_tinting":{{"color":{color}}}}}}}}}"#
        );
        assert!(simulation.register_effect(json.as_bytes()));
    }
    let mut app = App::new();
    configure_particles(&mut app);
    let mut time = Time::<()>::default();
    time.advance_by(Duration::from_millis(16));
    app.insert_resource(time)
        .insert_resource(simulation)
        .insert_resource(ClientWorld::with_stream(stream))
        .init_resource::<ParticleGpuFrame>()
        .init_resource::<session_world::visibility::CaveVisibilityCache>()
        .insert_resource(crate::runtime::network::registry_test_support::collision_resource())
        .add_message::<client_audio::audio::LocalBlockCue>()
        .add_message::<client_audio::audio::predicted::LocalEatingCue>();
    app
}

/// Spawns an actor with shield and spawn effects enabled for Withers.
fn spawn(stream: &mut WorldStream, sequence: u64, id: u64, name: &str, far: f32) {
    stream
        .submit(
            sequence,
            WorldEvent::Actor(ActorEvent::Spawn(ActorSpawnEvent {
                dimension: 0,
                runtime_id: id,
                unique_id: id as i64,
                kind: ActorKind::Entity {
                    identifier: name.into(),
                },
                position: [far, 0.0, far],
                velocity: [0.0; 3],
                pitch: 0.0,
                yaw: 45.0,
                head_yaw: 45.0,
                body_yaw: 45.0,
                held_item: Default::default(),
                metadata: [ActorMetadata {
                    key: ActorDataKey::InvulnerableTicks.wire_value(),
                    value: ActorMetadataValue::Int(10),
                }]
                .into(),
                attributes: [].into(),
                properties: [].into(),
                links: [].into(),
            })),
        )
        .unwrap();
}

/// Advances the actor simulation independently of presentation.
fn advance(app: &mut App, ticks: u32) {
    app.world_mut()
        .resource_mut::<ClientWorld>()
        .stream_mut()
        .unwrap()
        .advance_actor_interpolation_frame(ticks);
}

/// Restores a camera looking at the actors.
fn camera(app: &mut App, far: f32) {
    app.world_mut().spawn((
        FlyCamera::default(),
        Transform::from_xyz(far, 2.0, far + 64.0),
        CameraPositionRemainder::default(),
        Projection::Perspective(Default::default()),
    ));
}

/// Counts visible smoke, swirl and critical hit instances in the published frame.
fn counts(app: &App) -> [usize; 3] {
    let frame = app.world().resource::<ParticleGpuFrame>();
    let mut counts = [0; 3];
    for particle in frame.opaque.iter().chain(&*frame.blend).chain(&*frame.add) {
        let channel = particle.color[..3].iter().position(|&c| c > 0.5).unwrap();
        counts[channel] += 1;
    }
    counts
}

#[test]
fn live_density_changes_retire_old_draws_and_never_replay_hidden_ticks() {
    use ui::ParticleDensity::*;
    let mut app = scene(8, 0.0);
    camera(&mut app, 0.0);
    app.init_resource::<client_state::RuntimeSettings>();
    for (density, ticks, expected) in [
        (All, 1, 72),
        (Off, 2, 0),
        (Minimal, 0, 0),
        (Minimal, 1, 9),
        (Off, 1, 0),
        (Decreased, 1, 36),
        (Off, 0, 0),
        (All, 1, 72),
    ] {
        let mut user = ui::UserSettings::default();
        user.video.particles = density;
        app.world_mut()
            .resource_mut::<client_state::RuntimeSettings>()
            .replace_user_settings(user);
        if ticks > 0 {
            advance(&mut app, ticks);
        }
        app.update();
        let system = app.world().resource::<ParticleSimulation>();
        assert_eq!(system.live_particles(), expected, "{density:?}");
        assert_eq!(counts(&app).iter().sum::<usize>(), expected, "{density:?}");
    }
}

#[test]
fn wither_wave_emits_every_effect_from_both_ticks() {
    for bosses in [30, 50] {
        let mut app = scene(bosses, 0.0);
        camera(&mut app, 0.0);
        advance(&mut app, 2);
        app.update();
        let smoke = bosses as usize * 2 * 3;
        assert_eq!(counts(&app), [smoke, smoke * 2, 0], "{bosses} Withers");
    }
}

#[test]
fn wither_wave_survives_later_critical_hits_in_the_same_frame() {
    let mut app = scene(30, 0.0);
    camera(&mut app, 0.0);
    advance(&mut app, 2);
    let mut world = app.world_mut().resource_mut::<ClientWorld>();
    let stream = world.stream_mut().unwrap();
    for sequence in 31..31 + client_world::COMMITTED_PARTICLE_CAPACITY as u64 {
        stream
            .submit(
                sequence,
                WorldEvent::ItemActor(ItemActorEvent::Action(ActorActionEvent {
                    actor_runtime_ids: [2].into(),
                    kind: ActorActionKind::CriticalHit,
                    data: 1.0,
                    swing_source: None,
                })),
            )
            .unwrap();
    }
    app.update();
    assert_eq!(
        counts(&app),
        [180, 360, client_world::COMMITTED_PARTICLE_CAPACITY]
    );
}

#[test]
fn wither_wave_survives_camera_recovery_on_a_zero_tick_frame() {
    let mut app = scene(30, 0.0);
    for _ in 0..3 {
        advance(&mut app, 1);
        app.update();
        assert_eq!(counts(&app), [0, 0, 0]);
    }
    camera(&mut app, 0.0);
    advance(&mut app, 0);
    app.update();
    assert_eq!(counts(&app), [270, 540, 0]);
    advance(&mut app, 0);
    app.update();
    assert_eq!(counts(&app), [270, 540, 0]);
}

#[test]
fn wither_effects_keep_their_offsets_at_twenty_million_blocks() {
    let positions = |far: f32| {
        let mut app = scene(1, far);
        camera(&mut app, far);
        advance(&mut app, 1);
        app.update();
        assert_eq!(counts(&app), [3, 6, 0]);
        let frame = app.world().resource::<ParticleGpuFrame>();
        let mut positions = frame
            .opaque
            .iter()
            .chain(&*frame.blend)
            .chain(&*frame.add)
            .map(|p| {
                let position: [f64; 3] = std::array::from_fn(|axis| {
                    let base = if axis == 1 { 0.0 } else { f64::from(far) };
                    (f64::from(p.center_light[axis]) - base) + f64::from(p.center_remainder()[axis])
                });
                position
            })
            .collect::<Vec<_>>();
        positions.sort_by(|a, b| a[0].total_cmp(&b[0]));
        positions
    };
    for (near, far) in positions(0.0).into_iter().zip(positions(20_000_000.0)) {
        for (a, b) in near.into_iter().zip(far) {
            assert!((a - b).abs() < 1e-5, "{near:?} vs {far:?}");
        }
    }
}

#[test]
fn unstarted_wither_effects_expire_with_their_actor_lifetime() {
    for initial_camera in [None, Some(false), Some(true)] {
        for (remove, replacement) in [
            (true, None),
            (true, Some("minecraft:pig")),
            (true, Some("minecraft:wither")),
            (false, Some("minecraft:pig")),
            (false, Some("minecraft:wither")),
        ] {
            let mut app = scene(2, 0.0);
            advance(&mut app, 1);
            if let Some(has_camera) = initial_camera {
                if has_camera {
                    camera(&mut app, 0.0);
                    app.world_mut().insert_resource(Time::<()>::default());
                }
                app.update();
                assert_eq!(counts(&app), [0, 0, 0]);
            }
            let mut world = app.world_mut().resource_mut::<ClientWorld>();
            let stream = world.stream_mut().unwrap();
            if remove {
                stream
                    .submit(
                        3,
                        WorldEvent::Actor(ActorEvent::Remove(ActorRemoveEvent {
                            dimension: 0,
                            unique_id: 2,
                        })),
                    )
                    .unwrap();
            }
            if let Some(name) = replacement {
                spawn(stream, 3 + u64::from(remove), 2, name, 0.0);
            }
            if initial_camera == Some(true) {
                app.world_mut()
                    .resource_mut::<Time<()>>()
                    .advance_by(Duration::from_millis(16));
            } else {
                camera(&mut app, 0.0);
            }
            advance(&mut app, 0);
            app.update();
            assert_eq!(
                counts(&app),
                [3, 6, 0],
                "{initial_camera:?}, {remove}, {replacement:?}"
            );
            advance(&mut app, 1);
            app.update();
            let new_ticks = if replacement == Some("minecraft:wither") {
                2
            } else {
                1
            };
            assert_eq!(counts(&app), [3 + 3 * new_ticks, 6 + 6 * new_ticks, 0]);
        }
    }
}

#[test]
fn paused_camera_recovery_drops_retired_sources_before_trimming_the_wave() {
    let mut app = scene(92, 0.0);
    for _ in 0..10 {
        advance(&mut app, 1);
        app.update();
    }
    camera(&mut app, 0.0);
    app.world_mut().insert_resource(Time::<()>::default());
    advance(&mut app, 0);
    app.update();
    assert_eq!(counts(&app), [0, 0, 0]);
    let mut world = app.world_mut().resource_mut::<ClientWorld>();
    let stream = world.stream_mut().unwrap();
    for id in 3..=93 {
        stream
            .submit(
                90 + id,
                WorldEvent::Actor(ActorEvent::Remove(ActorRemoveEvent {
                    dimension: 0,
                    unique_id: id as i64,
                })),
            )
            .unwrap();
    }
    app.world_mut()
        .resource_mut::<Time<()>>()
        .advance_by(Duration::from_millis(16));
    advance(&mut app, 0);
    app.update();
    assert_eq!(counts(&app), [30, 60, 0]);
}

#[test]
fn crowded_camera_recovery_delivers_overflow_when_the_first_wave_expires() {
    let mut app = scene(92, 0.0);
    for _ in 0..10 {
        advance(&mut app, 1);
        app.update();
    }
    camera(&mut app, 0.0);
    advance(&mut app, 0);
    app.update();
    let first = counts(&app);
    assert_eq!(first.iter().sum::<usize>(), particles::MAX_LIVE_PARTICLES);
    for _ in 0..6 {
        app.world_mut()
            .resource_mut::<Time<()>>()
            .advance_by(Duration::from_millis(250));
        advance(&mut app, 0);
        app.update();
    }
    let rest = counts(&app);
    assert_eq!(
        [first[0] + rest[0], first[1] + rest[1], first[2] + rest[2]],
        [2760, 5520, 0]
    );
    assert_eq!(
        app.world_mut()
            .resource_mut::<ParticleInbox>()
            .events
            .drain()
            .count(),
        0
    );
}

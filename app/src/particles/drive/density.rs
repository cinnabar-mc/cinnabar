//! Local particle density never changes the delivery of level, status or animation audio.

use super::*;
use ui::ParticleDensity;

pub(super) fn configure(density: ParticleDensity, system: &mut ParticleSystem) -> bool {
    system.set_emission_stride(match density {
        ParticleDensity::All => 1,
        ParticleDensity::Decreased => 2,
        ParticleDensity::Minimal => 8,
        ParticleDensity::Off => return false,
    });
    true
}

pub(super) fn discard_visuals(
    inbox: &mut ParticleInbox,
    system: &mut ParticleSystem,
    frame: &mut ResMut<ParticleGpuFrame>,
    splashes: Option<ResMut<RainSplashQueue>>,
) {
    // The actor tracker can retain completed effects even with zero live emitters.
    system.clear_visuals();
    if frame.bypass_change_detection().clear_instances() {
        frame.set_changed();
    }
    if let Some(mut splashes) = splashes {
        splashes.positions.clear();
    }
    inbox.actor_commands.clear();
    inbox.events = ParticleQueue::default();
    inbox.notices.clear();
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;
    use bevy::prelude::World;

    #[test]
    fn off_still_places_clip_audio_on_the_published_first_person_hand() {
        let (stream, rig, mut system) = crate::particles::actors::tests::local_hand_fixture();
        let actor = stream.authority().actor_lifetime(42).unwrap();
        system.actor_bindings.extend_entity(&serde_json::json!({
            "minecraft:client_entity":{"description":{"identifier":"test:particle_actor",
                "sound_effects":{"click":"test.click"}}}
        }));
        system.actor_bindings.insert_animations(&serde_json::json!({
            "animations":{"animation.test.use":{
                "particle_effects":{"0.0":{"effect":"idle","locator":"tip"}},
                "sound_effects":{"0.0":{"effect":"click","locator":"tip"}}
            }}
        }));
        assert_eq!(
            system
                .actor_bindings
                .clip_effects("test:particle_actor", "animation.test.use", -1.0, 0.1)
                .count(),
            2
        );
        let mut settings = client_state::RuntimeSettings::default();
        let mut user = ui::UserSettings::default();
        user.video.particles = ParticleDensity::Off;
        settings.replace_user_settings(user);
        let mut hand = render_scene::HandRigScene::default();
        hand.set_model_layers(Some(std::f32::consts::FRAC_PI_2));
        let mut app = App::new();
        configure_particles(&mut app);
        app.insert_resource(settings)
            .insert_resource(hand)
            .insert_resource(render_scene::ActorRenderFrame {
                rig,
                ..Default::default()
            })
            .insert_resource(ClientWorld::with_stream(stream))
            .insert_resource(ParticleSimulation(system))
            .init_resource::<ParticleGpuFrame>()
            .init_resource::<Time>()
            .init_resource::<session_world::visibility::CaveVisibilityCache>()
            .insert_resource(crate::runtime::network::registry_test_support::collision_resource())
            .add_message::<client_audio::audio::LocalBlockCue>()
            .add_message::<client_audio::audio::predicted::LocalEatingCue>();
        app.world_mut().spawn((
            FlyCamera::default(),
            Transform::from_xyz(10.0, 20.0, 30.0),
            CameraPositionRemainder::default(),
            Projection::Perspective(bevy::camera::PerspectiveProjection {
                fov: 2.0 * 2_f32.atan(),
                // Match the native world camera so the hand and world use the same depth.
                near: render_api::CAMERA_NEAR_PLANE_BLOCKS,
                near_clip_plane: bevy::math::Vec4::new(
                    0.0,
                    0.0,
                    -1.0,
                    -render_api::CAMERA_NEAR_PLANE_BLOCKS,
                ),
                ..Default::default()
            }),
        ));
        app.world_mut()
            .resource_mut::<ParticleInbox>()
            .clip_effects
            .push(ActorClipEffects {
                actor,
                entity: "test:particle_actor".into(),
                animation: "animation.test.use".into(),
                after: -1.0,
                until: 0.1,
            });
        app.update();
        let mut system = app.world_mut().resource_mut::<ParticleSimulation>();
        assert_eq!(system.emitter_count(), 0);
        let sounds = system.take_sounds();
        assert_eq!(sounds.len(), 1);
        assert_eq!(sounds[0].name.as_ref(), "test.click");
        assert_eq!(sounds[0].position, [10.5, 21.0, 28.0]);
    }

    #[test]
    fn disabling_particles_discards_draws_and_preserves_pending_audio() {
        let mut world = World::new();
        world.insert_resource(ParticleGpuFrame {
            blend: vec![particles::ParticleInstance::default()].into(),
            ..Default::default()
        });
        world.insert_resource(RainSplashQueue {
            positions: vec![[0.0; 3]],
        });
        world
            .run_system_once(
                |mut frame: ResMut<ParticleGpuFrame>, splashes: ResMut<RainSplashQueue>| {
                    let mut system = totem_tests::system();
                    let mut inbox = ParticleInbox::default();
                    inbox.level_audio.push((2001, [0.0; 3], 7));
                    let burst = SpawnRequest {
                        effect: "totem_manual".into(),
                        manual_count: Some(16),
                        ..Default::default()
                    };
                    assert!(configure(ParticleDensity::Minimal, &mut system));
                    system.spawn(&burst).unwrap();
                    system.tick(0.01, &particles::EmptyWorld);
                    assert_eq!(system.live_particles(), 2);
                    system.push_sound(particles::ParticleSound {
                        name: "test".into(),
                        position: [0.0; 3],
                    });
                    assert!(!configure(ParticleDensity::Off, &mut system));
                    discard_visuals(&mut inbox, &mut system, &mut frame, Some(splashes));
                    assert_eq!(
                        (
                            frame.instance_count(),
                            system.live_particles(),
                            system.emitter_count()
                        ),
                        (0, 0, 0)
                    );
                    assert_eq!(inbox.take_level_audio(), [(2001, [0.0; 3], 7)]);
                    assert_eq!(system.take_sounds().len(), 1);
                    assert!(configure(ParticleDensity::All, &mut system));
                    system.spawn(&burst).unwrap();
                    system.tick(0.01, &particles::EmptyWorld);
                    assert_eq!(system.live_particles(), 16);
                },
            )
            .unwrap();
        assert!(world.resource::<RainSplashQueue>().positions.is_empty());
    }
}

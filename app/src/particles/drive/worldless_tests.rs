use super::*;

/// A sound the ended world left queued would otherwise play in the next one.
#[test]
fn a_frame_without_a_world_drops_queued_level_sounds() {
    let mut app = App::new();
    configure_particles(&mut app);
    app.init_resource::<Time>()
        .init_resource::<ParticleSimulation>()
        .init_resource::<ParticleGpuFrame>()
        .init_resource::<ClientWorld>()
        .init_resource::<session_world::visibility::CaveVisibilityCache>()
        .insert_resource(crate::runtime::network::registry_test_support::collision_resource())
        .add_message::<client_audio::audio::LocalBlockCue>()
        .add_message::<client_audio::audio::predicted::LocalEatingCue>();
    app.world_mut()
        .resource_mut::<ParticleInbox>()
        .level_audio
        .push((2001, [0.5; 3], 7));

    app.update();

    assert!(
        app.world()
            .resource::<ParticleInbox>()
            .level_audio
            .is_empty()
    );
}

/// Actors can pass effects in the frame that first presents their session or dimension, before
/// the drive notices the change.
#[test]
fn a_new_identity_keeps_the_clip_effects_its_own_actors_queued() {
    let span = |session_id, dimension| ActorClipEffects {
        actor: actor_animation::ActorLifetimeId {
            session_id,
            dimension,
            runtime_id: 1,
            spawn_revision: 0,
        },
        entity: "test:gun".into(),
        animation: "animation.fire".into(),
        after: -1.0,
        until: 0.05,
    };
    let mut inbox = ParticleInbox {
        clip_effects: vec![span(1, 0), span(2, 1), span(2, 0)],
        ..ParticleInbox::default()
    };
    inbox.retain_identity((2, 0));
    assert_eq!(inbox.clip_effects, [span(2, 0)]);
}

/// Publication writes the pose the particle drive reads. Reject an ambiguous schedule even
/// when Bevy happens to pick the publisher first on this machine.
#[test]
fn particles_read_an_unambiguous_published_actor_frame() {
    use bevy::ecs::schedule::{LogLevel, ScheduleBuildSettings};
    use client_presentation::actor_publication::publish_actor_render_frame;
    use client_state::ClientFrameSet;

    let mut app = App::new();
    crate::game_frame::configure_client_frame_schedule(&mut app);
    configure_particles(&mut app);
    app.add_systems(
        Update,
        publish_actor_render_frame.in_set(ClientFrameSet::ActorPublication),
    );
    app.world_mut().schedule_scope(Update, |world, schedule| {
        schedule.set_build_settings(ScheduleBuildSettings {
            ambiguity_detection: LogLevel::Error,
            ..Default::default()
        });
        schedule.initialize(world).unwrap();
    });
}

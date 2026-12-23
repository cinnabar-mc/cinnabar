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
        .init_resource::<crate::runtime::visibility::CaveVisibilityCache>()
        .insert_resource(crate::runtime::network::session_registries::tests::collision_resource())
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

use super::*;
use crate::environment::CameraMediumState;
use crate::runtime::world::camera_environment::update_camera_medium;
use client_presentation::camera::FlyCamera;
use client_presentation::environment::{
    EnvironmentContext, atmosphere::derive_profiled_atmosphere_frame, fog::FogBindings,
};
use session_world::ClientWorld;

#[test]
fn camera_environment_samples_the_live_biome_for_atmosphere_profiles() {
    let position = [4.5, 1.0, 4.5];
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        local_player_runtime_id: 1,
        dimension: 0,
        player_position: position,
        world_spawn_position: [0; 3],
        air_network_id: protocol::air_network_id(false),
        block_network_ids_are_hashes: false,
    });
    stream
        .submit(
            1,
            WorldEvent::BiomeDefinitions(BiomeDefinitionsEvent {
                definitions: Arc::from([BiomeDefinitionEvent {
                    biome_id: Some(42),
                    name: Arc::from("test:camera"),
                    temperature: -0.5,
                    downfall: 0.5,
                    snow_foliage: 0.0,
                    max_snow_accumulation: None,
                    map_water_color: 0xff44_6688,
                }]),
            }),
        )
        .unwrap();
    let mut payload = overworld_biome_payload();
    payload[1] = 84;
    stream
        .submit(
            2,
            WorldEvent::LevelChunk(LevelChunkEvent {
                dimension: 0,
                x: 0,
                z: 0,
                mode: LevelChunkMode::LimitedRequests { highest: 1 },
                payload,
            }),
        )
        .unwrap();
    stream
        .submit(3, WorldEvent::ChunkRadiusUpdated(16))
        .unwrap();
    complete_world_stream_decodes(&mut stream);

    let base = assets::RuntimeAtmosphereAssets::decode(
        &assets::carriers::startup::test_carriers::synthetic_atmosphere_blob(),
    )
    .unwrap();
    let atmosphere = Arc::new(
        base.with_resource_pack_overrides(
            &[],
            &[assets::BiomeVisualProfile {
                biome_identifier: "test:camera".into(),
                fog_identifier: "test:fog".into(),
                atmosphere_identifier: "test:atmosphere".into(),
                lighting_identifier: "test:lighting".into(),
                sky_rgb8: Some(0x0c2238),
            }],
            &[assets::FogProfile {
                identifier: "test:fog".into(),
                distances: Box::new([assets::FogDistance {
                    medium: assets::FogMedium::Air,
                    mode: assets::FogDistanceMode::RenderRelative,
                    start_bits: 0.0_f32.to_bits(),
                    end_bits: 1.0_f32.to_bits(),
                    rgb8: 0,
                    transition: None,
                }]),
            }],
        )
        .unwrap(),
    );
    let identity = [7; 32];
    let mut app = App::new();
    app.insert_resource(ClientWorld::with_stream(stream))
        .insert_resource(client_state::PlayerRuntime(player_state::PlayerState::new(
            1,
        )))
        .init_resource::<render_scene::chunk::capacity::ChunkArenaCapacityHint>()
        .init_resource::<CameraMediumState>()
        .init_resource::<EnvironmentContext>()
        .init_resource::<FogBindings>()
        .insert_resource(render_scene::AtmosphereTextureAssets::new(
            atmosphere.clone(),
            identity,
        ))
        .add_systems(Update, update_camera_medium);
    let camera = app
        .world_mut()
        .spawn((
            FlyCamera::default(),
            Transform::from_translation(Vec3::from_array(position)),
        ))
        .id();
    app.update();

    let context = app.world().resource::<EnvironmentContext>();
    assert_eq!(
        context.camera_biome_identifier.as_deref(),
        Some("test:camera")
    );
    assert_eq!(context.camera_biome_temperature, Some(-0.5));
    assert_eq!(context.render_distance_blocks, Some(256.0));
    assert_eq!(context.fog_registry_generation, Some(identity));
    let (frame, route) = derive_profiled_atmosphere_frame(
        Default::default(),
        Default::default(),
        0.0,
        app.world().resource::<CameraMediumState>().0,
        context,
        atmosphere.biome_profiles(),
        atmosphere.fog_profiles(),
        identity,
        None,
        0.0,
    );
    assert_eq!(route.biome_identifier.as_deref(), Some("test:camera"));
    assert_eq!(route.fog_identifier.as_deref(), Some("test:fog"));
    let unprofiled = derive_profiled_atmosphere_frame(
        Default::default(),
        Default::default(),
        0.0,
        app.world().resource::<CameraMediumState>().0,
        context,
        &[],
        &[],
        identity,
        None,
        0.0,
    )
    .0;
    assert_ne!(frame, unprofiled);

    app.world_mut()
        .get_mut::<Transform>(camera)
        .unwrap()
        .translation
        .x = 20.5;
    app.update();
    let context = app.world().resource::<EnvironmentContext>();
    assert!(context.camera_biome_identifier.is_none());
    assert!(context.camera_biome_temperature.is_none());
    app.world_mut().resource_mut::<ClientWorld>().session = None;
    app.update();
    assert_eq!(
        *app.world().resource::<EnvironmentContext>(),
        EnvironmentContext::default()
    );
}

#[test]
fn powder_snow_medium_follows_the_camera_block_except_for_spectators() {
    let breg = assets::pinned_block_registry_bytes();
    let content = assets::active_content_registry_protocol();
    let records = assets::read_registry_for_protocol(breg, content).unwrap();
    let collisions = client_interaction::movement::PhysicsCollisionRegistries::from_assets(
        breg,
        &records,
        include_bytes!("../../../../crates/assets/data/block-physics-v2259.bin"),
        content,
    )
    .unwrap();
    let powder_snow = records
        .iter()
        .find(|record| record.name.as_ref() == "minecraft:powder_snow")
        .unwrap()
        .sequential_id;
    let inside = [4.5, 2.95, 4.5];
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        local_player_runtime_id: 1,
        dimension: 0,
        player_position: inside,
        world_spawn_position: [0; 3],
        air_network_id: protocol::air_network_id(false),
        block_network_ids_are_hashes: false,
    });
    stream
        .submit(
            1,
            WorldEvent::LevelChunk(LevelChunkEvent {
                dimension: 0,
                x: 0,
                z: 0,
                mode: LevelChunkMode::LimitedRequests { highest: 0 },
                payload: overworld_biome_payload(),
            }),
        )
        .unwrap();
    stream
        .submit(
            2,
            WorldEvent::BlockUpdates(vec![protocol::BlockUpdateEvent {
                dimension: 0,
                position: [4, 2, 4],
                layer: 0,
                network_id: powder_snow,
            }]),
        )
        .unwrap();
    complete_world_stream_decodes(&mut stream);

    let atmosphere = assets::RuntimeAtmosphereAssets::decode(
        &assets::carriers::startup::test_carriers::synthetic_atmosphere_blob(),
    )
    .unwrap();
    let mut app = App::new();
    app.insert_resource(ClientWorld::with_stream(stream))
        .insert_resource(collisions)
        .insert_resource(client_state::PlayerRuntime(player_state::PlayerState::new(
            1,
        )))
        .init_resource::<render_scene::chunk::capacity::ChunkArenaCapacityHint>()
        .init_resource::<CameraMediumState>()
        .init_resource::<EnvironmentContext>()
        .init_resource::<FogBindings>()
        .insert_resource(render_scene::AtmosphereTextureAssets::new(
            Arc::new(atmosphere),
            [7; 32],
        ))
        .add_systems(Update, update_camera_medium);
    let camera = app
        .world_mut()
        .spawn((FlyCamera::default(), Transform::default()))
        .id();
    let medium_at = |app: &mut App, position: [f32; 3]| {
        app.world_mut()
            .get_mut::<Transform>(camera)
            .unwrap()
            .translation = Vec3::from_array(position);
        app.update();
        app.world().resource::<CameraMediumState>().0
    };

    assert_eq!(
        medium_at(&mut app, inside),
        meshing::CameraMedium::PowderSnow
    );
    assert_eq!(
        medium_at(&mut app, [4.5, 3.05, 4.5]),
        meshing::CameraMedium::Air
    );
    app.world_mut()
        .resource_mut::<client_state::PlayerRuntime>()
        .facts
        .publish_player_game_mode(protocol::PlayerGameMode::Spectator);
    assert_eq!(medium_at(&mut app, inside), meshing::CameraMedium::Air);
}

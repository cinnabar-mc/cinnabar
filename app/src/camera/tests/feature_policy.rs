use super::*;
use crate::{camera::publish_server_camera_facts, runtime::world::ClientWorld};
use client_presentation::camera::FREELOOK_FEATURE;

#[test]
fn the_connected_server_denies_freelook_until_it_allows_it_or_the_connection_ends() {
    let mut app = App::new();
    app.init_resource::<CameraSettingsAuthority>()
        .init_resource::<client_presentation::camera::LocalPlayerDeath>()
        .add_systems(Update, publish_server_camera_facts);
    let mut denied = |change: &dyn Fn(&mut App)| {
        change(&mut app);
        app.update();
        app.world()
            .resource::<CameraSettingsAuthority>()
            .freelook_denied()
    };
    let send = |app: &mut App, sequence: u64, features: &[&str]| {
        let policy = protocol::ServerPolicy {
            revision: sequence,
            disabled_features: features.iter().map(|id| (*id).to_owned()).collect(),
            ..Default::default()
        };
        let mut world = app.world_mut().resource_mut::<ClientWorld>();
        let stream = world.stream.as_mut().unwrap();
        stream
            .submit(sequence, protocol::WorldEvent::ServerPolicy(policy))
            .unwrap();
    };
    assert!(!denied(&|_| {}), "there is no world yet");
    assert!(!denied(&|app| {
        app.insert_resource(ClientWorld {
            stream: Some(chunk_pipeline::WorldStream::new(protocol::WorldBootstrap {
                dimension: 0,
                local_player_runtime_id: 1,
                local_player_unique_id: 1,
                player_position: [0.; 3],
                world_spawn_position: [0; 3],
                air_network_id: 0,
                block_network_ids_are_hashes: false,
            })),
            ..Default::default()
        });
    }));
    assert!(denied(&|app| send(
        app,
        1,
        &["example:other", FREELOOK_FEATURE]
    )));
    assert!(!denied(&|app| send(app, 2, &["example:other"])));
    assert!(denied(&|app| send(app, 3, &[FREELOOK_FEATURE])));
    assert!(!denied(&|app| {
        app.world_mut().resource_mut::<ClientWorld>().stream = None;
    }));
}

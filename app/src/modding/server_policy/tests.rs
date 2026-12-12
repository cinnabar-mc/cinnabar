use super::*;
use crate::{
    modding::{begin_mod_frame, packet_render, registration},
    runtime::world::ClientWorld,
};
use bevy::prelude::*;
use mod_host::{ModGrants, ModHost};

fn stream() -> chunk_pipeline::WorldStream {
    chunk_pipeline::WorldStream::new(protocol::WorldBootstrap {
        dimension: 0,
        local_player_runtime_id: 1,
        local_player_unique_id: 1,
        player_position: [0.; 3],
        world_spawn_position: [0; 3],
        air_network_id: 0,
        block_network_ids_are_hashes: false,
    })
}

/// A quiet mod admitted to the current connection under one signed identity.
fn host(connection: u64, id: &str) -> ModHost {
    let bytes = br#"(component
        (core module $m (func (export "init")) (func (export "frame")))
        (core instance $i (instantiate $m))
        (func (export "init") (canon lift (core func $i "init")))
        (func (export "frame") (canon lift (core func $i "frame"))))"#;
    let mut host = ModHost::prepare_snapshot_in_session(
        std::path::Path::new("quiet.wat"),
        bytes,
        ModGrants::default(),
        None,
        Some(mod_api::drawing::DrawingSession {
            connection,
            permissions: mod_api::drawing::DrawingPermissions::ALL,
            ..Default::default()
        }),
    )
    .unwrap();
    host.set_signed_id(Some(id.into()));
    host
}

fn send(app: &mut App, sequence: u64, mods: &[&str]) {
    let policy = protocol::ServerPolicy {
        revision: sequence,
        disabled_mods: mods.iter().map(|id| (*id).to_owned()).collect(),
        ..Default::default()
    };
    app.world_mut()
        .resource_mut::<ClientWorld>()
        .stream
        .as_mut()
        .unwrap()
        .submit(sequence, protocol::WorldEvent::ServerPolicy(policy))
        .unwrap();
}

/// Which mods the frame may run, in load order.
fn active(app: &App) -> [bool; 2] {
    let hosts = &app.world().resource::<ModRuntime>().hosts;
    [0, 1].map(|index| hosts.host(index).is_active())
}

#[test]
fn the_frame_applies_the_connections_policy_before_any_callback() {
    let stream = stream();
    let connection = stream.authority().actor_session_id();
    let mut runtime = ModRuntime::new(
        host(connection, "example.a"),
        registration::HostMetadata::environment(0),
    );
    runtime.push_host(
        host(connection, "example.b"),
        registration::HostMetadata::environment(1),
    );
    let mut app = App::new();
    app.insert_resource(ClientWorld {
        stream: Some(stream),
        ..Default::default()
    })
    .insert_resource(runtime)
    .insert_resource(ModInteraction {
        block_breaks: vec![[1, 2, 3]],
        ..Default::default()
    })
    .init_resource::<packet_render::Drawing>()
    .add_systems(Update, begin_mod_frame);
    app.update();
    assert_eq!(active(&app), [true, true]);
    assert_eq!(
        app.world().resource::<ModInteraction>().block_breaks.len(),
        1
    );

    send(&mut app, 1, &["example.a"]);
    app.update();
    assert_eq!(active(&app), [false, true]);
    assert!(
        app.world()
            .resource::<ModInteraction>()
            .block_breaks
            .is_empty(),
        "queued requests do not outlive the mod"
    );
    send(&mut app, 2, &[]);
    app.update();
    assert_eq!(active(&app), [true, true]);

    send(&mut app, 3, &["example.a", "example.b"]);
    app.update();
    assert_eq!(active(&app), [false, false]);
    app.world_mut().resource_mut::<ClientWorld>().stream = None;
    app.update();
    let hosts = &app.world().resource::<ModRuntime>().hosts;
    for index in 0..2 {
        assert!(!hosts.host(index).is_server_disabled());
        assert!(hosts.host(index).needs_drawing_restart());
    }
}

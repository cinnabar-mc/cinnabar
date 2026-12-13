use super::*;
use crate::{
    modding::{begin_mod_frame, packet_render, packets::PacketMods, registration},
    movement::teleport_ack_wiring_tests::{authorized_ticker, wiring_app},
    runtime::{
        telemetry::bedrock_camera_rotation,
        world::{ClientWorld, reconcile_world_stream_before_physics},
    },
};
use bevy::prelude::*;
use client_presentation::local_player::LocalViewPose;
use mod_host::{ModGrants, ModHost, packet_mod::CompiledPacketMod};
use protocol::WorldEvent;
use std::sync::Arc;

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
    let source = r#"(component
        (core module $m (func (export "init")) (func (export "frame")))
        (core instance $i (instantiate $m))
        (func (export "init") (canon lift (core func $i "init")))
        (func (export "frame") (canon lift (core func $i "frame"))))"#;
    host_of(connection, id, source, ModGrants::default())
}

/// A mod running `source`, admitted to the current connection under one signed identity.
fn host_of(connection: u64, id: &str, source: &str, grants: ModGrants) -> ModHost {
    let mut host = ModHost::prepare_snapshot_in_session(
        std::path::Path::new("guest.wat"),
        source.as_bytes(),
        grants,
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

/// A snapshot disabling `mods` whole.
fn denial(revision: u64, mods: &[&str]) -> WorldEvent {
    WorldEvent::ServerPolicy(protocol::ServerPolicy {
        revision,
        disabled_mods: mods.iter().map(|id| (*id).to_owned()).collect(),
        ..Default::default()
    })
}

fn send(app: &mut App, sequence: u64, mods: &[&str]) {
    app.world_mut()
        .resource_mut::<ClientWorld>()
        .stream
        .as_mut()
        .unwrap()
        .submit(sequence, denial(sequence, mods))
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

/// Server events that arrive during the next update, after its mod frame began.
#[derive(Default, Resource)]
struct Ingress {
    events: Vec<WorldEvent>,
    committed: u64,
}

fn commit_ingress(mut ingress: ResMut<Ingress>, mut world: ResMut<ClientWorld>) {
    let events = std::mem::take(&mut ingress.events);
    for event in events {
        ingress.committed += 1;
        let stream = world.stream.as_mut().unwrap();
        stream.submit(ingress.committed, event).unwrap();
    }
}

/// The production world reconciliation behind a mod frame that began before `Ingress` committed,
/// with the connection its mods must be admitted to.
fn ingress_app() -> (App, u64) {
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.0, 70.0, 0.0], 100, true);
    let mut app = wiring_app(authorized_ticker(false), physics);
    app.init_resource::<Ingress>()
        .init_resource::<packet_render::Drawing>()
        .add_systems(
            Update,
            (begin_mod_frame, commit_ingress)
                .chain()
                .before(reconcile_world_stream_before_physics),
        );
    let world = app.world().resource::<ClientWorld>();
    let connection = world.stream.as_ref().unwrap().authority();
    let connection = connection.actor_session_id();
    (app, connection)
}

/// Runs one update during which `events` commit.
fn receive(app: &mut App, events: impl IntoIterator<Item = WorldEvent>) {
    app.world_mut()
        .resource_mut::<Ingress>()
        .events
        .extend(events);
    app.update();
}

#[test]
fn a_denial_stops_a_teleport_handler_before_the_teleport_committed_with_it() {
    let presented = Quat::from_euler(EulerRot::YXZ, 0.35, -0.2, 0.0);
    for (denied, expected) in [
        ("example.other", presented),
        ("example.aim", bedrock_camera_rotation(90.0, 15.0)),
    ] {
        let (mut app, connection) = ingress_app();
        let keeps_aim = include_str!("../../../../crates/mod-host/src/tests/teleport.wat")
            .replace("$BODY", "")
            .replace("$SERVER_YAW", "local.get 1")
            .replace("$YAW", "local.get 3")
            .replace("$PITCH", "local.get 4");
        let grants = ModGrants {
            camera: true,
            ..Default::default()
        };
        app.insert_resource(LocalViewPose::new(Vec3::ZERO, presented))
            .insert_resource(ModRuntime::new(
                host_of(connection, "example.aim", &keeps_aim, grants),
                registration::HostMetadata::environment(0),
            ));
        receive(
            &mut app,
            [
                denial(1, &[denied]),
                WorldEvent::MovePlayer(protocol::MovePlayerEvent {
                    runtime_id: 1,
                    position: [30.5, 71.620_01, 0.5],
                    yaw: 90.0,
                    pitch: 15.0,
                    mode: protocol::MovePlayerMode::Teleport,
                    teleported: true,
                    ..Default::default()
                }),
            ],
        );
        let view = app.world().resource::<LocalViewPose>();
        assert!(view.rotation().abs_diff_eq(expected, 0.001), "{denied}");
    }
}

#[test]
fn a_denial_discards_a_jump_queued_before_the_next_physics_tick() {
    struct Air;
    impl sim::CollisionWorld for Air {
        fn collision_boxes(
            &self,
            _: sim::Aabb,
        ) -> Result<sim::CollisionQuery<Vec<sim::Aabb>>, sim::WorldQueryError> {
            Ok(sim::CollisionQuery::synthetic(Vec::new()))
        }
    }
    for (denied, jumps) in [("example.other", true), ("example.a", false)] {
        let (mut app, connection) = ingress_app();
        let mut runtime = ModRuntime::new(
            host(connection, "example.a"),
            registration::HostMetadata::environment(0),
        );
        runtime.push_host(
            host(connection, "example.b"),
            registration::HostMetadata::environment(1),
        );
        app.insert_resource(runtime);
        // The mod still running keeps the jump scope open on both sides of the denial.
        let scope = Some((connection, 0));
        let mut physics = app.world_mut().resource_mut::<LocalPhysicsController>();
        physics.set_jump_pulse_scope(scope);
        physics.request_jump_pulse();
        receive(&mut app, [denial(1, &[denied])]);
        assert_eq!(active(&app), [jumps, true]);
        let mut physics = app.world_mut().resource_mut::<LocalPhysicsController>();
        physics.set_jump_pulse_scope(scope);
        let frame = physics.advance(
            simulation_clock::TICK_DURATION,
            sim::MovementInput::default(),
            &Air,
        );
        assert_eq!(frame.samples[0].jumping, jumps);
    }
}

#[test]
fn a_packet_mod_denial_holds_for_the_session_even_when_replaced_at_once() {
    let entry = registration::Entry {
        component: "packet.wasm".into(),
        enabled: true,
        grants: ModGrants {
            packets: true,
            ..Default::default()
        },
        ..Default::default()
    };
    let guest = include_str!("../../../../crates/mod-host/src/packet_mod/tests/guest.wat")
        .replace("$IMPORTS", "")
        .replace("$START", "");
    let program = CompiledPacketMod::compile(&wat::parse_str(guest).unwrap(), &entry.grants)
        .unwrap()
        .with_signed_id(Some("example.relay".into()));
    let mut packets = PacketMods::default();
    packets.publish(entry.clone(), [1; 32], Arc::new(program));
    packets.select(&[entry]);
    let (mut app, _) = ingress_app();
    app.insert_resource(packets);
    let start = |app: &App| {
        let packets = app.world().resource::<PacketMods>();
        let relay = packets.session_relay(false).unwrap();
        let identity = protocol::session_wire::SessionIdentity {
            display_name: "Steve".into(),
            xuid: "1".into(),
            uuid: "u".into(),
        };
        relay.start(&identity, "{}", &[1]);
        relay
    };
    let first = start(&app);
    receive(&mut app, [denial(1, &["example.other"])]);
    assert_eq!(first.outbound(&[1]), Some(vec![0]));
    receive(&mut app, [denial(2, &["example.relay"]), denial(3, &[])]);
    assert_eq!(first.outbound(&[1]), None);

    // The next join's relay starts while the old world still holds its last snapshot.
    receive(&mut app, [denial(4, &["example.relay"])]);
    let second = start(&app);
    receive(&mut app, []);
    assert_eq!(second.outbound(&[1]), Some(vec![0]));
}

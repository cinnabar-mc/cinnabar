use super::*;
use crate::{
    modding::{begin_mod_frame, mod_frame_start, packet_render, packets::PacketMods, registration},
    movement::teleport_ack_wiring_tests::{authorized_ticker, wiring_app},
    runtime::{network::receive_network_events, world::reconcile_world_stream_before_physics},
};
use bevy::{
    input::mouse::{AccumulatedMouseScroll, MouseScrollUnit, MouseWheel},
    prelude::*,
    window::{CursorOptions, PrimaryWindow},
};
use client_interaction::movement::LocalPhysicsController;
use client_presentation::local_player::LocalViewPose;
use client_ui::ui_runtime::presentation::UiPresentationRuntime;
use mod_host::{ModGrants, ModHost, packet_mod::CompiledPacketMod};
use protocol::WorldEvent;
use session_world::{ClientWorld, bedrock_camera_rotation};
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
        .stream_mut()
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
    app.insert_resource(ClientWorld::with_stream(stream))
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
    app.world_mut().resource_mut::<ClientWorld>().session = None;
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
        let stream = world.stream_mut().unwrap();
        stream.submit(ingress.committed, event).unwrap();
    }
}

/// The production mod frame and world reconciliation around `Ingress`, which commits where the
/// network drain does, with the connection the mods must be admitted to.
fn ingress_app() -> (App, u64) {
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.0, 70.0, 0.0], 100, true);
    let mut app = wiring_app(authorized_ticker(false), physics);
    app.init_resource::<Ingress>()
        .init_resource::<packet_render::Drawing>()
        .init_resource::<ButtonInput<KeyCode>>()
        .insert_resource(client_shell::ui_resources::UiPresentationResource(
            Box::new(UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap()),
        ))
        .add_systems(
            Update,
            (
                mod_frame_start(),
                commit_ingress
                    .after(begin_mod_frame)
                    .after(receive_network_events)
                    .before(reconcile_world_stream_before_physics),
            ),
        );
    let world = app.world().resource::<ClientWorld>();
    let connection = world.stream().unwrap().authority();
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
    let server = bedrock_camera_rotation(90.0, 15.0);
    for (denied, allowed_again, expected) in [
        ("example.other", false, presented),
        ("example.aim", false, server),
        ("example.aim", true, server),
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
            ]
            .into_iter()
            .chain(allowed_again.then(|| denial(2, &[]))),
        );
        let view = app.world().resource::<LocalViewPose>();
        assert!(view.rotation().abs_diff_eq(expected, 0.001), "{denied}");
        receive(&mut app, []);
        let hosts = &app.world().resource::<ModRuntime>().hosts;
        let stopped = denied == "example.aim" && !allowed_again;
        assert_eq!(hosts.host(0).is_server_disabled(), stopped);
    }
}

#[test]
fn a_module_only_policy_reaches_mods_in_the_frame_that_commits_it() {
    let (mut app, connection) = ingress_app();
    app.insert_resource(ModRuntime::new(
        host(connection, "example.a"),
        registration::HostMetadata::environment(0),
    ));
    receive(
        &mut app,
        [WorldEvent::ServerPolicy(protocol::ServerPolicy {
            revision: 1,
            disabled_modules: [("example.a".to_owned(), ["zoom".to_owned()].into())].into(),
            ..Default::default()
        })],
    );
    let hosts = &app.world().resource::<ModRuntime>().hosts;
    let read = hosts.host(0).server_policy();
    assert_eq!(
        (read.revision, &read.disabled_modules[..]),
        (1, &["zoom".to_owned()][..])
    );
}

#[test]
fn a_denied_mod_claims_no_wheel_input_in_the_frame_that_stops_it() {
    let package = include_str!("../../../../crates/mod-api/wit/extension.wit")
        .lines()
        .next()
        .unwrap()
        .trim_start_matches("package ")
        .trim_end_matches(';');
    let (name, version) = package.split_once('@').unwrap();
    let claims_wheel =
        include_str!("../../../../crates/client-extensions/src/modding/scroll_probe.wat")
            .replace("$INPUT", &format!("{name}/input@{version}"))
            .replace("$HUD", &format!("{name}/hud@{version}"))
            .replace("$CLAIM_COUNT", "1")
            .replace("$FRAME_END", "");
    for (denied, left_for_hotbar) in [("example.other", 0.0), ("example.wheel", 1.0)] {
        let (mut app, connection) = ingress_app();
        let grants = ModGrants {
            controls: true,
            hud: true,
            ..Default::default()
        };
        let mut held = ButtonInput::default();
        held.press(KeyCode::KeyC);
        app.add_message::<MouseWheel>()
            .insert_resource(ModRuntime::new(
                host_of(connection, "example.wheel", &claims_wheel, grants),
                registration::HostMetadata::environment(0),
            ))
            .insert_resource(held)
            .insert_resource(client_state::DrivenInput)
            .insert_resource(AccumulatedMouseScroll {
                unit: MouseScrollUnit::Line,
                delta: Vec2::Y,
            });
        let window = (Window::default(), CursorOptions::default(), PrimaryWindow);
        let window = app.world_mut().spawn(window).id();
        app.world_mut().write_message(MouseWheel {
            unit: MouseScrollUnit::Line,
            x: 0.0,
            y: 1.0,
            window,
            phase: bevy::input::touch::TouchPhase::Moved,
        });
        receive(&mut app, [denial(1, &[denied])]);
        let scroll = app.world().resource::<AccumulatedMouseScroll>();
        assert_eq!(scroll.delta.y, left_for_hotbar, "{denied}");
    }
}

#[test]
fn the_production_frame_accepts_the_mod_frame_order() {
    let mut app = App::new();
    crate::game_frame::configure_client_frame_schedule(&mut app);
    app.add_plugins(crate::camera::FlyCameraPlugin::default());
    crate::app::configure_client_production_frame_systems(&mut app);
    crate::app::configure_client_runtime_frame_systems(&mut app);
    crate::modding::configure_systems(&mut app, true);
    app.world_mut().schedule_scope(Update, |world, schedule| {
        schedule.initialize(world).expect("the frame has no cycle");
    });
}

#[test]
fn stopping_one_mod_keeps_a_jump_another_queued_for_the_next_physics_tick() {
    struct Air;
    impl sim::CollisionWorld for Air {
        fn collision_boxes(
            &self,
            _: sim::Aabb,
        ) -> Result<sim::CollisionQuery<Vec<sim::Aabb>>, sim::WorldQueryError> {
            Ok(sim::CollisionQuery::synthetic(Vec::new()))
        }
    }
    let (mut app, connection) = ingress_app();
    let mut runtime = ModRuntime::new(
        host(connection, "example.hud"),
        registration::HostMetadata::environment(0),
    );
    runtime.push_host(
        host(connection, "example.jumps"),
        registration::HostMetadata::environment(1),
    );
    app.insert_resource(runtime);
    let scope = Some((connection, 0));
    let mut physics = app.world_mut().resource_mut::<LocalPhysicsController>();
    physics.set_jump_pulse_scope(scope);
    physics.request_jump_pulse();
    receive(&mut app, [denial(1, &["example.hud"])]);
    assert_eq!(active(&app), [false, true]);
    let mut physics = app.world_mut().resource_mut::<LocalPhysicsController>();
    physics.set_jump_pulse_scope(scope);
    let frame = physics.advance(
        simulation_clock::TICK_DURATION,
        sim::MovementInput::default(),
        &Air,
    );
    assert!(frame.samples[0].jumping);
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

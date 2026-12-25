use super::*;

/// Commits one server event through the production world stream.
fn submit(app: &mut App, sequence: u64, event: WorldEvent) {
    app.world_mut()
        .resource_mut::<ClientWorld>()
        .stream_mut()
        .unwrap()
        .submit(sequence, event)
        .unwrap();
}

/// Publishes authoritative health at its ordered world position.
fn health(app: &mut App, sequence: u64, health: i32) {
    submit(
        app,
        sequence,
        WorldEvent::Ui(UiEvent::Hud(protocol::HudEvent::Health { health })),
    );
}

/// Commits readiness without manufacturing a health update.
fn ready(app: &mut App, sequence: u64) {
    submit(
        app,
        sequence,
        WorldEvent::Respawn(protocol::RespawnEvent {
            state: 1,
            runtime_entity_id: 0,
            position: [0.5, 70.0, 0.5],
        }),
    );
}

#[test]
fn later_death_in_one_ui_drain_replaces_old_pending_request() {
    let (mut app, _) = fixture_app();
    app.world_mut()
        .resource_mut::<UiRuntimeResource>()
        .apply_death_rules(protocol::DeathRules {
            immediate_respawn: Some(true),
            ..Default::default()
        });
    health(&mut app, 1, 0);
    app.update();
    app.world_mut()
        .resource_mut::<MenuRuntime>()
        .send_respawn_request(|| true);
    health(&mut app, 2, 20);
    ready(&mut app, 3);
    health(&mut app, 4, 0);
    app.update();
    let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
    assert!(menu.view().death_loading);
    assert!(
        menu.send_respawn_request(|| true),
        "a fresh death needs its own request"
    );
    assert!(!menu.send_respawn_request(|| panic!("one request per death")));
    app.update();
    assert!(
        !app.world_mut()
            .resource_mut::<MenuRuntime>()
            .send_respawn_request(|| panic!("unchanged death must not reopen"))
    );
    ready(&mut app, 5);
    health(&mut app, 6, 0);
    app.update();
    assert!(!app.world().resource::<MenuRuntime>().is_visible());
}

#[test]
fn ready_before_first_zero_health_does_not_open_a_death_route() {
    let (mut app, _) = fixture_app();
    ready(&mut app, 1);
    health(&mut app, 2, 0);
    app.update();
    assert!(!app.world().resource::<MenuRuntime>().is_visible());
    assert_eq!(
        app.world()
            .resource::<UiRuntimeResource>()
            .local_player_alive(),
        Some(false)
    );
}

#[test]
fn readiness_closes_death_while_health_is_unavailable() {
    let (mut app, _) = fixture_app();
    health(&mut app, 1, 0);
    app.update();
    assert!(app.world().resource::<MenuRuntime>().is_visible());
    app.world_mut()
        .resource_mut::<UiRuntimeResource>()
        .publish_local_actor_health(None);
    ready(&mut app, 2);
    app.update();
    assert!(!app.world().resource::<MenuRuntime>().is_visible());
}

#[test]
fn readiness_retires_the_route_while_completion_waits_for_queue_capacity() {
    let (mut app, _) = fixture_app();
    let (network, mut packets) =
        NetworkHandle::<PackApplication>::stub_capturing_packets_with_capacity(1);
    app.insert_resource(network);
    health(&mut app, 1, 0);
    app.update();
    assert!(app.world().resource::<MenuRuntime>().is_visible());
    packets.drain();
    let blocker = protocol::modal_form_cancel_response(7);
    app.world()
        .resource::<NetworkHandle<PackApplication>>()
        .send_inventory_packet(blocker.clone())
        .unwrap();
    ready(&mut app, 2);
    app.update();
    assert!(!app.world().resource::<MenuRuntime>().is_visible());
    assert!(app.world().resource::<ClientWorld>().respawn_holds_input());
    assert_eq!(packets.drain(), [blocker]);
    app.update();
    assert_eq!(packets.drain(), [protocol::respawn_ready_packet(42)]);
    assert!(!app.world().resource::<ClientWorld>().respawn_holds_input());
    app.update();
    assert!(packets.drain().is_empty());
}

#[test]
fn respawn_readiness_holds_input_behind_an_older_latency_control() {
    let (mut app, _) = fixture_app();
    let (network, mut packets) =
        NetworkHandle::<PackApplication>::stub_capturing_packets_with_capacity(1);
    app.insert_resource(network);
    health(&mut app, 1, 0);
    app.update();
    packets.drain();
    let blocker = protocol::modal_form_cancel_response(7);
    app.world()
        .resource::<NetworkHandle<PackApplication>>()
        .send_inventory_packet(blocker.clone())
        .unwrap();
    submit(&mut app, 2, WorldEvent::NetworkStackLatency(123));
    app.update();
    assert!(app.world().resource::<MenuRuntime>().is_visible());
    ready(&mut app, 3);
    app.update();
    assert!(!app.world().resource::<MenuRuntime>().is_visible());
    assert!(
        app.world().resource::<ClientWorld>().respawn_holds_input(),
        "committed readiness must withhold gameplay before its control can be consumed"
    );
    let mut observed = packets.drain();
    for _ in 0..3 {
        app.update();
        observed.extend(packets.drain());
    }
    assert_eq!(
        observed,
        [
            blocker,
            protocol::network_stack_latency_reply(123),
            protocol::respawn_ready_packet(42)
        ]
    );
    assert!(!app.world().resource::<ClientWorld>().respawn_holds_input());
}

#[test]
fn immediate_respawn_ready_closes_death_without_waiting_for_health() {
    let (mut app, _) = fixture_app();
    let (network, mut packets) = NetworkHandle::<PackApplication>::stub_capturing_packets();
    app.insert_resource(network);
    app.world_mut()
        .resource_mut::<UiRuntimeResource>()
        .apply_death_rules(protocol::DeathRules {
            immediate_respawn: Some(true),
            ..Default::default()
        });
    submit(
        &mut app,
        1,
        WorldEvent::Ui(UiEvent::Hud(protocol::HudEvent::Health { health: 0 })),
    );
    app.update();
    {
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        assert!(menu.view().death_loading);
        menu.send_respawn_request(|| true);
    }
    packets.drain();
    submit(
        &mut app,
        2,
        WorldEvent::Respawn(protocol::RespawnEvent {
            state: 1,
            runtime_entity_id: 0,
            position: [0.5, 70.0, 0.5],
        }),
    );
    app.update();
    assert!(
        !app.world().resource::<MenuRuntime>().is_visible(),
        "ready must retire death without a health refresh"
    );
    assert_eq!(
        app.world()
            .resource::<UiRuntimeResource>()
            .local_player_alive(),
        Some(false),
        "respawn readiness must not invent positive health"
    );
    assert_eq!(packets.drain(), [protocol::respawn_ready_packet(42)]);
    app.world_mut()
        .resource_mut::<Time<Real>>()
        .advance_by(std::time::Duration::from_secs(3));
    app.update();
    let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
    assert!(
        !menu.is_visible(),
        "the unchanged zero-health snapshot must not reopen death"
    );
    assert!(!menu.send_respawn_request(|| panic!("ready must cancel retries")));
    assert!(packets.drain().is_empty());
}

#[test]
fn status_only_death_opens_respawn_controls_while_input_is_held() {
    let (mut app, _) = fixture_app();
    app.world_mut()
        .resource_mut::<UiRuntimeResource>()
        .apply_death_rules(protocol::DeathRules {
            immediate_respawn: Some(true),
            ..Default::default()
        });
    health(&mut app, 1, 20);
    submit(
        &mut app,
        2,
        WorldEvent::Actor(protocol::ActorEvent::Status(protocol::ActorStatusEvent {
            runtime_id: 42,
            kind: protocol::ActorStatusKind::Death,
            data: 0,
        })),
    );
    app.update();
    assert!(app.world().resource::<ClientWorld>().respawn_holds_input());
    assert_eq!(
        app.world()
            .resource::<UiRuntimeResource>()
            .local_player_alive(),
        Some(false)
    );
    assert!(app.world().resource::<MenuRuntime>().is_visible());
    assert!(
        app.world_mut()
            .resource_mut::<MenuRuntime>()
            .send_respawn_request(|| true)
    );
    ready(&mut app, 3);
    app.update();
    assert!(!app.world().resource::<ClientWorld>().respawn_holds_input());
    assert!(!app.world().resource::<MenuRuntime>().is_visible());
}

#[test]
fn positive_set_health_after_an_invalid_range_keeps_both_consumers_alive() {
    let (mut app, _) = fixture_app();
    submit(
        &mut app,
        1,
        WorldEvent::Actor(protocol::ActorEvent::Attributes(
            protocol::ActorAttributesUpdateEvent {
                runtime_id: 42,
                dimension: 0,
                tick: 0,
                attributes: Arc::from([protocol::ActorAttribute {
                    name: protocol_ids::Attribute::Health.wire_name().into(),
                    min: 0.0,
                    max: 0.0,
                    current: 0.0,
                    default: None,
                    modifiers: Default::default(),
                }]),
            },
        )),
    );
    health(&mut app, 2, 20);
    app.update();
    assert!(!app.world().resource::<ClientWorld>().respawn_holds_input());
    assert_eq!(
        app.world()
            .resource::<UiRuntimeResource>()
            .local_player_alive(),
        Some(true)
    );
    assert!(!app.world().resource::<MenuRuntime>().is_visible());
}

#[test]
fn repeated_health_entries_reopen_both_respawn_consumers_after_readiness() {
    let (mut app, _) = fixture_app();
    app.world_mut()
        .resource_mut::<UiRuntimeResource>()
        .apply_death_rules(protocol::DeathRules {
            immediate_respawn: Some(true),
            ..Default::default()
        });
    health(&mut app, 1, 0);
    app.update();
    ready(&mut app, 2);
    app.update();
    assert!(!app.world().resource::<ClientWorld>().respawn_holds_input());
    let attributes = [20.0, 0.0, 20.0, 0.0].map(|current| protocol::ActorAttribute {
        name: protocol_ids::Attribute::Health.wire_name().into(),
        min: 0.0,
        max: 20.0,
        current,
        default: None,
        modifiers: Default::default(),
    });
    submit(
        &mut app,
        3,
        WorldEvent::Actor(protocol::ActorEvent::Attributes(
            protocol::ActorAttributesUpdateEvent {
                runtime_id: 42,
                dimension: 0,
                tick: 0,
                attributes: Arc::from(attributes),
            },
        )),
    );
    app.update();
    assert!(app.world().resource::<ClientWorld>().respawn_holds_input());
    assert_eq!(
        app.world()
            .resource::<UiRuntimeResource>()
            .local_player_alive(),
        Some(false)
    );
    assert!(app.world().resource::<MenuRuntime>().is_visible());
    assert!(
        app.world_mut()
            .resource_mut::<MenuRuntime>()
            .send_respawn_request(|| true)
    );
}

/// Creates a local health-bearing actor spawn with an optional embedded mount link.
fn health_spawn(current: f32, mount: Option<i64>, player_packet: bool) -> WorldEvent {
    let spawn = protocol::ActorSpawnEvent {
        dimension: 0,
        unique_id: 1,
        runtime_id: 42,
        kind: protocol::ActorKind::Player {
            uuid: [1; 16],
            username: "Player".into(),
        },
        position: [0.0, 70.0, 0.0],
        velocity: [0.0; 3],
        pitch: 0.0,
        yaw: 0.0,
        head_yaw: 0.0,
        body_yaw: 0.0,
        held_item: Default::default(),
        metadata: Arc::from([]),
        properties: Arc::from([]),
        attributes: Arc::from([protocol::ActorAttribute {
            name: protocol_ids::Attribute::Health.wire_name().into(),
            min: 0.0,
            max: 20.0,
            current,
            default: None,
            modifiers: Default::default(),
        }]),
        links: mount
            .into_iter()
            .map(|ridden_unique_id| protocol::ActorLinkEvent {
                dimension: 0,
                ridden_unique_id,
                rider_unique_id: 1,
                link_type: protocol::ActorLinkType::Rider,
                immediate: false,
                rider_initiated: false,
            })
            .collect(),
    };
    WorldEvent::Actor(if player_packet {
        protocol::ActorEvent::PlayerSpawn {
            spawn,
            game_mode: protocol::GameModeUpdate::Explicit(protocol::PlayerGameMode::Survival),
        }
    } else {
        protocol::ActorEvent::Spawn(spawn)
    })
}

#[test]
fn spawn_health_and_mount_commit_once_and_rearm_death_after_recovery() {
    for player_packet in [false, true] {
        let (mut app, _) = fixture_app();
        submit(&mut app, 1, health_spawn(0.0, Some(90), player_packet));
        app.update();
        assert!(app.world().resource::<FatalError>().0.is_none());
        assert!(app.world().resource::<ClientWorld>().respawn_holds_input());
        assert_eq!(
            app.world()
                .resource::<UiRuntimeResource>()
                .local_player_alive(),
            Some(false)
        );
        assert!(app.world().resource::<MenuRuntime>().is_visible());
        assert_eq!(
            app.world()
                .resource::<PlayerRuntime>()
                .facts
                .mount_unique_id(),
            Some(90)
        );
        ready(&mut app, 2);
        app.update();
        submit(&mut app, 3, health_spawn(7.0, None, player_packet));
        app.update();
        assert!(app.world().resource::<FatalError>().0.is_none());
        assert!(!app.world().resource::<ClientWorld>().respawn_holds_input());
        assert_eq!(
            app.world()
                .resource::<UiRuntimeResource>()
                .local_player_alive(),
            Some(true)
        );
        assert_eq!(
            app.world()
                .resource::<PlayerRuntime>()
                .facts
                .mount_unique_id(),
            None
        );
        submit(&mut app, 4, health_spawn(0.0, Some(91), player_packet));
        app.update();
        assert!(app.world().resource::<FatalError>().0.is_none());
        assert!(app.world().resource::<ClientWorld>().respawn_holds_input());
        assert!(app.world().resource::<MenuRuntime>().is_visible());
        assert_eq!(
            app.world()
                .resource::<PlayerRuntime>()
                .facts
                .mount_unique_id(),
            Some(91)
        );
    }
}

#[test]
fn spawn_alive_with_retained_positive_health_rearms_a_later_status_death() {
    let (mut app, _) = fixture_app();
    submit(&mut app, 1, health_spawn(20.0, None, false));
    submit(
        &mut app,
        2,
        WorldEvent::Actor(protocol::ActorEvent::Status(protocol::ActorStatusEvent {
            runtime_id: 42,
            kind: protocol::ActorStatusKind::Death,
            data: 0,
        })),
    );
    app.update();
    ready(&mut app, 3);
    app.update();
    submit(
        &mut app,
        4,
        WorldEvent::Actor(protocol::ActorEvent::Status(protocol::ActorStatusEvent {
            runtime_id: 42,
            kind: protocol::ActorStatusKind::SpawnAlive,
            data: 0,
        })),
    );
    app.update();
    assert!(app.world().resource::<FatalError>().0.is_none());
    assert_eq!(
        app.world()
            .resource::<UiRuntimeResource>()
            .local_player_alive(),
        Some(true)
    );
    submit(
        &mut app,
        5,
        WorldEvent::Actor(protocol::ActorEvent::Status(protocol::ActorStatusEvent {
            runtime_id: 42,
            kind: protocol::ActorStatusKind::Death,
            data: 0,
        })),
    );
    app.update();
    assert!(app.world().resource::<ClientWorld>().respawn_holds_input());
    assert!(app.world().resource::<MenuRuntime>().is_visible());
}

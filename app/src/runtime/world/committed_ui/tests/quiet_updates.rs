//! Committed packets that change nothing a UI frame draws mark neither the UI nor the player.
use super::*;

/// Commits `event` and drains it; whether the UI runtime and the player were marked changed.
fn marks(app: &mut App, sequence: u64, event: WorldEvent) -> [bool; 2] {
    let world = app.world_mut();
    world
        .resource_mut::<ClientWorld>()
        .stream_mut()
        .unwrap()
        .submit(sequence, event)
        .unwrap();
    let ticks = |world: &World| {
        [
            world.resource_ref::<UiRuntimeResource>().last_changed(),
            world.resource_ref::<PlayerRuntime>().last_changed(),
        ]
    };
    world.increment_change_tick();
    let before = ticks(world);
    world
        .run_system_cached(drain_committed_ui_before_authority)
        .unwrap();
    let after = ticks(world);
    assert!(world.resource::<FatalError>().0.is_none());
    [0, 1].map(|resource| before[resource] != after[resource])
}

/// The local player's `values`, each out of twenty, all on one server tick.
fn attributes(values: &[(&str, f32)]) -> WorldEvent {
    attributes_at(1, values)
}

/// [`attributes`] stamped with server `tick`.
fn attributes_at(tick: u64, values: &[(&str, f32)]) -> WorldEvent {
    WorldEvent::Actor(protocol::ActorEvent::Attributes(
        protocol::ActorAttributesUpdateEvent {
            dimension: 0,
            runtime_id: 42,
            attributes: values
                .iter()
                .map(|&(name, current)| protocol::ActorAttribute {
                    name: name.into(),
                    min: 0.0,
                    max: 20.0,
                    current,
                    default: None,
                    modifiers: Arc::from([]),
                })
                .collect(),
            tick,
        },
    ))
}

fn metadata(key: protocol_ids::ActorDataKey, value: protocol::ActorMetadataValue) -> WorldEvent {
    WorldEvent::Actor(protocol::ActorEvent::Metadata(
        protocol::ActorMetadataUpdateEvent {
            dimension: 0,
            runtime_id: 42,
            metadata: Arc::from([protocol::ActorMetadata {
                key: key.wire_value(),
                value,
            }]),
            properties: Default::default(),
            tick: 1,
        },
    ))
}

/// Servers resend attributes for a sprint's speed and metadata for its flags, and every packet
/// moves the committed frontier. None of them draws, while health, hunger and air do.
#[test]
fn only_displayed_local_updates_mark_the_ui_and_player() {
    use protocol::ActorMetadataValue::{Flags, Short};
    use protocol_ids::ActorDataKey;
    let (mut app, _) = fixture_app();
    let full = [
        ("minecraft:health", 20.0),
        ("minecraft:player.hunger", 20.0),
    ];
    let hurt = [
        ("minecraft:health", 14.0),
        ("minecraft:player.hunger", 20.0),
    ];
    let hungry = [
        ("minecraft:health", 14.0),
        ("minecraft:player.hunger", 19.0),
    ];
    assert_eq!(marks(&mut app, 1, attributes(&full)), [true; 2]);
    let crack = protocol::BlockCrackEvent {
        position: [0; 3],
        action: protocol::BlockCrackAction::Stop,
    };
    for (sequence, event, expected) in [
        (2, attributes(&full), [false; 2]),
        (3, attributes(&[("minecraft:movement", 0.13)]), [false; 2]),
        (4, metadata(ActorDataKey::Flags, Flags(8)), [false; 2]),
        (5, WorldEvent::BlockCrack(crack), [false; 2]),
        (6, attributes(&hurt), [true, false]),
        (7, attributes(&hungry), [true; 2]),
        (
            8,
            metadata(ActorDataKey::AirSupply, Short(200)),
            [true, false],
        ),
        (9, metadata(ActorDataKey::AirSupply, Short(200)), [false; 2]),
    ] {
        assert_eq!(marks(&mut app, sequence, event), expected, "{sequence}");
    }
}

/// A packet whose tick leads the presentation clock moves it, which only blinking effects and
/// low, moving hearts draw.
#[test]
fn a_leading_server_tick_marks_the_ui_only_while_something_draws_by_it() {
    let (mut app, _) = fixture_app();
    marks(&mut app, 1, attributes(&[("minecraft:health", 20.0)]));
    let speed = [("minecraft:movement", 0.13)];
    assert_eq!(marks(&mut app, 2, attributes_at(500, &speed)), [false; 2]);
    marks(
        &mut app,
        3,
        attributes_at(600, &[("minecraft:health", 2.0)]),
    );
    assert_eq!(
        marks(&mut app, 4, attributes_at(9_000, &speed)),
        [true, false]
    );
}

/// Titles, chat and scores draw without touching the player, a restated score draws nothing new,
/// and a game mode writes the player.
#[test]
fn ui_events_mark_the_player_only_when_they_write_it() {
    use protocol::{ObjectiveEvent, ScoreAction, ScoreEntry, ScoreEvent, ScoreIdentity, UiEvent};
    let (mut app, _) = fixture_app();
    let objective = |slot: &str, name: &str| {
        UiEvent::Objective(ObjectiveEvent::Display {
            display_slot: slot.into(),
            objective_name: name.into(),
            display_name: name.into(),
            criteria_name: "dummy".into(),
            sort_order: 0,
        })
    };
    let score = |score| {
        UiEvent::Score(ScoreEvent {
            entries: Arc::from([ScoreEntry {
                action: ScoreAction::Change,
                scoreboard_id: 3,
                objective_name: "board".into(),
                score,
                identity: ScoreIdentity::FakePlayer("line".into()),
            }]),
        })
    };
    let title = UiEvent::Title(protocol::TitleEvent {
        action: protocol::TitleAction::SetTitle,
        text: "state 1".into(),
        document: None,
        fade_in_ticks: 0,
        stay_ticks: 0,
        fade_out_ticks: 0,
        xuid: "".into(),
        platform_online_id: "".into(),
        filtered_message: "".into(),
    });
    let creative = UiEvent::GameMode(protocol::GameModeEvent {
        update: protocol::GameModeUpdate::Explicit(protocol::PlayerGameMode::Creative),
    });
    // The first drain binds the session's abilities to the player.
    marks(&mut app, 1, attributes(&[("minecraft:movement", 0.1)]));
    for (sequence, event, expected) in [
        (2, title, [true, false]),
        (3, objective("sidebar", "board"), [true, false]),
        (4, score(1), [true, false]),
        (5, score(1), [false; 2]),
        (6, score(2), [true, false]),
        (7, creative, [true; 2]),
    ] {
        let marked = marks(&mut app, sequence, WorldEvent::Ui(event));
        assert_eq!(marked, expected, "{sequence}");
    }
}

/// Cracks progress on every frame and draw in the world, so recording them marks no UI change.
#[test]
fn recording_block_cracks_leaves_the_ui_unmarked() {
    let (mut app, _) = fixture_app();
    let crack = protocol::BlockCrackEvent {
        position: [0; 3],
        action: protocol::BlockCrackAction::Stop,
    };
    marks(&mut app, 1, WorldEvent::BlockCrack(crack));
    let world = app.world_mut();
    world.increment_change_tick();
    let before = world.resource_ref::<UiRuntimeResource>().last_changed();
    world
        .run_system_cached(
            |mut ui: ResMut<UiRuntimeResource>, world: Res<ClientWorld>| {
                crate::runtime::world::publication::project_block_cracks(
                    &mut ui,
                    world.stream().unwrap(),
                );
            },
        )
        .unwrap();
    let ui = world.resource_ref::<UiRuntimeResource>();
    assert_eq!(ui.block_cracks_status().consumed, 1);
    assert_eq!(ui.last_changed(), before);
}

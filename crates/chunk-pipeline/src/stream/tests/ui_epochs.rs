use super::*;
use client_world::ingestion::MAX_ADMITTED_WORLD_EVENTS;
use protocol::{FormKind, FormRequestEvent, ServerFormModel, TextMenuForm};

fn form(form_id: u32) -> WorldEvent {
    WorldEvent::Ui(UiEvent::Form(FormRequestEvent {
        form_id,
        kind: FormKind::Menu,
        title: Some(Arc::from("Choose")),
        json: Arc::from("{}"),
        model: ServerFormModel::TextMenu(TextMenuForm {
            title: "Choose".into(),
            content: "One".into(),
            buttons: vec!["First".into()].into(),
            button_images: [].into(),
            omitted_images: 0,
        }),
    }))
}

fn form_stream() -> WorldStream {
    WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    })
}

fn transition(dimension: i32) -> WorldEvent {
    WorldEvent::ChangeDimension(ChangeDimensionEvent {
        dimension,
        position: [0.0; 3],
        ..Default::default()
    })
}

#[test]
fn form_epoch_uses_committed_transition_sequence_even_when_dimension_returns() {
    let mut stream = form_stream();
    // Exercise both heavy transitions across bounded commit slices, independent of host speed.
    stream.budget.poll_budget = Duration::ZERO;
    stream.submit(4, form(2)).unwrap();
    stream.submit(3, transition(0)).unwrap();
    stream.submit(2, transition(1)).unwrap();
    assert_eq!(
        stream.form_dimension_epoch(),
        0,
        "uncommitted transitions have no authority"
    );
    stream.submit(1, form(1)).unwrap();
    test_time::eventually("transitions and forms are committed", || {
        stream.poll([0.0; 3], 0);
        stream.committed_sequence() == 4
    });
    assert_eq!(stream.current_dimension(), 0);
    assert_eq!(stream.form_dimension_epoch(), 3);
    let entries = stream.take_committed_ui();
    assert!(matches!(
        entries.as_slice(),
        [
            CommittedUiEvent::Form {
                sequence: 1,
                dimension_epoch: 0,
                ..
            },
            CommittedUiEvent::Form {
                sequence: 4,
                dimension_epoch: 3,
                ..
            }
        ]
    ));
    stream.submit(5, transition(0)).unwrap();
    assert_eq!(
        stream.form_dimension_epoch(),
        5,
        "same dimension still starts a new lifetime"
    );
}

#[test]
fn full_ordering_window_of_forms_commits_one_ui_delta_per_packet() {
    let mut stream = form_stream();
    for sequence in 2..=MAX_ADMITTED_WORLD_EVENTS as u64 {
        stream.submit(sequence, form(sequence as u32)).unwrap();
    }
    stream.submit(1, form(1)).unwrap();
    let entries = stream.take_committed_ui();
    assert_eq!(entries.len(), MAX_ADMITTED_WORLD_EVENTS);
    for (index, entry) in entries.into_iter().enumerate() {
        assert!(
            matches!(entry, CommittedUiEvent::Form { sequence, dimension_epoch: 0, .. }
            if sequence == index as u64 + 1)
        );
    }
}

#[test]
fn full_window_of_links_and_transitions_preserves_local_mount_capacity() {
    let mut stream = form_stream();
    // Exercise capacity across bounded commit slices, independent of host speed.
    stream.budget.poll_budget = Duration::ZERO;
    let event = |sequence: u64| {
        let dimension = ((sequence - 1) / 2 % 2) as i32;
        if sequence.is_multiple_of(2) {
            transition(1 - dimension)
        } else {
            WorldEvent::ActorLink(ActorLinkEvent {
                dimension,
                ridden_unique_id: 90,
                rider_unique_id: 1,
                link_type: ActorLinkType::Rider,
                immediate: false,
                rider_initiated: false,
            })
        }
    };
    for sequence in 2..=MAX_ADMITTED_WORLD_EVENTS as u64 {
        stream.submit(sequence, event(sequence)).unwrap();
    }
    stream.submit(1, event(1)).unwrap();
    test_time::eventually("all mount transitions are committed", || {
        stream.poll([0.0; 3], 0);
        stream.committed_sequence() == MAX_ADMITTED_WORLD_EVENTS as u64
    });
    let entries = stream.take_committed_ui();
    assert_eq!(entries.len(), MAX_ADMITTED_WORLD_EVENTS);
    for (index, entry) in entries.into_iter().enumerate() {
        assert_eq!(
            entry,
            CommittedUiEvent::LocalMount {
                sequence: index as u64 + 1,
                ridden_unique_id: index.is_multiple_of(2).then_some(90),
            }
        );
    }
    let controls = stream.take_committed_controls();
    assert_eq!(
        controls
            .iter()
            .filter(|control| matches!(
                control,
                super::CommittedControlEvent::ChangeDimension { .. }
            ))
            .count(),
        MAX_ADMITTED_WORLD_EVENTS / 2
    );
    assert_eq!(
        controls
            .iter()
            .filter(|control| matches!(
                control,
                super::CommittedControlEvent::LocalMovementFlags {
                    replacement: true,
                    ..
                }
            ))
            .count(),
        MAX_ADMITTED_WORLD_EVENTS / 2
    );
    assert_eq!(
        stream.form_dimension_epoch(),
        MAX_ADMITTED_WORLD_EVENTS as u64
    );
}

#[test]
fn ui_and_block_crack_events_publish_fifo_with_committed_dimension() {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 2,
        local_player_runtime_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    let ui = UiEvent::Hud(HudEvent::Health { health: 17 });
    let crack = BlockCrackEvent {
        position: [-3, 72, 9],
        action: BlockCrackAction::UpdateSpeed {
            progress_per_tick: 2_048,
        },
    };

    stream.submit(1, WorldEvent::Ui(ui.clone())).unwrap();
    stream.submit(2, WorldEvent::BlockCrack(crack)).unwrap();

    assert_eq!(
        stream.take_committed_ui(),
        vec![
            CommittedUiEvent::Ui {
                sequence: 1,
                event: ui,
            },
            CommittedUiEvent::BlockCrack {
                sequence: 2,
                dimension: 2,
                event: crack,
            },
        ]
    );
    assert!(stream.take_committed_ui().is_empty());
}

// Vanilla ignores MobArmorEquipment addressed to the local player; its armor
// is the armor container, so the event neither lands nor stalls the queue.
#[test]
fn local_armor_equipment_is_ignored_like_vanilla() {
    let mut stream = form_stream();
    let helmet = protocol::NetworkItemStack {
        network_id: 100,
        count: 1,
        ..protocol::NetworkItemStack::empty()
    };
    let armor = WorldEvent::ArmorEquipment(Box::new(protocol::ArmorEquipmentEvent {
        actor_runtime_id: 1,
        helmet,
        chestplate: protocol::NetworkItemStack::empty(),
        leggings: protocol::NetworkItemStack::empty(),
        boots: protocol::NetworkItemStack::empty(),
        body: protocol::NetworkItemStack::empty(),
    }));
    stream.submit(1, armor).unwrap();
    stream.submit(2, form(1)).unwrap();
    assert!(stream.authority().actor_armor(1).is_none());
    assert!(matches!(
        stream.take_committed_ui().as_slice(),
        [CommittedUiEvent::Form { sequence: 2, .. }]
    ));
}

#[test]
fn targeted_game_mode_commits_only_the_local_unique_id_in_fifo_order() {
    let mut stream = WorldStream::new(WorldBootstrap {
        dimension: 0,
        local_player_runtime_id: 42,
        local_player_unique_id: -55,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    let mode = protocol::GameModeEvent {
        update: protocol::GameModeUpdate::Explicit(protocol::PlayerGameMode::Creative),
    };
    let update = |actor_unique_id| {
        WorldEvent::Ui(UiEvent::PlayerGameMode {
            actor_unique_id,
            tick: 0,
            event: mode,
        })
    };
    // Matching the runtime ID is insufficient; -1 and 0 are not wildcard addresses.
    for (sequence, target) in [(1, 42), (2, -1), (3, 0)] {
        stream.submit(sequence, update(target)).unwrap();
    }
    assert!(stream.take_committed_ui().is_empty());
    stream.submit(5, update(-55)).unwrap();
    assert!(
        stream.take_committed_ui().is_empty(),
        "the sequence gap still fences UI"
    );
    stream.submit(4, update(77)).unwrap();
    assert_eq!(
        stream.take_committed_ui(),
        vec![CommittedUiEvent::Ui {
            sequence: 5,
            event: UiEvent::GameMode(mode)
        }]
    );
    assert!(stream.take_committed_ui().is_empty());
}

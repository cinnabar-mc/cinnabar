use super::*;

/// A location received for a legacy player marker.
fn player(position: Option<[f32; 3]>) -> LocatorEvent {
    LocatorEvent::Player {
        actor_unique_id: 7,
        position,
        dimension: 0,
    }
}

/// The camera is sampled only for markers in its dimension, including ones experience covers.
#[test]
fn locator_view_samples_the_camera_only_while_the_dimension_has_markers() {
    let mut runtime = crate::ui_runtime::UiRuntime::new(1);
    let unused = || -> Option<LocatorView> { panic!("no marker to project") };
    assert!(runtime.locator_view(0, unused).is_none());
    let event = player(Some([1.0, 64.0, 2.0]));
    runtime.session.locator.apply(event);
    assert!(runtime.locator_view(1, unused).is_none());
    runtime.session.locator.experience_changed(100);
    for position in [[1.0, 63.0, 2.0], [2.0, 64.0, 3.0]] {
        let view = LocatorView {
            position,
            ..Default::default()
        };
        assert_eq!(runtime.locator_view(0, || Some(view)), Some(view));
    }
    runtime.session.locator.apply(player(None));
    assert!(runtime.locator_view(0, unused).is_none());
}

#[test]
fn locator_hiding_and_experience_deadline_preserve_server_locations() {
    let mut state = LocatorState::default();
    assert!(!state.visible(0, 0));
    state.apply(player(Some([1.0, 64.0, 2.0])));
    assert!(state.visible(0, 0));
    state.experience_changed(100);
    let deadline = 100 + EXPERIENCE_HOLD_MILLIS;
    assert!(!state.visible(0, deadline - 1));
    assert!(state.visible(0, deadline));
    state.apply(player(None));
    assert!(!state.visible(0, deadline));
}

#[test]
fn locator_waypoint_partial_updates_removal_and_dimension_filtering() {
    let mut state = LocatorState::default();
    let id = uuid::Uuid::from_u128(1);
    let event = |update| LocatorEvent::Waypoint {
        id,
        replace: false,
        update: Some(update),
    };
    state.apply(event(LocatorWaypointUpdate {
        position: Some(([1.0, 64.0, 2.0], 1)),
        visible: Some(true),
        ..Default::default()
    }));
    assert!(!state.visible(0, 0));
    assert!(state.visible(1, 0));
    state.apply(event(LocatorWaypointUpdate {
        color: Some([1, 2, 3, 255]),
        ..Default::default()
    }));
    let paint = state.paint(LocatorView::default(), 1);
    assert_eq!(paint.markers.len(), 1);
    assert_eq!(paint.markers[0].color, [1, 2, 3, 255]);
    assert_eq!(paint.markers[0].position, [1.0, 64.0, 2.0]);
    state.apply(event(LocatorWaypointUpdate {
        visible: Some(false),
        ..Default::default()
    }));
    assert!(!state.visible(1, 0));
    state.apply(LocatorEvent::Waypoint {
        id,
        replace: false,
        update: None,
    });
    assert!(state.waypoints.is_empty());
}

#[test]
fn locator_invalid_position_is_counted_without_replacing_the_previous_location() {
    let mut state = LocatorState::default();
    state.apply(player(Some([1.0, 2.0, 3.0])));
    state.apply(player(Some([f32::NAN, 2.0, 3.0])));
    assert_eq!(state.skipped, 1);
    assert_eq!(
        state.paint(LocatorView::default(), 0).markers[0].position,
        [1.0, 2.0, 3.0]
    );
}

#[test]
fn locator_player_locations_and_session_replacement_respect_their_owners() {
    let mut runtime = crate::ui_runtime::UiRuntime::new(1);
    runtime.session.locator.apply(player(Some([1.0, 2.0, 3.0])));
    assert!(runtime.session.locator.visible(0, 0));
    assert!(!runtime.session.locator.visible(1, 0));
    assert!(
        runtime
            .session
            .locator
            .paint(LocatorView::default(), 1)
            .markers
            .is_empty()
    );
    runtime.session = runtime.session.next_session(2);
    assert!(!runtime.session.locator.visible(0, 0));
}

#[test]
fn locator_add_replaces_fields_from_an_earlier_waypoint_with_the_same_id() {
    let mut state = LocatorState::default();
    let id = uuid::Uuid::from_u128(1);
    state.apply(LocatorEvent::Waypoint {
        id,
        replace: false,
        update: Some(LocatorWaypointUpdate {
            position: Some(([1.0, 2.0, 3.0], 0)),
            color: Some([1, 2, 3, 255]),
            ..Default::default()
        }),
    });
    state.apply(LocatorEvent::Waypoint {
        id,
        replace: true,
        update: Some(LocatorWaypointUpdate {
            position: Some(([4.0, 5.0, 6.0], 0)),
            ..Default::default()
        }),
    });
    let paint = state.paint(LocatorView::default(), 0);
    assert_eq!(paint.markers[0].position, [4.0, 5.0, 6.0]);
    assert_eq!(paint.markers[0].color, [255; 4]);
}

#[test]
fn locator_tracks_only_explicitly_authorized_actors_and_honors_hiding() {
    let mut state = LocatorState::default();
    let id = uuid::Uuid::from_u128(1);
    state.apply(LocatorEvent::Waypoint {
        id,
        replace: true,
        update: Some(LocatorWaypointUpdate {
            actor_unique_id: Some(9),
            client_position_authority: Some(true),
            ..Default::default()
        }),
    });
    let mut requested = Vec::new();
    state.observe_actors(1, |actor| {
        requested.push(actor);
        Some([4.0, 5.0, 6.0])
    });
    assert_eq!(requested, vec![9]);
    assert!(!state.visible(0, 0));
    assert!(state.visible(1, 0));
    assert_eq!(
        state.paint(LocatorView::default(), 1).markers[0].position,
        [4.0, 5.0, 6.0]
    );
    state.apply(LocatorEvent::Waypoint {
        id,
        replace: false,
        update: Some(LocatorWaypointUpdate {
            visible: Some(false),
            ..Default::default()
        }),
    });
    assert!(!state.visible(1, 0));
    assert!(state.paint(LocatorView::default(), 1).markers.is_empty());
}

/// A joined world whose committed UI events reach the locator as they do in a frame.
struct ListedWorld {
    stream: chunk_pipeline::WorldStream,
    player: player_state::PlayerState,
    runtime: crate::ui_runtime::UiRuntime,
    sequence: u64,
}

impl ListedWorld {
    fn new() -> Self {
        Self {
            stream: chunk_pipeline::WorldStream::new(protocol::WorldBootstrap {
                local_player_unique_id: 1,
                local_player_runtime_id: 1,
                dimension: 0,
                player_position: [0.0; 3],
                world_spawn_position: [0; 3],
                air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
                block_network_ids_are_hashes: false,
            }),
            player: player_state::PlayerState::new(1),
            runtime: crate::ui_runtime::UiRuntime::new(1),
            sequence: 0,
        }
    }

    fn submit(&mut self, event: protocol::WorldEvent) {
        self.sequence += 1;
        self.stream.submit(self.sequence, event).unwrap();
    }

    fn list(&mut self, uuid: u8, unique_id: i64) {
        self.update_list(&[added(uuid, unique_id)]);
    }

    fn unlist(&mut self, uuid: u8) {
        self.update_list(&[removed(uuid)]);
    }

    fn update_list(&mut self, entries: &[protocol::PlayerListEntry]) {
        self.submit(protocol::WorldEvent::Actor(
            protocol::ActorEvent::PlayerList(protocol::PlayerListUpdateEvent {
                entries: entries.into(),
            }),
        ));
    }

    fn locate(&mut self, actor_unique_id: i64, position: Option<[f32; 3]>) {
        self.submit(protocol::WorldEvent::Ui(protocol::UiEvent::Locator(vec![
            LocatorEvent::Player {
                actor_unique_id,
                position,
                dimension: 0,
            },
        ])));
    }

    /// Applies every committed UI event, then returns the marker positions on the bar.
    fn markers(&mut self) -> Vec<[f32; 3]> {
        for committed in self.stream.take_committed_ui() {
            let client_world::CommittedUiEvent::Ui { sequence, event } = committed else {
                continue;
            };
            self.runtime
                .apply(
                    &mut self.player,
                    crate::ui_runtime::SequencedUiEvent {
                        session_id: 1,
                        fifo_sequence: sequence,
                        local_millis: 0,
                        server_tick: None,
                        event,
                    },
                )
                .unwrap();
        }
        let locator = &self.runtime.session.locator;
        let markers = locator.paint(LocatorView::default(), 0).markers;
        assert_eq!(locator.visible(0, 0), !markers.is_empty());
        markers.iter().map(|marker| marker.position).collect()
    }
}

fn added(uuid: u8, unique_id: i64) -> protocol::PlayerListEntry {
    protocol::PlayerListEntry::Add {
        uuid: [uuid; 16],
        unique_id,
        username: "Player".into(),
        verified: true,
        xuid: "".into(),
        skin: protocol::PlayerSkin::Unavailable(protocol::PlayerSkinUnavailable::InvalidDimensions),
    }
}

fn removed(uuid: u8) -> protocol::PlayerListEntry {
    protocol::PlayerListEntry::Remove { uuid: [uuid; 16] }
}

const FIRST: [f32; 3] = [1.0, 64.0, 2.0];
const SECOND: [f32; 3] = [8.0, 70.0, 9.0];

#[test]
fn leaving_the_player_list_clears_only_that_players_location() {
    let mut world = ListedWorld::new();
    world.list(7, 70);
    world.list(8, 80);
    world.locate(70, Some(FIRST));
    world.locate(80, Some(SECOND));
    assert_eq!(world.markers(), [FIRST, SECOND]);
    world.unlist(7);
    assert_eq!(world.markers(), [SECOND]);
    world.unlist(7);
    world.unlist(9);
    assert_eq!(world.markers(), [SECOND]);
    world.unlist(8);
    assert!(world.markers().is_empty());
}

#[test]
fn a_location_and_the_removal_after_it_stay_ordered_within_one_frame() {
    let mut world = ListedWorld::new();
    world.list(7, 70);
    world.locate(70, Some(FIRST));
    world.unlist(7);
    assert!(world.markers().is_empty());
}

#[test]
fn a_rejoined_player_shows_only_the_location_sent_after_rejoining() {
    for rejoined_id in [70, 71] {
        let mut world = ListedWorld::new();
        world.list(7, 70);
        world.locate(70, Some(FIRST));
        assert_eq!(world.markers(), [FIRST]);
        world.unlist(7);
        world.list(7, rejoined_id);
        assert!(world.markers().is_empty());
        world.locate(rejoined_id, Some(SECOND));
        assert_eq!(world.markers(), [SECOND]);
        world.unlist(7);
        assert!(world.markers().is_empty());
    }
}

#[test]
fn removal_clears_the_id_an_earlier_entry_of_the_same_update_assigned() {
    let mut world = ListedWorld::new();
    world.list(7, 70);
    world.locate(71, Some(FIRST));
    assert_eq!(world.markers(), [FIRST]);
    world.update_list(&[added(7, 71), removed(7)]);
    assert!(world.markers().is_empty());
}

/// Bedrock accepts a location without consulting the player list, so only a hide clears this one.
#[test]
fn a_location_sent_after_the_removal_shows_until_it_is_hidden() {
    let mut world = ListedWorld::new();
    world.list(7, 70);
    world.unlist(7);
    world.locate(70, Some(FIRST));
    assert_eq!(world.markers(), [FIRST]);
    world.locate(70, None);
    assert!(world.markers().is_empty());
}

/// The spawned ID replaces the listed one for appearances, but locations follow the listed one.
#[test]
fn removal_clears_the_listed_id_of_a_player_spawned_with_another() {
    let mut world = ListedWorld::new();
    world.list(7, 70);
    world.submit(protocol::WorldEvent::Actor(protocol::ActorEvent::Spawn(
        protocol::ActorSpawnEvent {
            dimension: 0,
            unique_id: 700,
            runtime_id: 7,
            kind: protocol::ActorKind::Player {
                uuid: [7; 16],
                username: "Player".into(),
            },
            position: FIRST,
            velocity: [0.0; 3],
            pitch: 0.0,
            yaw: 0.0,
            head_yaw: 0.0,
            body_yaw: 0.0,
            held_item: Default::default(),
            metadata: [].into(),
            attributes: [].into(),
            properties: [].into(),
            links: [].into(),
        },
    )));
    world.locate(70, Some(FIRST));
    assert_eq!(world.markers(), [FIRST]);
    world.unlist(7);
    assert!(world.markers().is_empty());
}

use std::sync::Arc;

use chunk_pipeline::WorldStream;
use client_world::CommittedControlEvent;
use protocol::{
    ActorEvent, PlayerListEntry, PlayerListUpdateEvent, PlayerSkin, PlayerSkinUnavailable,
    WorldBootstrap, WorldEvent,
};

use super::refresh_player_list_cache_for_controls;
use client_ui::ui_runtime::UiRuntime;

#[test]
fn player_list_marker_refreshes_known_names_without_a_ui_event() {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    stream
        .submit(
            1,
            WorldEvent::Actor(ActorEvent::PlayerList(PlayerListUpdateEvent {
                entries: Arc::from([PlayerListEntry::Add {
                    uuid: [7; 16],
                    unique_id: 7,
                    username: Arc::from("Alex"),
                    verified: true,
                    xuid: "2535400000000007".into(),
                    skin: PlayerSkin::Unavailable(PlayerSkinUnavailable::InvalidDimensions),
                }]),
            })),
        )
        .unwrap();
    let controls = stream.take_committed_controls();
    assert_eq!(
        controls,
        vec![CommittedControlEvent::PlayerListChanged { sequence: 1 }]
    );
    assert!(stream.take_committed_ui().is_empty());

    let mut ui = UiRuntime::new(1);
    refresh_player_list_cache_for_controls(&stream, &mut ui, &controls);
    assert_eq!(ui.known_player_names(), [Arc::<str>::from("Alex")]);
    assert_eq!(
        ui.session.player_roster.xuids().collect::<Vec<_>>(),
        ["2535400000000007"]
    );
    assert!(ui.session.player_roster.rows()[0].skin.is_none());
    let skin = render_api::StandardSkin {
        width: 64,
        height: 64,
        rgba8: vec![255; 64 * 64 * 4].into(),
        cape: None,
        geometry: None,
    };
    stream
        .submit(
            2,
            WorldEvent::Actor(ActorEvent::Skin {
                uuid: [7; 16],
                skin: PlayerSkin::Standard(skin.clone()),
            }),
        )
        .unwrap();
    let controls = stream.take_committed_controls();
    assert_eq!(
        controls,
        vec![CommittedControlEvent::PlayerListChanged { sequence: 2 }]
    );
    refresh_player_list_cache_for_controls(&stream, &mut ui, &controls);
    assert_eq!(ui.session.player_roster.rows()[0].skin, Some(skin));
    let (changed, allocations) =
        test_alloc::count(|| refresh_player_list_cache_for_controls(&stream, &mut ui, &controls));
    assert!(!changed);
    assert_eq!(allocations, 0, "a restored marker must reuse the roster");
    let (changed, allocations) = test_alloc::count(|| {
        ui.refresh_committed_identities(
            stream.biome_tint_identity().stream(),
            None,
            stream.authority(),
        )
    });
    assert!(!changed);
    assert_eq!(
        allocations, 0,
        "an unrelated UI drain must reuse the roster"
    );
    // A drawn replacement never reaches completion, even when the roster changes meanwhile.
    ui.session.player_roster.set_presentation(
        [(
            [7; 16],
            client_ui::ui_runtime::player_roster::RowPresentation {
                name: Some("Alias".into()),
                annotation: None,
            },
        )]
        .into(),
    );
    stream
        .submit(
            3,
            WorldEvent::Actor(ActorEvent::PlayerList(PlayerListUpdateEvent {
                entries: Arc::from([PlayerListEntry::Add {
                    uuid: [8; 16],
                    unique_id: 8,
                    username: Arc::from("Sam"),
                    verified: true,
                    xuid: "2535400000000008".into(),
                    skin: PlayerSkin::Unavailable(PlayerSkinUnavailable::InvalidDimensions),
                }]),
            })),
        )
        .unwrap();
    let controls = stream.take_committed_controls();
    assert!(refresh_player_list_cache_for_controls(
        &stream, &mut ui, &controls
    ));
    let mut known: Vec<_> = ui.known_player_names().iter().map(|name| &**name).collect();
    known.sort_unstable();
    assert_eq!(known, ["Alex", "Sam"]);
    let drawn = ui.session.player_roster.rows().iter();
    assert_eq!(drawn.filter(|row| &*row.name == "Alias").count(), 1);
    stream
        .submit(
            4,
            WorldEvent::Actor(ActorEvent::PlayerList(PlayerListUpdateEvent {
                entries: Arc::from([
                    PlayerListEntry::Remove { uuid: [7; 16] },
                    PlayerListEntry::Remove { uuid: [8; 16] },
                ]),
            })),
        )
        .unwrap();
    let controls = stream.take_committed_controls();
    assert!(refresh_player_list_cache_for_controls(
        &stream, &mut ui, &controls
    ));
    assert!(ui.known_player_names().is_empty());
    assert!(ui.session.player_roster.rows().is_empty());
}

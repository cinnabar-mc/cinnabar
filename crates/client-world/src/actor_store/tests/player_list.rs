use super::*;

#[test]
fn render_players_join_roster_skins_and_sort_by_runtime_id() {
    let skin = protocol::PlayerSkin::Standard(render_api::StandardSkin {
        geometry: None,
        cape: None,
        width: 64,
        height: 64,
        rgba8: vec![9; 64 * 64 * 4].into(),
    });
    let mut store = ActorStore::new(1, 0);
    for (sequence, runtime_id, unique_id, uuid) in [(1, 20, 2, [2; 16]), (2, 10, 1, [1; 16])] {
        let mut event = spawn(runtime_id, unique_id);
        let ActorEvent::Spawn(spawn) = &mut event else {
            unreachable!()
        };
        spawn.kind = ActorKind::Player {
            uuid,
            username: format!("player-{runtime_id}").into(),
        };
        store.apply(1, sequence, event);
    }
    store.apply(
        1,
        3,
        ActorEvent::PlayerList(PlayerListUpdateEvent {
            entries: Arc::from([PlayerListEntry::Add {
                uuid: [1; 16],
                unique_id: 1,
                username: "player-10".into(),
                verified: true,
                xuid: "".into(),
                skin: skin.clone(),
            }]),
        }),
    );

    let players = store.render_players(None);
    assert_eq!(
        players
            .iter()
            .map(|(actor, _)| actor.runtime_id)
            .collect::<Vec<_>>(),
        [10, 20]
    );
    assert_eq!(players[0].1.map(|profile| &profile.skin), Some(&skin));
    assert!(players[1].1.is_none());
    assert_eq!(
        store.player_profile(10).map(|profile| &profile.skin),
        Some(&skin),
        "the exact roster profile remains addressable even when remote publication excludes it",
    );

    let remote_players = store.render_players(Some(10));
    assert_eq!(remote_players.len(), 1);
    assert_eq!(remote_players[0].0.runtime_id, 20);
}

/// Later players keep their skins however many are listed, and still have them after others leave.
#[test]
fn a_large_roster_keeps_every_players_skin() {
    const PLAYERS: u8 = 200;
    // Players share one raster, so the roster lists 200 MiB of skins without allocating it.
    let side = render_api::MAX_STANDARD_SKIN_SIDE;
    let skin = PlayerSkin::Standard(StandardSkin {
        geometry: None,
        cape: None,
        width: side,
        height: side,
        rgba8: vec![7; (side * side * 4) as usize].into(),
    });
    let mut store = ActorStore::new(1, 0);
    for player in 1..=PLAYERS {
        store.apply(
            1,
            player.into(),
            ActorEvent::PlayerList(PlayerListUpdateEvent {
                entries: Arc::from([PlayerListEntry::Add {
                    uuid: [player; 16],
                    unique_id: player.into(),
                    username: format!("player-{player}").into(),
                    verified: true,
                    xuid: "".into(),
                    skin: skin.clone(),
                }]),
            }),
        );
        assert_eq!(
            store.roster.players[&[player; 16]].skin, skin,
            "player {player} lost its skin"
        );
    }
    store.apply(
        1,
        u64::from(PLAYERS) + 1,
        ActorEvent::PlayerList(PlayerListUpdateEvent {
            entries: (1..PLAYERS)
                .map(|player| PlayerListEntry::Remove { uuid: [player; 16] })
                .collect(),
        }),
    );
    assert_eq!(store.player_count(), 1);
    assert_eq!(store.roster.players[&[PLAYERS; 16]].skin, skin);
}

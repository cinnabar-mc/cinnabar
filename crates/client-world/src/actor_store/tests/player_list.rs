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

#[test]
fn incremental_player_lists_cannot_exceed_the_store_skin_byte_budget() {
    let skin_bytes = 64 * 64 * 4;
    let skin = |value| {
        PlayerSkin::Standard(StandardSkin {
            geometry: None,
            cape: None,
            width: 64,
            height: 64,
            rgba8: vec![value; skin_bytes].into(),
        })
    };
    let add = |uuid, unique_id, skin| {
        ActorEvent::PlayerList(PlayerListUpdateEvent {
            entries: Arc::from([PlayerListEntry::Add {
                uuid,
                unique_id,
                username: format!("player-{unique_id}").into(),
                verified: true,
                xuid: "".into(),
                skin,
            }]),
        })
    };
    let mut store = ActorStore::with_limits(1, 0, 2, 2, skin_bytes);

    assert_eq!(
        store.apply(1, 1, add([1; 16], 1, skin(1))),
        ActorApplyResult::Updated
    );
    assert_eq!(
        store.apply(1, 2, add([2; 16], 2, skin(2))),
        ActorApplyResult::Updated
    );
    assert_eq!(store.roster.retained_player_skin_bytes, skin_bytes);
    assert_eq!(
        store.roster.players[&[2; 16]].skin,
        PlayerSkin::Unavailable(PlayerSkinUnavailable::RetainedBudgetExceeded)
    );

    let oversized_replacement = PlayerSkin::Standard(StandardSkin {
        geometry: None,
        cape: None,
        width: 128,
        height: 128,
        rgba8: vec![9; 128 * 128 * 4].into(),
    });
    store.apply(1, 3, add([1; 16], 10, oversized_replacement));
    assert_eq!(store.roster.retained_player_skin_bytes, skin_bytes);
    assert_eq!(store.roster.players[&[1; 16]].unique_id, 10);
    assert_eq!(store.roster.players[&[1; 16]].skin, skin(1));

    store.apply(
        1,
        4,
        ActorEvent::PlayerList(PlayerListUpdateEvent {
            entries: Arc::from([PlayerListEntry::Remove { uuid: [1; 16] }]),
        }),
    );
    assert_eq!(store.roster.retained_player_skin_bytes, 0);
    store.apply(1, 5, add([2; 16], 2, skin(3)));
    assert_eq!(store.roster.retained_player_skin_bytes, skin_bytes);
    assert!(matches!(
        store.roster.players[&[2; 16]].skin,
        PlayerSkin::Standard(_)
    ));
}

/// A texture that deflate cannot shrink, distinct per `seed`.
fn noise_skin(side: u32, seed: u64) -> StandardSkin {
    let mut state = seed;
    let texels = std::iter::repeat_with(|| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (state >> 32) as u8
    });
    StandardSkin {
        geometry: None,
        cape: None,
        width: side,
        height: side,
        rgba8: texels
            .take((side * side * 4) as usize)
            .collect::<Vec<_>>()
            .into(),
    }
}

fn list_packed(store: &mut ActorStore, player: u16, skin: &PlayerSkin) {
    let mut uuid = [0; 16];
    uuid[..2].copy_from_slice(&player.to_le_bytes());
    store.apply(
        1,
        store.latest_sequence + 1,
        ActorEvent::PlayerList(PlayerListUpdateEvent {
            entries: Arc::from([PlayerListEntry::Add {
                uuid,
                unique_id: player.into(),
                username: format!("player-{player}").into(),
                verified: true,
                xuid: "".into(),
                skin: skin.clone(),
            }]),
        }),
    );
}

/// Shaded pixel art over a half-empty atlas, drawn at 64 texels and enlarged to `side`.
fn drawn_skin(side: u32) -> StandardSkin {
    let shades = noise_skin(64, 1).rgba8;
    let scale = side / 64;
    let rgba8: Vec<u8> = (0..side * side)
        .flat_map(|at| {
            let (x, y) = (at % side / scale, at / side / scale);
            let shade = shades[(y * 64 + x) as usize] % 12;
            if (x / 8 + y / 8) % 2 == 0 {
                [0; 4]
            } else {
                [60 + 9 * shade, 40 + 6 * shade, 90 + shade, 255]
            }
        })
        .collect();
    StandardSkin {
        geometry: None,
        cape: None,
        width: side,
        height: side,
        rgba8: rgba8.into(),
    }
}

/// A full roster of the largest skins keeps every one, in a fraction of the 4 GiB they unpack to.
#[test]
fn a_full_roster_of_the_largest_skins_stays_within_its_byte_budget() {
    use crate::actor_store::{MAX_TRACKED_PLAYER_SKIN_BYTES, MAX_TRACKED_PLAYERS};
    let skin = drawn_skin(render_api::MAX_STANDARD_SKIN_SIDE);
    let listed = PlayerSkin::Standard(skin.clone()).packed();
    let mut store = ActorStore::new(1, 0);
    for player in 0..MAX_TRACKED_PLAYERS as u16 {
        list_packed(&mut store, player, &listed);
    }
    assert_eq!(store.player_count(), MAX_TRACKED_PLAYERS);
    let kept = (store.roster.players.values())
        .filter(|profile| profile.skin == listed)
        .count();
    assert_eq!(kept, MAX_TRACKED_PLAYERS);
    assert!(MAX_TRACKED_PLAYERS * skin.rgba8.len() >= 4 << 30);
    assert!(store.roster.retained_player_skin_bytes <= MAX_TRACKED_PLAYER_SKIN_BYTES);
    assert_eq!(listed.unpacked(), Some(skin));
}

/// Incompressible skins stop at the budget, and a leaving player's share goes to the next.
#[test]
fn a_full_byte_budget_frees_as_players_leave() {
    let skins = [1, 2, 3].map(|seed| PlayerSkin::Standard(noise_skin(64, seed)).packed());
    let PlayerSkin::Packed(packed) = &skins[0] else {
        unreachable!()
    };
    let mut store = ActorStore::with_limits(1, 0, 4, 4, packed.packed_bytes() * 5 / 2);
    for (player, skin) in (1..).zip(&skins) {
        list_packed(&mut store, player, skin);
    }
    let shown = |store: &ActorStore, player: u8| {
        let mut uuid = [0; 16];
        uuid[0] = player;
        store.roster.players[&uuid].skin.clone()
    };
    assert_eq!(
        [shown(&store, 1), shown(&store, 2)],
        [skins[0].clone(), skins[1].clone()]
    );
    assert_eq!(
        shown(&store, 3),
        PlayerSkin::Unavailable(PlayerSkinUnavailable::RetainedBudgetExceeded)
    );
    let mut leaver = [0; 16];
    leaver[0] = 1;
    store.apply(
        1,
        store.latest_sequence + 1,
        ActorEvent::PlayerList(PlayerListUpdateEvent {
            entries: Arc::from([PlayerListEntry::Remove { uuid: leaver }]),
        }),
    );
    list_packed(&mut store, 4, &skins[2]);
    assert_eq!(shown(&store, 4), skins[2]);
    assert_eq!(shown(&store, 2), skins[1]);
}

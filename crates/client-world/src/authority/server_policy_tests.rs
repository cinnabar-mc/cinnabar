use super::*;

fn authority() -> WorldAuthority {
    WorldAuthority::new(
        WorldBootstrap {
            local_player_unique_id: 1,
            local_player_runtime_id: 1,
            dimension: 0,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: 0,
            block_network_ids_are_hashes: false,
        },
        Arc::new(RuntimeAssets::diagnostic()),
        None,
        [0.0; 3],
        None,
    )
}

fn policy(revision: u64, mods: &[&str]) -> ServerPolicy {
    ServerPolicy {
        revision,
        disabled_mods: mods.iter().map(|id| (*id).to_owned()).collect(),
        ..Default::default()
    }
}

#[test]
fn only_newer_snapshots_replace_the_policy() {
    let mut authority = authority();
    assert_eq!(authority.server_policy(), &ServerPolicy::default());
    let mut sequence = 0;
    let mut commit = |sent, expected| {
        sequence += 1;
        authority
            .apply_ordered_event(WorldEvent::ServerPolicy(sent), Some(sequence))
            .unwrap();
        assert_eq!(authority.server_policy(), &expected);
    };
    let first = policy(5, &["a", "b"]);
    commit(first.clone(), first.clone());
    commit(policy(5, &[]), first.clone());
    commit(policy(4, &["c"]), first);
    commit(policy(6, &["b"]), policy(6, &["b"]));
    commit(policy(9, &[]), policy(9, &[]));
}

#[test]
fn the_policy_outlives_a_dimension_change_but_not_the_connection() {
    let mut first = authority();
    let sent = policy(5, &["a"]);
    first
        .apply_ordered_event(WorldEvent::ServerPolicy(sent.clone()), Some(1))
        .unwrap();
    first.reset_dimension(2, 1);
    assert_eq!(first.server_policy(), &sent);

    let mut second = authority();
    assert_eq!(second.server_policy(), &ServerPolicy::default());
    second
        .apply_ordered_event(WorldEvent::ServerPolicy(policy(1, &["b"])), Some(1))
        .unwrap();
    assert_eq!(second.server_policy(), &policy(1, &["b"]));
}

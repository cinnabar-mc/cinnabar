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

/// Snapshots arrive in order, so the last one applies however its sender numbered it: servers
/// behind one proxy each count from 1 on the same connection.
#[test]
fn the_last_snapshot_applies_whatever_its_senders_numbering() {
    let mut authority = authority();
    assert_eq!(authority.server_policy(), &ServerPolicy::default());
    let sent = [
        policy(5, &["a", "b"]),
        policy(1, &["b"]),
        policy(1, &[]),
        policy(u64::MAX, &["c"]),
        policy(1, &[]),
    ];
    for (sent, received) in sent.into_iter().zip(1..) {
        let disabled = sent.disabled_mods.clone();
        authority
            .apply_ordered_event(WorldEvent::ServerPolicy(sent), Some(received))
            .unwrap();
        let current = authority.server_policy();
        assert_eq!(current.disabled_mods, disabled);
        assert_eq!(current.revision, received, "mods see every snapshot as new");
    }
}

#[test]
fn the_policy_outlives_a_dimension_change_but_not_the_connection() {
    let mut first = authority();
    let sent = policy(1, &["a"]);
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

#[test]
fn a_replaced_denial_is_still_drained_once() {
    let mut authority = authority();
    for (sequence, sent) in [policy(1, &["a", "b"]), policy(2, &["b"]), policy(1, &["c"])]
        .into_iter()
        .enumerate()
    {
        authority
            .apply_ordered_event(WorldEvent::ServerPolicy(sent), Some(sequence as u64 + 1))
            .unwrap();
    }
    assert_eq!(
        authority.take_disabled_mods(),
        policy(0, &["a", "b", "c"]).disabled_mods
    );
    assert!(authority.take_disabled_mods().is_empty());
}

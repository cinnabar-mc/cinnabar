use super::*;

#[test]
fn server_fog_starts_empty_and_each_stack_replaces_the_last() {
    let mut authority = WorldAuthority::new(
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
    );
    assert!(authority.server_fog().is_empty());
    for (sequence, stack) in [
        vec!["minecraft:fog_hell", "lunar:no_fog"],
        vec!["lunar:no_fog_nether"],
        vec![],
    ]
    .into_iter()
    .enumerate()
    {
        let identifiers: Arc<[Arc<str>]> = stack.iter().map(|id| Arc::from(*id)).collect();
        authority
            .apply_ordered_event(WorldEvent::ServerFog(identifiers), Some(sequence as u64))
            .unwrap();
        let stored: Vec<&str> = authority.server_fog().iter().map(|id| &**id).collect();
        assert_eq!(stored, stack);
    }
}

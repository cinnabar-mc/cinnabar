use super::*;

#[test]
fn forced_remesh_redirties_every_resident_and_known_air_sub_chunk() {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    let keys = [
        SubChunkKey::new(0, -1, -4, 2),
        SubChunkKey::new(0, 0, -4, 0),
        SubChunkKey::new(0, 1, -4, -2),
    ];
    for key in keys {
        stream
            .authority
            .update_block(
                key,
                BlockUpdate::new(0, 0, 0, 0, 99),
                protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
            )
            .unwrap();
        stream.residency.resident.insert(key);
    }
    let known_air = SubChunkKey::new(0, 2, -4, 3);
    stream.record_known_air(known_air);
    stream.mark_light_changed_sources(keys.into_iter().chain([known_air]));
    light_scheduler::settle_light(&mut stream, [0.0; 3]);
    let previously_dirty_at = std::time::Instant::now();
    stream.mark_dirty_exact(keys[0], previously_dirty_at);
    let started = previously_dirty_at + Duration::from_millis(1);

    stream.remesh_all_resident(started);

    let generations = keys
        .into_iter()
        .chain([known_air])
        .map(|key| {
            let dirty = stream.mesh.revisions.dirty(key).unwrap();
            assert_eq!(dirty.since, started);
            (key, dirty.revision)
        })
        .collect::<BTreeMap<_, _>>();
    assert_eq!(
        generations.values().collect::<BTreeSet<_>>().len(),
        4,
        "every forced remesh key must receive one unique generation"
    );

    assert_eq!(stream.dispatch_mesh_jobs([0.0; 3], 3), 3);
    assert!(stream.take_mesh_changes().iter().any(|change| {
        matches!(
            change,
            super::WorldMeshChange::Remove { key, generation, dirty_since, .. }
                if *key == known_air
                    && generations[key] == *generation
                    && *dirty_since == started
        )
    }));
}

// A pack swap's parallel rebuild matches one thread meshing the same neighbourhoods in order.
#[test]
fn resource_remesh_in_parallel_matches_a_serial_rebuild() {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    let keys: Vec<_> = (-1..=1)
        .flat_map(|x| (0..=1).map(move |y| SubChunkKey::new(0, x, y, 0)))
        .collect();
    for (index, key) in keys.iter().enumerate() {
        for offset in 0..4u8 {
            let at = (index as u8 + offset * 3) % 16;
            stream
                .authority
                .update_block(
                    *key,
                    BlockUpdate::new(at, offset, 15 - at, 0, 99),
                    protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
                )
                .unwrap();
        }
        stream.residency.resident.insert(*key);
    }
    stream.mark_light_changed_sources(keys.iter().copied());
    light_scheduler::settle_light(&mut stream, [0.0; 3]);
    let snapshot = || {
        stream
            .resource_mesh_snapshot(keys.iter().copied())
            .expect("every neighbourhood is lit")
    };
    let assets = stream.runtime_assets().clone();
    let serial = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap()
        .install(|| snapshot().build(&assets))
        .expect("biomes resolve");
    let parallel = rayon::ThreadPoolBuilder::new()
        .num_threads(4)
        .build()
        .unwrap()
        .install(|| snapshot().build(&assets))
        .expect("biomes resolve");
    assert_eq!(
        serial.iter().map(|(key, ..)| *key).collect::<Vec<_>>(),
        keys
    );
    assert!(
        serial
            .iter()
            .any(|(_, mesh, _)| *mesh != Default::default())
    );
    assert_eq!(serial, parallel);
}

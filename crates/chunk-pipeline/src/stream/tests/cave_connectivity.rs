use super::*;

#[test]
fn cave_bfs_traverses_a_known_all_air_node_between_rendered_chunks() {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    let left = SubChunkKey::new(0, -1, 0, 0);
    let air = SubChunkKey::new(0, 0, 0, 0);
    let right = SubChunkKey::new(0, 1, 0, 0);
    stream
        .residency
        .connectivity
        .insert(left, ::meshing::FaceConnectivity::all());
    stream
        .residency
        .connectivity
        .insert(right, ::meshing::FaceConnectivity::all());
    stream.record_known_air(air);
    stream.mark_dirty_exact(air, Instant::now());

    stream.dispatch_mesh_jobs([0.0; 3], 0);

    assert_eq!(
        stream.connectivity(air),
        Some(::meshing::FaceConnectivity::all())
    );
    let visible = stream.cave_visible_sub_chunks(left);
    assert!(visible.contains(&air));
    assert!(visible.contains(&right));
}

#[test]
fn leaf_slab_connectivity_crosses_world_cave_graph_but_opaque_slab_stops_it() {
    let runtime_assets = Arc::new(cave_test_assets());
    let classifier = BlockClassifier::new(0);
    let leaf = cave_test_slab(1);
    let opaque = cave_test_slab(2);
    let leaf_mesh = mesh_sub_chunk(
        &classifier,
        &runtime_assets,
        NetworkIdMode::Sequential,
        &Neighbourhood::empty(),
        &leaf,
    );
    let opaque_mesh = mesh_sub_chunk(
        &classifier,
        &runtime_assets,
        NetworkIdMode::Sequential,
        &Neighbourhood::empty(),
        &opaque,
    );
    assert!(leaf_mesh.connectivity().is_all_connected());
    assert!(
        !opaque_mesh
            .connectivity()
            .is_connected(::meshing::Face::NegativeX, ::meshing::Face::PositiveX)
    );

    let mut stream = WorldStream::new_with_assets(
        WorldBootstrap {
            local_player_unique_id: 1,
            dimension: 0,
            local_player_runtime_id: 1,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: 0,
            block_network_ids_are_hashes: false,
        },
        runtime_assets,
        [0.0; 3],
        None,
    );
    let left = SubChunkKey::new(0, -1, 0, 0);
    let middle = SubChunkKey::new(0, 0, 0, 0);
    let right = SubChunkKey::new(0, 1, 0, 0);
    let beyond_shell = SubChunkKey::new(0, 2, 0, 0);
    stream.set_connectivity(left, Some(::meshing::FaceConnectivity::all()));
    stream.set_connectivity(right, Some(::meshing::FaceConnectivity::all()));
    stream.set_connectivity(beyond_shell, Some(::meshing::FaceConnectivity::all()));
    stream.set_connectivity(middle, Some(leaf_mesh.connectivity()));

    let through_leaf = stream.cave_visible_sub_chunks(left);
    assert!(through_leaf.contains(&middle));
    assert!(through_leaf.contains(&right));
    assert!(through_leaf.contains(&beyond_shell));

    stream.set_connectivity(middle, Some(opaque_mesh.connectivity()));
    let stopped_by_opaque = stream.cave_visible_sub_chunks(left);
    assert!(stopped_by_opaque.contains(&middle));
    assert!(stopped_by_opaque.contains(&right));
    assert!(!stopped_by_opaque.contains(&beyond_shell));
}

#[test]
fn inline_zero_storage_is_a_graph_node_until_column_eviction() {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    let chunk = ChunkKey::new(0, 2, -3);
    let key = SubChunkKey::from_chunk(chunk, -4);
    let payload = [9, 0, (-4_i8) as u8];
    let decoded = DecodedLevelChunk::decode(-4, 1, &payload, &RAW_IDS);
    stream.apply_prepared(super::PreparedWorldEvent::InlineLevelChunk {
        event: LevelChunkEvent {
            dimension: 0,
            x: chunk.x,
            z: chunk.z,
            mode: LevelChunkMode::Inline { count: 1 },
            payload: payload.to_vec(),
        },
        decoded,
        light_neutral: Vec::new(),
        duration: std::time::Duration::ZERO,
    });

    assert!(stream.authority.terrain().sub_chunk(key).is_none());
    assert!(stream.residency.resident.contains(&key));
    assert!(stream.residency.known_air.contains(&key));
    assert!(stream.lighting.sections.block_generation(key).is_some());
    assert!(stream.lighting.jobs.pending.contains_key(&key));
    assert_eq!(
        stream.lighting.store.kind(key),
        world::LightSubChunkKind::KnownAir
    );
    assert_eq!(
        stream.connectivity(key),
        Some(::meshing::FaceConnectivity::all())
    );

    stream.evict_column(chunk);
    assert!(!stream.residency.resident.contains(&key));
    assert!(!stream.residency.known_air.contains(&key));
    assert_eq!(stream.connectivity(key), None);
}

#[test]
fn explicit_all_air_result_is_counted_as_a_resident_graph_node() {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 1,
        local_player_runtime_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    let key = SubChunkKey::new(1, -8, 3, 12);
    stream
        .requests
        .requested
        .insert(key.chunk(), BTreeMap::from([(key.y, Default::default())]));
    stream.apply_prepared(super::PreparedWorldEvent::SubChunks {
        dimension: key.dimension,
        entries: vec![super::PreparedSubChunk {
            diagnostics: None,
            position: [key.x, key.y, key.z],
            result: super::PreparedSubChunkResult::AllAir,
        }],
        duration: std::time::Duration::ZERO,
    });

    assert!(stream.residency.resident.contains(&key));
    assert!(stream.residency.known_air.contains(&key));
    assert_eq!(
        stream.connectivity(key),
        Some(::meshing::FaceConnectivity::all())
    );
    assert_eq!(stream.stats().resident_sub_chunks, 1);
}

#[test]
fn connectivity_generation_changes_only_when_the_graph_changes() {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    let key = SubChunkKey::new(0, 2, -1, 4);

    assert_eq!(stream.connectivity_generation(), 0);
    stream.record_known_air(key);
    let inserted = stream.connectivity_generation();
    assert_ne!(inserted, 0);

    stream.record_known_air(key);
    assert_eq!(stream.connectivity_generation(), inserted);

    stream.evict_column(key.chunk());
    assert_ne!(stream.connectivity_generation(), inserted);
}

/// A stream retaining `radius` whose row of columns `0..=last` holds one air section each.
fn air_row(radius: i32, full_detail: Option<i32>, last: i32) -> WorldStream {
    let mut stream = light_scheduler::lit_stream(0);
    stream
        .submit(1, WorldEvent::ChunkRadiusUpdated(radius))
        .unwrap();
    stream.set_full_detail_radius(full_detail);
    for x in 0..=last {
        stream.record_known_air(SubChunkKey::new(0, x, 0, 0));
    }
    stream
}

/// Loaded X coordinates of [`air_row`] the cave graph covers.
fn connected_row(stream: &WorldStream) -> Vec<i32> {
    (0..=64)
        .filter(|x| stream.has_sub_chunk_connectivity(SubChunkKey::new(0, *x, 0, 0)))
        .collect()
}

/// Air drawn only by far terrain must neither grow the cave graph nor restart its searches.
#[test]
fn far_air_neither_joins_nor_changes_the_cave_graph() {
    for radius in [32, 128] {
        let mut stream = air_row(radius, Some(4), 5);
        let (generation, cells) = (
            stream.connectivity_generation(),
            stream.residency.connectivity.cell_count(),
        );
        for x in 6..=30 {
            stream.record_known_air(SubChunkKey::new(0, x, 0, 0));
            stream.mark_dirty_exact(SubChunkKey::new(0, x, 0, 0), Instant::now());
        }
        stream.dispatch_mesh_jobs_with_limits([0.0; 3], 0, 64);
        let removed: BTreeSet<_> = stream
            .take_mesh_changes()
            .iter()
            .map(|change| change.key().x)
            .collect();
        assert_eq!(removed, BTreeSet::from_iter(6..=30), "far air publishes");
        stream.evict_column(ChunkKey::new(0, 30, 0));
        assert_eq!(stream.connectivity_generation(), generation);
        assert_eq!(stream.residency.connectivity.len(), 6);
        assert_eq!(connected_row(&stream), [0, 1, 2, 3, 4, 5]);
        let unlimited = air_row(128, None, 30);
        assert!(cells < unlimited.residency.connectivity.cell_count());
        assert_eq!(connected_row(&unlimited), Vec::from_iter(0..=30));
    }
}

/// Settled air joins the graph with its column, before anything meshes, and leaves with it.
#[test]
fn air_connectivity_follows_full_detail() {
    let mut stream = air_row(64, Some(4), 40);
    stream.retention.local_player_chunk = Some(ChunkKey::new(0, 20, 0));
    stream.reevaluate_full_detail();
    assert_eq!(connected_row(&stream), Vec::from_iter(15..=25));

    // Hysteresis keeps two trailing columns; the leading ones join at once.
    stream.retention.local_player_chunk = Some(ChunkKey::new(0, 22, 0));
    stream.reevaluate_full_detail();
    assert_eq!(connected_row(&stream), Vec::from_iter(15..=27));
    stream.retention.local_player_chunk = Some(ChunkKey::new(0, 23, 0));
    stream.reevaluate_full_detail();
    assert_eq!(connected_row(&stream), Vec::from_iter(16..=28));

    stream.set_full_detail_radius(None);
    assert_eq!(connected_row(&stream), Vec::from_iter(0..=40));
    // A new limit keeps drawn columns out to the hysteresis band.
    stream.set_full_detail_radius(Some(4));
    assert_eq!(connected_row(&stream), Vec::from_iter(16..=30));
}

/// A third-person camera beside the player's chunk looks down a canyon walled off inside its own
/// columns. The cliff past the wall's end is near terrain seen only through the air column just
/// outside the disc.
#[test]
fn a_cliff_at_the_edge_stays_visible_from_beside_the_player() {
    let mut stream = light_scheduler::lit_stream(0);
    stream
        .submit(1, WorldEvent::ChunkRadiusUpdated(64))
        .unwrap();
    stream.set_full_detail_radius(Some(4));
    let cliff = SubChunkKey::new(0, 4, 0, 0);
    let beside = SubChunkKey::new(0, 4, 0, 1);
    assert!(stream.wants_mesh(cliff.chunk()) && !stream.wants_mesh(beside.chunk()));
    // Open along X only: the canyon's wall keeps it off its Z faces.
    let (west, east) = (::meshing::Face::NegativeX, ::meshing::Face::PositiveX);
    let canyon = [(west, west), (west, east), (east, west), (east, east)]
        .into_iter()
        .fold(0, |bits, (from, to)| {
            bits | 1 << (from as u64 * 6 + to as u64)
        });
    for x in 0..4 {
        stream.set_connectivity(
            SubChunkKey::new(0, x, 0, 1),
            Some(::meshing::FaceConnectivity::from_bits(canyon)),
        );
    }
    stream.record_known_air(beside);
    stream.set_connectivity(cliff, Some(::meshing::FaceConnectivity::none()));

    let visible = stream.cave_visible_sub_chunks(SubChunkKey::new(0, 0, 0, 1));
    assert!(visible.contains(&cliff));
}

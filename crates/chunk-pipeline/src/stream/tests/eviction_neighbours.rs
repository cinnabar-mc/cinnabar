use super::*;

const SOLID_Y: i32 = 0;
const SETTLED_AIR_Y: i32 = 1;
const UNSETTLED_AIR_Y: i32 = 2;

/// A settled radius-2 view whose columns each hold a lit solid section, an air section whose
/// empty mesh is acknowledged, and an air section whose empty mesh never published.
fn settled_view() -> WorldStream {
    let mut stream = light_scheduler::lit_stream(0);
    stream.submit(1, WorldEvent::ChunkRadiusUpdated(2)).unwrap();
    let reach = 2 + world::CHUNK_VIEW_SLACK;
    let now = Instant::now();
    for x in -reach..=reach {
        for z in -reach..=reach {
            if !chunk_in_view(2, [x, z], [0, 0]) {
                continue;
            }
            stream
                .residency
                .loaded_columns
                .insert(ChunkKey::new(0, x, z));
            stream
                .authority
                .commit_sub_chunk(
                    SubChunkKey::new(0, x, SOLID_Y, z),
                    uniform_sub_chunk(if (x + 2 * z).rem_euclid(3) == 0 { 1 } else { 3 }),
                )
                .unwrap();
            for y in [SOLID_Y, SETTLED_AIR_Y, UNSETTLED_AIR_Y] {
                let light = (x + z).rem_euclid(15) as u8;
                let key = SubChunkKey::new(0, x, y, z);
                light_scheduler::install_current_light(&mut stream, key, light, 0, false);
            }
            stream.mark_dirty_exact(SubChunkKey::new(0, x, SETTLED_AIR_Y, z), now);
        }
    }
    stream.dispatch_mesh_jobs_with_limits([0.0; 3], 0, stream.residency.resident.len());
    for change in stream.take_mesh_changes() {
        let WorldMeshChange::Remove {
            key,
            generation,
            dirty_since,
            ..
        } = change
        else {
            panic!("only air was dispatched");
        };
        stream.acknowledge_mesh_upload(key, generation, dirty_since, dirty_since);
        assert!(stream.has_settled_air_publication(key));
    }
    assert!(stream.mesh.mesh_jobs.pending.is_empty() && stream.lighting.jobs.pending.is_empty());
    stream
}

/// Every pair of resident sections close enough that retiring the first can stale the second,
/// with whether it would change the second's light.
fn dependents(stream: &WorldStream) -> Vec<(SubChunkKey, SubChunkKey, bool)> {
    stream
        .residency
        .resident
        .iter()
        .flat_map(|&source| {
            source
                .mesh_neighbourhood_dependents()
                .filter(|key| stream.residency.resident.contains(key))
                .map(move |key| {
                    let faces = source.mesh_dependents().any(|dependent| dependent == key);
                    let relights = faces && stream.removal_can_change_light(source, key);
                    (source, key, relights)
                })
        })
        .collect()
}

/// Asserts that every survivor which sampled a retired section is queued, and settled air is not.
fn assert_survivors_marked(
    stream: &WorldStream,
    dependents: &[(SubChunkKey, SubChunkKey, bool)],
    context: &str,
) {
    for &(source, key, relights) in dependents {
        if stream.residency.resident.contains(&source) || !stream.residency.resident.contains(&key)
        {
            continue;
        }
        assert_eq!(
            stream.mesh.mesh_jobs.pending.contains_key(&key),
            key.y != SETTLED_AIR_Y,
            "{context}: mesh of {key:?} beside {source:?}"
        );
        assert!(
            !relights || stream.lighting.jobs.pending.contains_key(&key),
            "{context}: light of {key:?} beside {source:?}"
        );
    }
}

/// Runs one retention item, as a service whose allocation is already spent would.
pub(super) fn retire_one_item(stream: &mut WorldStream) {
    stream.budget.poll_deadline = Some(Instant::now());
    stream.budget.maintenance_guarantee = true;
    stream.apply_due_chunk_retention();
}

/// Finishes the pending retention pass without a deadline.
fn finish_retention(stream: &mut WorldStream) {
    stream.budget.poll_deadline = Some(Instant::now() + Duration::from_secs(3600));
    stream.apply_due_chunk_retention();
    assert!(!stream.retention.retention_due && stream.retention.unmarked_neighbours.is_empty());
}

fn block_position(column: [i32; 2]) -> [f32; 3] {
    let block = |chunk: i32| chunk as f32 * 16.0 + 0.5;
    [block(column[0]), 0.0, block(column[1])]
}

/// A crossing revises each retired section and each section left beside one exactly once.
#[test]
fn crossing_marks_each_affected_section_once() {
    for center in [[1, 0], [0, -1], [2, 1]] {
        let mut stream = settled_view();
        let dependents = dependents(&stream);
        let before = stream.mesh.revisions.next_revision;
        assert!(stream.retain_local(block_position(center)));
        assert!(!stream.retention.retention_due);
        assert_survivors_marked(&stream, &dependents, "whole pass");
        let affected = dependents
            .iter()
            .filter(|(source, key, _)| {
                !stream.residency.resident.contains(source) && key.y != SETTLED_AIR_Y
            })
            .map(|(_, key, _)| *key)
            .collect::<BTreeSet<_>>();
        assert!(
            affected
                .iter()
                .any(|key| stream.residency.resident.contains(key))
        );
        assert_eq!(
            stream.mesh.revisions.next_revision - before,
            affected.len() as u64,
            "crossing to {center:?}"
        );
    }
}

/// Air whose removal awaits its acknowledgement does not queue another for a second eviction.
#[test]
fn a_second_eviction_leaves_an_unacknowledged_air_removal_alone() {
    let mut stream = settled_view();
    let air = SubChunkKey::new(0, 0, UNSETTLED_AIR_Y, 0);
    stream.evict_column(ChunkKey::new(0, -1, 0));
    assert!(stream.mesh.mesh_jobs.pending.contains_key(&air));
    stream.dispatch_mesh_jobs_with_limits([0.0; 3], 0, stream.mesh.mesh_jobs.pending.len());
    let (generation, dirty_since) = stream
        .take_mesh_changes()
        .into_iter()
        .find_map(|change| match change {
            WorldMeshChange::Remove {
                key,
                generation,
                dirty_since,
                ..
            } if key == air => Some((generation, dirty_since)),
            _ => None,
        })
        .expect("the first eviction published the air");

    stream.evict_column(ChunkKey::new(0, 0, -1));
    assert!(!stream.mesh.mesh_jobs.pending.contains_key(&air));
    stream.acknowledge_mesh_upload(air, generation, dirty_since, dirty_since);
    assert!(stream.has_settled_air_publication(air));
}

/// Wherever a pass is interrupted, a player who turns back keeps no column beside a retired one
/// with the mesh or light it had before.
#[test]
fn turning_back_mid_pass_leaves_no_stale_neighbour() {
    for outbound in [[1, 0], [3, 2], [-2, 1], [20, 0]] {
        for back in [[0, 0], [0, 1], [-1, -1]] {
            let mut kept_unvisited = false;
            for items in 1.. {
                let mut stream = settled_view();
                let dependents = dependents(&stream);
                stream.budget.between_frames_service = true;
                assert!(stream.retain_local(block_position(outbound)));
                for _ in 0..items {
                    retire_one_item(&mut stream);
                }
                if !stream.retention.retention_due {
                    break;
                }
                let unmarked = stream.retention.unmarked_neighbours.clone();
                stream.retain_local(block_position(back));
                finish_retention(&mut stream);
                kept_unvisited |= unmarked
                    .iter()
                    .any(|column| stream.residency.resident.column(*column).next().is_some());
                assert_survivors_marked(
                    &stream,
                    &dependents,
                    &format!("{outbound:?} -> {back:?} after {items} items"),
                );
            }
            assert!(
                kept_unvisited,
                "{outbound:?} -> {back:?} never reversed a pending retirement"
            );
        }
    }
}

/// The server's scope can come to cover a column between two items of one pass. The pass then
/// keeps it, and marks it before finishing.
#[test]
fn a_column_the_server_republishes_mid_pass_is_marked() {
    let mut stream = settled_view();
    let dependents = dependents(&stream);
    stream.budget.between_frames_service = true;
    assert!(stream.retain_local(block_position([20, 0])));
    let republished = |column: &ChunkKey| column.x.abs().max(column.z.abs()) <= 2;
    while !stream.retention.unmarked_neighbours.iter().any(republished) {
        retire_one_item(&mut stream);
        assert!(stream.retention.retention_due);
    }
    let unmarked = stream.retention.unmarked_neighbours.clone();
    stream.publisher.center = Some([0, 0, 0]);
    stream.publisher.radius_chunks = Some(2);
    finish_retention(&mut stream);
    assert!(
        unmarked
            .iter()
            .any(|column| stream.residency.resident.column(*column).next().is_some())
    );
    assert_survivors_marked(&stream, &dependents, "republished");
}

/// Kept columns are marked over several polls. A teleport, an unload or a scope update that lands
/// in between loses none of them, and the scope update commits only after the last.
#[test]
fn interrupting_the_marking_of_kept_neighbours_loses_none() {
    const FAR: [i32; 3] = [16_000, 0, 16_000];
    type Interruption = fn(&mut WorldStream);
    let interruptions: [(&str, Interruption); 3] = [
        ("teleport", |stream| {
            let destination = block_position([-1, 1]);
            stream.provisionally_rebase_for_local_teleport(destination);
            assert_ne!(stream.publisher.center, Some(FAR));
            assert!(stream.retain_local(destination));
        }),
        ("unload", |stream| {
            let unloaded = *stream.retention.unmarked_neighbours.last().unwrap();
            stream.evict_column(unloaded);
            assert!(!stream.retention.unmarked_neighbours.contains(&unloaded));
        }),
        ("scope update", |stream| {
            let update = PublisherUpdateEvent {
                center: [0; 3],
                radius_blocks: 32,
            };
            stream
                .submit(2, WorldEvent::PublisherUpdate(update))
                .unwrap();
            while stream.retention.retention_due {
                assert_eq!(stream.publisher.center, Some(FAR));
                stream.budget.poll_deadline = Some(Instant::now());
                stream.budget.maintenance_guarantee = true;
                stream.apply_ready();
            }
            assert_eq!(stream.publisher.center, Some([0; 3]));
        }),
    ];
    for (name, interrupt) in interruptions {
        let mut stream = settled_view();
        let dependents = dependents(&stream);
        stream.budget.between_frames_service = true;
        stream.publisher.center = Some(FAR);
        stream.publisher.radius_chunks = Some(1);
        assert!(stream.retain_local(block_position([20, 0])));
        while stream.retention.unmarked_neighbours.len() < 4 {
            retire_one_item(&mut stream);
            assert!(stream.retention.retention_due);
        }
        let deferred = stream.retention.unmarked_neighbours.len();
        assert!(stream.retain_local(block_position([0, 0])));
        while stream.retention.unmarked_neighbours.len() == deferred {
            retire_one_item(&mut stream);
            assert!(stream.retention.retention_due);
        }
        let unmarked = stream.retention.unmarked_neighbours.clone();
        assert_eq!(unmarked.len(), deferred - 1);

        interrupt(&mut stream);
        finish_retention(&mut stream);
        assert!(
            unmarked.iter().any(|column| stream
                .residency
                .resident
                .column(*column)
                .next()
                .is_some()),
            "{name}"
        );
        assert_survivors_marked(&stream, &dependents, name);
    }
}

/// A published rear row waits outside draw distance and refreshes if the player turns back.
#[test]
fn crossing_defers_only_published_geometry_beyond_draw_distance() {
    for reverse in [false, true] {
        let mut stream = settled_view();
        let edge = SubChunkKey::new(0, -3, SOLID_Y, 0);
        let now = Instant::now();
        let revision = stream.mark_dirty_exact(edge, now);
        stream.mesh.mesh_jobs.remove_pending(&edge);
        stream.acknowledge_mesh_upload(edge, revision, now, now);
        assert!(stream.retain_local(block_position([1, 0])));
        assert!(stream.residency.resident.contains(&edge));
        assert!(!stream.mesh.mesh_jobs.pending.contains_key(&edge));
        stream.mark_changed_light_mesh_dependents(edge, [true; 6], now, false);
        assert!(!stream.mesh.mesh_jobs.pending.contains_key(&edge));
        assert!(stream.retain_local(block_position([if reverse { 0 } else { 2 }, 0])));
        assert_eq!(stream.residency.resident.contains(&edge), reverse);
        assert!(stream.mesh.mesh_jobs.pending.contains_key(&edge));
        assert_eq!(stream.mesh_requires_geometry(edge), reverse);
        assert!(!stream.retention.edge_meshes.contains_key(&edge.chunk()));
    }
}

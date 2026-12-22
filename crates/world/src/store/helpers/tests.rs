use super::*;

/// Direct expansion lists exactly the keys, in the order, of sorting every source's dependents.
#[test]
fn column_dependents_match_sorted_expansion_of_each_source() {
    let sections = [i32::MIN, i32::MIN + 1, -4, -3, -1, 0, 2, i32::MAX];
    let pick = |mask: usize| {
        sections
            .into_iter()
            .enumerate()
            .filter(|(bit, _)| mask & (1 << bit) != 0)
            .map(|(_, y)| y)
            .collect::<BTreeSet<_>>()
    };
    let columns = [
        ChunkKey::new(0, 3, -7),
        ChunkKey::new(1, i32::MIN, i32::MAX),
        ChunkKey::new(-2, i32::MAX, i32::MIN),
    ];
    for column in columns {
        for changed_mask in 0..1 << sections.len() {
            for biome_mask in (0..1 << sections.len()).step_by(5) {
                let (changed, biome_changed) = (pick(changed_mask), pick(biome_mask));
                let keys = |ys: &BTreeSet<i32>| {
                    ys.iter()
                        .map(|&y| SubChunkKey::from_chunk(column, y))
                        .collect::<Vec<_>>()
                };
                let expected = keys(&changed)
                    .into_iter()
                    .flat_map(SubChunkKey::mesh_dependents)
                    .chain(
                        keys(&biome_changed)
                            .into_iter()
                            .flat_map(SubChunkKey::biome_mesh_dependents),
                    )
                    .collect::<BTreeSet<_>>();
                assert!(
                    column_mesh_dependents(column, &changed, &biome_changed)
                        .into_iter()
                        .eq(expected),
                    "{column:?} changed={changed:?} biome_changed={biome_changed:?}"
                );
            }
        }
    }
}

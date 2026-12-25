use super::*;

pub(super) fn ensure_chunk_block_entity_bytes(bytes: usize) -> Result<(), BlockEntityError> {
    if bytes > MAX_BLOCK_ENTITY_BYTES_PER_CHUNK {
        Err(BlockEntityError::ChunkEntityBytesTooLarge {
            len: bytes,
            max: MAX_BLOCK_ENTITY_BYTES_PER_CHUNK,
        })
    } else {
        Ok(())
    }
}

pub(super) fn reuse_equal_biome_arcs(
    replacement: &mut DecodedBiomeColumn,
    previous: Option<&DecodedBiomeColumn>,
) {
    let Some(previous) = previous else {
        return;
    };
    for (offset, storage) in replacement.storages.iter_mut().enumerate() {
        let Some(y) = replacement
            .base_sub_chunk_y
            .checked_add(i32::try_from(offset).expect("biome columns are bounded"))
        else {
            continue;
        };
        let Some(previous) = previous.storage(y) else {
            continue;
        };
        if previous.as_ref() == storage.as_ref() {
            *storage = previous;
        }
    }
}

pub(super) fn changed_biome_ys(
    previous: Option<&DecodedBiomeColumn>,
    replacement: Option<&DecodedBiomeColumn>,
) -> BTreeSet<i32> {
    let ys = |column: &DecodedBiomeColumn| {
        let base = column.base_sub_chunk_y();
        let len = column.len();
        (0..len).filter_map(move |offset| base.checked_add(i32::try_from(offset).ok()?))
    };
    previous
        .into_iter()
        .flat_map(ys)
        .chain(replacement.into_iter().flat_map(ys))
        .filter(|&y| {
            let before = previous.and_then(|column| column.storage(y));
            let after = replacement.and_then(|column| column.storage(y));
            match (before, after) {
                (Some(before), Some(after)) => !Arc::ptr_eq(&before, &after),
                (None, None) => false,
                _ => true,
            }
        })
        .collect()
}

/// Every mesh that samples a changed section of one column, in key order: the face neighbours
/// of `changed` sections and the whole neighbourhood of `biome_changed` ones. Sources sharing a
/// column let each key be visited once, so nothing is sorted or deduplicated.
pub(super) fn column_mesh_dependents(
    column: ChunkKey,
    changed: &BTreeSet<i32>,
    biome_changed: &BTreeSet<i32>,
) -> Vec<SubChunkKey> {
    let vertical = |y: i32| {
        [y.checked_sub(1), Some(y), y.checked_add(1)]
            .into_iter()
            .flatten()
    };
    let near = |ys: &BTreeSet<i32>, y| vertical(y).any(|y| ys.contains(&y));
    let rows = changed
        .union(biome_changed)
        .flat_map(|&y| vertical(y))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(|y| (y, changed.contains(&y), near(biome_changed, y)))
        .collect::<Vec<_>>();
    let mut dependents = Vec::with_capacity(rows.len() * 9);
    for (dx, x) in (-1..=1).filter_map(|dx| Some((dx, column.x.checked_add(dx)?))) {
        for &(y, faces, neighbourhood) in &rows {
            for (dz, z) in (-1..=1).filter_map(|dz| Some((dz, column.z.checked_add(dz)?))) {
                let own_column = dx == 0 && dz == 0;
                if own_column || neighbourhood || (faces && (dx == 0 || dz == 0)) {
                    dependents.push(SubChunkKey::new(column.dimension, x, y, z));
                }
            }
        }
    }
    dependents
}

#[cfg(test)]
mod tests;

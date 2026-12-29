use super::{grid::GraphChange, *};

/// A superset left by removals or lost connections is replaced by a full traversal once it has
/// served this many updates, so exact visibility returns within a bounded number of frames.
pub(super) const SUPERSET_UPDATE_LIMIT: u32 = 16;

/// Exits one update may explore on the caller, as grid cells per exit: a small part of what
/// copying the grid costs. Larger searches run on the worker and never truncate visibility.
pub(super) const CELLS_PER_INLINE_EXIT: usize = 8;

/// Extends `visible` for graph changes, or fills `replacement` and returns true for a full
/// rebuild. Additions and gained connections extend the retained traversal exactly. Removals
/// and lost connections can only shrink what is reachable, so `visible` stays a superset of the
/// exact result until a rebuild at most [`SUPERSET_UPDATE_LIMIT`] updates later, or at the next
/// camera section change, whichever comes first.
#[cfg(test)]
pub(crate) fn update_visible(
    camera: SubChunkKey,
    grid: &ConnectivityGrid,
    scratch: &mut CaveVisibilityScratch,
    visible: &mut CaveVisibleSet,
    replacement: &mut CaveVisibleSet,
) -> bool {
    if update_incrementally(camera, grid, scratch, visible, false) == RetainedUpdate::Updated {
        return false;
    }
    let attempted = scratch.work;
    fill_visible(camera, grid, scratch, replacement);
    scratch.work.explored_exits += attempted.explored_exits;
    scratch.work.proof_exits = attempted.proof_exits;
    scratch.work.additions = attempted.additions;
    true
}

/// Whether a retained traversal still proves its visibility after applying current changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RetainedUpdate {
    Updated,
    /// Visibility remains a safe superset, but a full search is due to make it exact again.
    Rebuild,
    /// No current hiding proof remains, so a full search must replace it before publication.
    Invalid,
}

/// Applies cheap changes without a full search, publishing them into `visible` unless the
/// proof is `Invalid`, which leaves `visible` untouched.
pub(super) fn update_incrementally(
    camera: SubChunkKey,
    grid: &ConnectivityGrid,
    scratch: &mut CaveVisibilityScratch,
    visible: &mut CaveVisibleSet,
    allow_camera_superset: bool,
) -> RetainedUpdate {
    scratch.added_visible.clear();
    scratch.removed_visible.clear();
    scratch.work = CaveVisibilityWork::default();
    let checkpoint = grid.checkpoint();
    let moved = scratch.camera != Some(camera);
    if scratch.unproven
        || scratch.outward_only != scratch.built_outward_only
        || (scratch.outward_only && moved && !allow_camera_superset)
        || scratch.checkpoint.0 != checkpoint.0
        || scratch.checkpoint.1 != checkpoint.1
        || !grid.retains_changes(scratch.checkpoint.2)
        || scratch.camera_present != grid.contains_key(&camera)
    {
        return RetainedUpdate::Invalid;
    }
    let previously_reached = scratch.touched.len();
    // Removals and promotions first bring every slot's state up to its current occupant, so
    // openings then seed against the current layout whatever order the changes came in.
    for change in grid.changes_since(scratch.checkpoint.2) {
        match *change {
            GraphChange::Opened(_) => {}
            GraphChange::Narrowed(_) => scratch.mark_superset(),
            GraphChange::Removed(key, cell) => {
                scratch.forget(grid, key, cell);
                scratch.mark_superset();
            }
            GraphChange::Promoted(key, cell) => scratch.promote(grid, key, cell),
        }
    }
    let outward_move = scratch.outward_only && moved && scratch.camera_present;
    if outward_move {
        let previous = scratch.camera.replace(camera).expect("retained camera");
        seed_outward_move(previous, camera, grid, scratch);
    }
    for change in grid.changes_since(scratch.checkpoint.2) {
        let GraphChange::Opened(key) = *change else {
            continue;
        };
        scratch.work.additions += 1;
        if scratch.camera_present {
            seed_opened(key, grid, scratch);
        } else {
            scratch.added_visible.push(key);
        }
    }
    let limit = if allow_camera_superset {
        grid.cell_count() / CELLS_PER_INLINE_EXIT
    } else {
        usize::MAX
    };
    if !propagate(grid, scratch, limit) {
        return RetainedUpdate::Invalid;
    }
    let rebuild = if moved && scratch.camera_present && !outward_move {
        match camera::covered_seeds(camera, grid, scratch) {
            Some(seeds) => {
                scratch.superset_updates.is_some()
                    || !camera::same_region(camera, seeds, grid, scratch)
            }
            None if !allow_camera_superset => return RetainedUpdate::Invalid,
            // Adding what the camera's own exits reach covers the new region without showing
            // every loaded section until the worker replies.
            None => {
                if let Some((node, bits)) = scratch.node(grid, camera) {
                    let cells = grid.cell_count() as u32;
                    scratch.reach(cells, camera, node, touched_faces(bits));
                }
                if !propagate(grid, scratch, limit) {
                    return RetainedUpdate::Invalid;
                }
                true
            }
        }
    } else {
        outward_move
    };
    if rebuild {
        if !allow_camera_superset {
            return RetainedUpdate::Invalid;
        }
        // A discarded reply must immediately schedule a search at the latest origin.
        scratch.superset_updates = Some(SUPERSET_UPDATE_LIMIT);
    }
    scratch.superset_updates = scratch
        .superset_updates
        .map(|updates| updates.saturating_add(1));
    scratch.camera = Some(camera);
    // Defer publication until the proof succeeds so a fallback retains the old output for diffing.
    scratch.added_visible.retain(|key| visible.insert(*key));
    // Only newly reached nodes need their shell published. Shell nodes never seed traversal.
    for index in previously_reached..scratch.touched.len() {
        let (key, _) = scratch.describe(grid, scratch.touched[index]);
        insert_visible(key, scratch, visible);
        if scratch.built_outward_only {
            continue;
        }
        for face in Face::ALL {
            if let Some(neighbour) = adjacent(key, face)
                && grid.contains_key(&neighbour)
            {
                insert_visible(neighbour, scratch, visible);
            }
        }
    }
    if scratch.built_outward_only && scratch.camera_present {
        refresh_neighbours(camera, grid, scratch, visible);
    }
    scratch.checkpoint = checkpoint;
    if scratch
        .superset_updates
        .is_some_and(|updates| updates >= SUPERSET_UPDATE_LIMIT)
    {
        RetainedUpdate::Rebuild
    } else {
        RetainedUpdate::Updated
    }
}

/// Follows a camera move or a changed graph with the sections shown for being next to the camera.
/// Every section a search from here could reach is already marked reached, so hiding is safe.
fn refresh_neighbours(
    camera: SubChunkKey,
    grid: &ConnectivityGrid,
    scratch: &mut CaveVisibilityScratch,
    visible: &mut CaveVisibleSet,
) {
    let mut removed = std::mem::take(&mut scratch.removed_visible);
    visible.retire_neighbours(
        |key| beside(camera, key),
        |key| reached_state(key, grid, scratch) & REACHED != 0,
        &mut removed,
    );
    scratch.removed_visible = removed;
    for key in loaded_neighbours(camera, grid) {
        if visible.insert_neighbour(key) {
            scratch.added_visible.push(key);
        }
    }
}

/// While all loaded cells are visible, only new cells can need a visibility change.
pub(super) fn extend_unproven(
    grid: &ConnectivityGrid,
    scratch: &mut CaveVisibilityScratch,
    visible: &mut CaveVisibleSet,
) -> bool {
    let checkpoint = grid.checkpoint();
    let (identity, epoch, offset) = scratch.checkpoint;
    if (identity, epoch) != (checkpoint.0, checkpoint.1) || !grid.retains_changes(offset) {
        return false;
    }
    scratch.added_visible.clear();
    scratch.removed_visible.clear();
    for change in grid.changes_since(offset) {
        if let GraphChange::Opened(key) = *change {
            scratch.work.additions += 1;
            insert_visible(key, scratch, visible);
        }
    }
    scratch.checkpoint = checkpoint;
    true
}

/// Moving an outward origin permits new exits only on the crossed coordinate planes.
/// Retain old exits as a superset and replay the new planes against their reached neighbours.
fn seed_outward_move(
    previous: SubChunkKey,
    camera: SubChunkKey,
    grid: &ConnectivityGrid,
    scratch: &mut CaveVisibilityScratch,
) {
    let crossed = |at: i32, old: i32, new: i32| (at > old && at <= new) || (at < old && at >= new);
    seed_opened(camera, grid, scratch);
    if grid.visit_crossed_plane(previous, camera, scratch.touched.len(), |key| {
        if key != camera && reached_state(key, grid, scratch) & REACHED != 0 {
            seed_opened(key, grid, scratch);
        }
    }) {
        return;
    }
    for index in 0..scratch.touched.len() {
        let (key, _) = scratch.describe(grid, scratch.touched[index]);
        if key != camera
            && (crossed(key.x, previous.x, camera.x)
                || crossed(key.y, previous.y, camera.y)
                || crossed(key.z, previous.z, camera.z))
        {
            seed_opened(key, grid, scratch);
        }
    }
}

/// Replays only the exits that could not cross into this node before it joined the graph or
/// gained connections: those entering from reached neighbours, and the camera's own.
fn seed_opened(key: SubChunkKey, grid: &ConnectivityGrid, scratch: &mut CaveVisibilityScratch) {
    let Some((node, bits)) = scratch.node(grid, key) else {
        return;
    };
    let cells = grid.cell_count() as u32;
    if scratch.camera == Some(key) {
        scratch.reach(cells, key, node, touched_faces(bits));
    }
    for face in Face::ALL {
        let Some(neighbour) = adjacent(key, face) else {
            continue;
        };
        let state = reached_state(neighbour, grid, scratch);
        if state & REACHED != 0 && !scratch.built_outward_only {
            // Next to a reached node: part of its shell.
            scratch.added_visible.push(key);
        }
        if state & (1 << opposite(face) as u8) != 0 {
            let exits = (bits >> (face as u64 * 6)) & FACE_MASK & scratch.allowed_exits(key);
            scratch.reach(cells, key, node, exits);
        }
    }
}

/// Reads retained traversal state without assigning IDs to unrelated overflow nodes.
pub(super) fn reached_state(
    key: SubChunkKey,
    grid: &ConnectivityGrid,
    scratch: &CaveVisibilityScratch,
) -> u8 {
    match grid.slot(key) {
        Slot::Cell(node, _) => scratch.visited[node as usize],
        Slot::Overflow(_) => scratch.overflow_ids.get(&key).map_or(0, |node| {
            scratch.overflow_visited[*node as usize - grid.cell_count()]
        }),
        Slot::Missing => 0,
    }
}

/// Records each newly visible key once for publication to rendered entities.
fn insert_visible(
    key: SubChunkKey,
    scratch: &mut CaveVisibilityScratch,
    visible: &mut CaveVisibleSet,
) {
    if visible.insert(key) {
        scratch.added_visible.push(key);
    }
}

mod camera;
mod grid;
mod incremental;
mod rebuild;
mod visible_set;

use std::collections::HashSet;

use hashbrown::HashMap;

use meshing::Face;
use world::SubChunkKey;

pub(crate) use grid::ConnectivityGrid;
#[cfg(test)]
pub(crate) use incremental::update_visible;
pub use rebuild::{CaveRebuildStats, CaveVisibilityRebuild};
pub use visible_set::CaveVisibleSet;

use grid::Slot;

const FACE_MASK: u64 = 0x3f;
/// Per-node state: bits 0..6 are exits already explored, this bit marks the node reached.
const REACHED: u8 = 1 << 6;

/// Exits of the node at `key` that lead away from, or level with, the `camera` node on
/// every axis: Sodium's occlusion graph walk never steps back toward the camera's section.
fn outward_exits(key: SubChunkKey, camera: SubChunkKey) -> u64 {
    let mut mask = 0;
    for face in Face::ALL {
        let outward = match face {
            Face::NegativeX => key.x <= camera.x,
            Face::PositiveX => key.x >= camera.x,
            Face::NegativeY => key.y <= camera.y,
            Face::PositiveY => key.y >= camera.y,
            Face::NegativeZ => key.z <= camera.z,
            Face::PositiveZ => key.z >= camera.z,
        };
        if outward {
            mask |= 1 << face as u64;
        }
    }
    mask
}

/// Loaded sections in the 3×3×3 cube around `camera`. Sodium's rule shows them without exploring
/// them, so a wall or an unmeshed neighbour cannot leave a hole beside the camera.
fn loaded_neighbours(
    camera: SubChunkKey,
    grid: &ConnectivityGrid,
) -> impl Iterator<Item = SubChunkKey> + '_ {
    let around = |at: i32| (-1..=1).filter_map(move |step| at.checked_add(step));
    around(camera.x)
        .flat_map(move |x| {
            around(camera.y).flat_map(move |y| {
                around(camera.z).map(move |z| SubChunkKey::new(camera.dimension, x, y, z))
            })
        })
        .filter(move |key| grid.contains_key(key))
}

/// Whether `key` lies in the 3×3×3 cube around `camera`.
fn beside(camera: SubChunkKey, key: SubChunkKey) -> bool {
    key.dimension == camera.dimension
        && key.x.abs_diff(camera.x) <= 1
        && key.y.abs_diff(camera.y) <= 1
        && key.z.abs_diff(camera.z) <= 1
}

/// Conservative face-connectivity BFS used before Bevy's per-entity frustum culling.
#[must_use]
pub(crate) fn cave_visible_sub_chunks(
    camera: SubChunkKey,
    connectivity: &ConnectivityGrid,
) -> HashSet<SubChunkKey> {
    let mut visible = CaveVisibleSet::default();
    fill_visible(
        camera,
        connectivity,
        &mut CaveVisibilityScratch::default(),
        &mut visible,
    );
    visible.iter().collect()
}

/// Deterministic work performed by the latest cave visibility update.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CaveVisibilityWork {
    pub explored_exits: usize,
    pub proof_exits: usize,
    pub additions: usize,
    pub rebuilt: bool,
}

/// Reusable traversal state, retained while graph changes preserve existing paths.
#[derive(Default)]
pub struct CaveVisibilityScratch {
    visited: Vec<u8>,
    touched: Vec<u32>,
    stack: Vec<(SubChunkKey, u8)>, // Node and the exits it still has to explore.
    overflow_ids: HashMap<SubChunkKey, u32>,
    overflow_nodes: Vec<(SubChunkKey, u64)>,
    overflow_visited: Vec<u8>,
    camera: Option<SubChunkKey>,
    checkpoint: (u64, u64, usize),
    camera_present: bool,
    added_visible: Vec<SubChunkKey>,
    removed_visible: Vec<SubChunkKey>,
    work: CaveVisibilityWork,
    /// The rule requested for the next update; see [`CaveVisibilityScratch::set_outward_only`].
    outward_only: bool,
    /// The rule the retained traversal was built with.
    built_outward_only: bool,
    /// Updates since the traversal became a superset of the exact one, while it is one.
    superset_updates: Option<u32>,
    /// An incomplete traversal cannot be extended. Keep all loaded keys visible until replaced.
    unproven: bool,
    /// The revision of the sections last given to [`Self::keep_visible`].
    kept_revision: u64,
}

impl CaveVisibilityScratch {
    /// Work counters exclude unchanged frames skipped by the caller.
    pub fn work(&self) -> CaveVisibilityWork {
        self.work
    }

    /// Whether the latest visible set equals a full traversal of the current graph. Otherwise
    /// removals or lost connections left a superset, which later updates replace with the
    /// exact set within a bounded number of calls, so callers keep updating until it is exact.
    pub fn is_exact(&self) -> bool {
        self.superset_updates.is_none()
    }

    /// Keeps the retained reach, a superset once removals or lost connections shrink the graph.
    fn mark_superset(&mut self) {
        self.superset_updates.get_or_insert(0);
    }

    /// Clears a removed key's state so whichever key next takes its slot starts unreached.
    fn forget(&mut self, grid: &ConnectivityGrid, key: SubChunkKey, cell: Option<u32>) {
        match cell {
            Some(cell) => self.visited[cell as usize] = 0,
            None => {
                if let Some(id) = self.overflow_ids.remove(&key) {
                    self.overflow_visited[id as usize - grid.cell_count()] = 0;
                }
            }
        }
    }

    /// Moves an overflow key's state into the home cell it was promoted to.
    fn promote(&mut self, grid: &ConnectivityGrid, key: SubChunkKey, cell: u32) {
        let state = self.overflow_ids.remove(&key).map_or(0, |id| {
            std::mem::take(&mut self.overflow_visited[id as usize - grid.cell_count()])
        });
        self.visited[cell as usize] = state;
        if state != 0 {
            // A full rebuild clears only touched cells.
            self.touched.push(cell);
        }
    }

    /// Selects Sodium's rule, which shader-pack cameras use to draw what Java Iris draws:
    /// the traversal never steps back toward the camera's section on any axis, and only the
    /// sections it reaches and those next to the camera are visible. Otherwise every
    /// face-connected section is reached and one loaded neighbour shell around them stays
    /// visible, so models never float over hidden support. A change takes effect at the next
    /// update, which rebuilds.
    pub fn set_outward_only(&mut self, outward_only: bool) {
        self.outward_only = outward_only;
    }

    /// The rule the latest update used.
    pub fn built_outward_only(&self) -> bool {
        self.built_outward_only
    }

    /// Exits of the node at `key` the active rule lets the traversal leave through.
    fn allowed_exits(&self, key: SubChunkKey) -> u64 {
        match self.camera {
            Some(camera) if self.built_outward_only => outward_exits(key, camera),
            _ => FACE_MASK,
        }
    }

    /// Dense id for `key`: its grid cell, or a slot past the cells for an overflow key.
    fn node(&mut self, grid: &ConnectivityGrid, key: SubChunkKey) -> Option<(u32, u64)> {
        match grid.slot(key) {
            Slot::Cell(index, bits) => Some((index, bits)),
            Slot::Overflow(value) => {
                let cells = grid.cell_count() as u32;
                let next = cells + self.overflow_nodes.len() as u32;
                let id = *self.overflow_ids.entry(key).or_insert(next);
                if id == next {
                    self.overflow_nodes.push((key, value.bits()));
                    self.overflow_visited.push(0);
                }
                Some((id, value.bits()))
            }
            Slot::Missing => None,
        }
    }

    /// Reads a resident node through its dense or overflow identity.
    fn describe(&self, grid: &ConnectivityGrid, node: u32) -> (SubChunkKey, u64) {
        let cells = grid.cell_count() as u32;
        if node < cells {
            grid.cell(node)
        } else {
            self.overflow_nodes[(node - cells) as usize]
        }
    }

    /// Traversal state of a dense or overflow node: explored exits plus [`REACHED`].
    fn state(&self, cells: u32, node: u32) -> u8 {
        if node < cells {
            self.visited[node as usize]
        } else {
            self.overflow_visited[(node - cells) as usize]
        }
    }

    /// Reaches `node` able to leave through `exits`, queueing whichever were not yet explored.
    fn reach(&mut self, cells: u32, key: SubChunkKey, node: u32, exits: u64) {
        let state = if node < cells {
            &mut self.visited[node as usize]
        } else {
            &mut self.overflow_visited[(node - cells) as usize]
        };
        if *state == 0 {
            self.touched.push(node);
        }
        let fresh = exits as u8 & !*state & FACE_MASK as u8;
        *state |= REACHED | fresh;
        if fresh != 0 {
            self.stack.push((key, fresh));
        }
    }

    /// Whether `revision` of the kept sections still has to join a set the last update extended.
    pub(crate) const fn keeps_stale(&self, revision: u64) -> bool {
        self.kept_revision != revision
    }

    /// Shows `keys` whatever the search found. Unless the search just filled `visible`, it may
    /// still hold keys kept before, so it is a superset until the next one replaces it.
    pub(crate) fn keep_visible(
        &mut self,
        visible: &mut CaveVisibleSet,
        searched: bool,
        revision: u64,
        keys: impl Iterator<Item = SubChunkKey>,
    ) {
        self.kept_revision = revision;
        if !searched {
            self.mark_superset();
        }
        self.added_visible
            .extend(keys.filter(|key| visible.keep(*key)));
    }

    /// Newly visible keys from the latest incremental update, without scanning resident keys.
    pub fn added_visible(&self) -> &[SubChunkKey] {
        &self.added_visible
    }

    /// Keys the latest incremental update hid: sections the camera moved away from that were
    /// shown only for being next to it.
    pub fn removed_visible(&self) -> &[SubChunkKey] {
        &self.removed_visible
    }
}

/// Reuses traversal and output storage, rebuilding with the rule last selected through
/// [`CaveVisibilityScratch::set_outward_only`].
pub(crate) fn fill_visible(
    camera: SubChunkKey,
    grid: &ConnectivityGrid,
    scratch: &mut CaveVisibilityScratch,
    visible: &mut CaveVisibleSet,
) {
    fill_visible_with_limit(camera, grid, scratch, visible, usize::MAX);
}

/// A search that runs out of exits publishes the conservative missing-camera result.
fn fill_visible_with_limit(
    camera: SubChunkKey,
    grid: &ConnectivityGrid,
    scratch: &mut CaveVisibilityScratch,
    visible: &mut CaveVisibleSet,
    limit: usize,
) {
    for &node in &scratch.touched {
        if (node as usize) < scratch.visited.len() {
            scratch.visited[node as usize] = 0;
        }
    }
    scratch.touched.clear();
    scratch.added_visible.clear();
    scratch.removed_visible.clear();
    scratch.camera = Some(camera);
    scratch.built_outward_only = scratch.outward_only;
    scratch.checkpoint = grid.checkpoint();
    scratch.camera_present = grid.contains_key(&camera);
    scratch.superset_updates = None;
    scratch.unproven = false;
    scratch.work = CaveVisibilityWork {
        rebuilt: true,
        ..Default::default()
    };
    visible.reset(camera, grid.dims());
    if scratch.visited.len() != grid.cell_count() {
        scratch.visited.clear();
        scratch.visited.resize(grid.cell_count(), 0);
    }
    scratch.overflow_ids.clear();
    scratch.overflow_nodes.clear();
    scratch.overflow_visited.clear();
    scratch.stack.clear();
    let Some((camera_node, camera_bits)) = scratch.node(grid, camera) else {
        for key in grid.keys() {
            visible.insert(key);
        }
        return;
    };
    let cells = grid.cell_count() as u32;
    scratch.reach(cells, camera, camera_node, touched_faces(camera_bits));
    if !propagate(grid, scratch, limit) {
        scratch.unproven = true;
        scratch.mark_superset();
        for key in grid.keys() {
            visible.insert(key);
        }
        return;
    }
    // Visibility is per entity: retain exactly one loaded neighbour shell around reached nodes,
    // except under Sodium's rule, which adds only the camera's own neighbours.
    let shell = !scratch.built_outward_only;
    for index in 0..scratch.touched.len() {
        let node = scratch.touched[index];
        let (key, _) = scratch.describe(grid, node);
        visible.insert(key);
        if !shell {
            continue;
        }
        // An explored exit reached its loaded neighbour, and reached nodes insert themselves.
        let unexplored = !scratch.state(cells, node) & FACE_MASK as u8;
        for face in Face::ALL {
            if unexplored & (1 << face as u8) == 0 {
                continue;
            }
            let Some(neighbour) = adjacent(key, face) else {
                continue;
            };
            let unreached = match grid.slot(neighbour) {
                Slot::Cell(next, _) => scratch.visited[next as usize] & REACHED == 0,
                Slot::Overflow(_) => true,
                Slot::Missing => false,
            };
            if unreached {
                visible.insert(neighbour);
            }
        }
    }
    if !shell {
        for key in loaded_neighbours(camera, grid) {
            visible.insert_neighbour(key);
        }
    }
}

/// Explores each newly reachable exit once; retained exits need no repeated traversal.
fn propagate(grid: &ConnectivityGrid, scratch: &mut CaveVisibilityScratch, limit: usize) -> bool {
    match scratch.camera {
        Some(camera) if scratch.built_outward_only => {
            propagate_with(grid, scratch, limit, |key| outward_exits(key, camera))
        }
        _ => propagate_with(grid, scratch, limit, |_| FACE_MASK),
    }
}

/// [`propagate`] under the rule `allowed` gives, specialised so the default rule costs nothing.
fn propagate_with(
    grid: &ConnectivityGrid,
    scratch: &mut CaveVisibilityScratch,
    limit: usize,
    allowed: impl Fn(SubChunkKey) -> u64,
) -> bool {
    let cells = grid.cell_count() as u32;
    // Leaving through an exit enters the neighbour by the opposite face whatever the entry
    // was, so each (node, exit) needs exploring once; the reached set is order-independent.
    while let Some((key, exits)) = scratch.stack.pop() {
        let mut exits = u64::from(exits);
        let count = exits.count_ones() as usize;
        if scratch.work.explored_exits + count > limit {
            return false;
        }
        scratch.work.explored_exits += count;
        while exits != 0 {
            let exit = Face::ALL[exits.trailing_zeros() as usize];
            exits &= exits - 1;
            let Some(next) = adjacent(key, exit) else {
                continue;
            };
            let Some((next_node, next_bits)) = scratch.node(grid, next) else {
                continue;
            };
            let entered = opposite(exit) as u64;
            let leaves = (next_bits >> (entered * 6)) & FACE_MASK & allowed(next);
            scratch.reach(cells, next, next_node, leaves);
        }
    }
    true
}

/// The camera node may leave through any face its own air touches: the matrix diagonal.
const fn touched_faces(bits: u64) -> u64 {
    let mut faces = 0;
    let mut face = 0;
    while face < 6 {
        faces |= ((bits >> (face * 7)) & 1) << face;
        face += 1;
    }
    faces
}

/// Steps to a face neighbor without overflowing world coordinates.
fn adjacent(key: SubChunkKey, face: Face) -> Option<SubChunkKey> {
    let (x, y, z) = match face {
        Face::NegativeX => (key.x.checked_sub(1)?, key.y, key.z),
        Face::PositiveX => (key.x.checked_add(1)?, key.y, key.z),
        Face::NegativeY => (key.x, key.y.checked_sub(1)?, key.z),
        Face::PositiveY => (key.x, key.y.checked_add(1)?, key.z),
        Face::NegativeZ => (key.x, key.y, key.z.checked_sub(1)?),
        Face::PositiveZ => (key.x, key.y, key.z.checked_add(1)?),
    };
    Some(SubChunkKey::new(key.dimension, x, y, z))
}

/// Maps an exit to the neighboring sub-chunk entry face.
const fn opposite(face: Face) -> Face {
    match face {
        Face::NegativeX => Face::PositiveX,
        Face::PositiveX => Face::NegativeX,
        Face::NegativeY => Face::PositiveY,
        Face::PositiveY => Face::NegativeY,
        Face::NegativeZ => Face::PositiveZ,
        Face::PositiveZ => Face::NegativeZ,
    }
}

#[cfg(test)]
mod camera_tests;
#[cfg(test)]
mod tests;

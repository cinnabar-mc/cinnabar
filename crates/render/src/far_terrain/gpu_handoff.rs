//! Retains covering GPU allocations through ordered presentation changes.
use super::*;
use far_terrain::{
    HANDOFF_DEPTH_SHIFT, HANDOFF_DIRECTION_SHIFT, HANDOFF_FAR, HANDOFF_NEAR, HANDOFF_OVER_NEAR,
    HANDOFF_RANK_BLOCKS, HANDOFF_STEPS, HANDOFF_YIELDS, Handoff,
};

/// Depth rank of an incoming tile over its solid predecessor.
const TILE_RANK: u32 = 1;
/// Depth rank of a far tile over the near terrain it replaces or yields to.
const NEAR_RANK: u32 = HANDOFF_OVER_NEAR >> HANDOFF_DEPTH_SHIFT;
/// Both changes can reach one column at once.
pub(super) const MAX_RANK: u32 = TILE_RANK + NEAR_RANK;

// `far_terrain.wesl` ranks samples in a four-by-four ordered pattern.
const _: () = assert!(HANDOFF_STEPS == 16);
const _: () = assert!((MAX_RANK << HANDOFF_DEPTH_SHIFT) + HANDOFF_STEPS < HANDOFF_YIELDS);
const _: () = assert!(HANDOFF_YIELDS << 1 == 1 << u8::BITS);
// The shader tells near columns by one bit of their rank.
const _: () = assert!(TILE_RANK < NEAR_RANK && NEAR_RANK.is_power_of_two());
// Farther ahead than this, a fading tile could show through a nearby occluder.
const _: () = assert!(MAX_RANK as f32 * HANDOFF_RANK_BLOCKS <= 0.1);

/// Presentation of a tile no transition touches: every sample drawn at its own depth.
const SETTLED: u8 = HANDOFF_STEPS as u8;

impl FarTerrainGpu {
    /// Frees a resident's slot, quads and transition.
    pub(super) fn retire(&mut self, key: TileKey) {
        self.tile_handoffs.remove(&key);
        if let Some(old) = self.resident.remove(&key) {
            self.scratch.admissions.resume = 0;
            self.draws.retain(|draw| draw.slot != old.slot);
            self.ranges.release(old.quads);
            self.free_slots.push(old.slot);
            self.growth_blocked = false;
        }
    }

    /// Completes the proven replacements whose coverage evidence the wanted selection changes:
    /// those over a tile it adds or drops. Fades elsewhere keep their progress.
    pub(super) fn finish_retargeted_handoffs(&mut self) {
        if self.tile_handoffs.is_empty() {
            return;
        }
        let changed: Vec<_> = self
            .tile_goal
            .symmetric_difference(&self.scratch.wanted)
            .copied()
            .collect();
        let finished: Vec<_> = self
            .tile_handoffs
            .keys()
            .copied()
            .filter(|old| changed.iter().any(|key| key.overlaps(*old)))
            .collect();
        for key in finished {
            self.presentation_steps.remove(&key);
            self.retire(key);
        }
    }

    /// Starts whole overlapping groups together, keeping every blocked group's cover intact.
    /// Without a presentation clock a covered predecessor retires at once.
    pub(super) fn update_coverage(&mut self, tiles: &[Arc<TileMesh>], now: Option<Duration>) {
        let mut fallbacks = std::mem::take(&mut self.scratch.fallbacks);
        let mut ready = std::mem::take(&mut self.scratch.keys);
        let mut blocked = std::mem::take(&mut self.scratch.blocked);
        ready.clear();
        ready.extend(
            fallbacks
                .iter()
                .copied()
                .filter(|key| self.replaced(*key, tiles, None)),
        );
        ready.sort_unstable();
        blocked.clear();
        blocked.extend(self.tile_goal.iter().copied().filter(|key| {
            self.scratch
                .overlaps
                .of(*key)
                .any(|old| self.resident.contains_key(&old) && ready.binary_search(&old).is_err())
        }));
        blocked.sort_unstable();
        for &key in &ready {
            if self
                .scratch
                .overlaps
                .of(key)
                .any(|selected| blocked.binary_search(&selected).is_ok())
            {
                continue;
            }
            match now {
                Some(now) => {
                    self.tile_handoffs
                        .entry(key)
                        .or_insert_with(|| Handoff::new(now, false));
                }
                None => self.retire(key),
            }
        }
        fallbacks.retain(|key| self.resident.contains_key(key));
        blocked.clear();
        blocked.extend(
            fallbacks
                .iter()
                .copied()
                .filter(|key| !self.tile_handoffs.contains_key(key)),
        );
        blocked.sort_unstable();
        self.draws.clear();
        for (key, resident) in &mut self.resident {
            resident.visible = !self.tile_goal.contains(key)
                || !self
                    .scratch
                    .overlaps
                    .of(*key)
                    .any(|old| blocked.binary_search(&old).is_ok());
        }
        // Keep scene order stable for view queues and append only retained predecessors.
        for key in tiles
            .iter()
            .map(|mesh| mesh.key)
            .chain(fallbacks.iter().copied())
        {
            let Some(resident) = self.resident.get(&key).filter(|resident| resident.visible) else {
                continue;
            };
            if !resident.mesh.quads.is_empty() {
                let Range { start, end } = resident.quads;
                let solid = end - resident.mesh.translucent;
                self.draws.push(FarDraw {
                    key,
                    slot: resident.slot,
                    fading: false,
                    quads: start..solid,
                    translucent: solid..end,
                    bounds: tile_bounds(&resident.mesh),
                });
            }
        }
        self.scratch.fallbacks = fallbacks;
        self.scratch.keys = ready;
        self.scratch.blocked = blocked;
    }

    /// Advances only active transitions; unchanged quantized samples issue no texture writes.
    /// Returns whether a predecessor retired.
    pub(super) fn advance_handoffs(
        &mut self,
        device: &RenderDevice,
        queue: &RenderQueue,
        now: Duration,
    ) -> bool {
        let steps: HashMap<_, _> = self
            .tile_handoffs
            .iter()
            .map(|(&key, fade)| (key, fade.step(now)))
            .collect();
        if steps == self.presentation_steps {
            return false;
        }
        self.presentation_steps = steps;
        let expired: Vec<_> = self
            .tile_handoffs
            .iter()
            .filter(|(_, fade)| fade.complete(now))
            .map(|(&key, _)| key)
            .collect();
        for &key in &expired {
            self.retire(key);
        }
        if !expired.is_empty() {
            if self.scratch.admissions.stalled {
                self.applied_tiles = None;
            }
            self.publication_revision = self.publication_revision.wrapping_add(1);
        }
        self.refresh_presentation(device, queue, now);
        !expired.is_empty()
    }

    /// Publishes the same near/far transition that keeps near allocations admitted.
    pub(crate) fn publish_handoffs(
        &mut self,
        device: &RenderDevice,
        queue: &RenderQueue,
        columns: impl Iterator<Item = (ColumnPos, u32)>,
        now: Duration,
    ) {
        let columns = columns.collect();
        if self.column_handoffs != columns {
            self.column_handoffs = columns;
            self.refresh_presentation(device, queue, now);
        }
    }

    /// Only selected tiles count as replacements, including hidden tiles awaiting admission.
    fn replacement_covers(&self, column: ColumnPos) -> bool {
        let [x, z] = [column.x, column.z].map(|pos| pos * far_terrain::COLUMN_SIDE as i32);
        (0..LEVEL_COUNT).any(|level| {
            let key = TileKey::containing(level, x, z);
            self.tile_goal.contains(&key)
                && self
                    .resident
                    .get(&key)
                    .is_some_and(|tile| tile.mesh.covers(column))
        })
    }

    /// Rechecks only proven air under a fading predecessor.
    pub(super) fn refresh_presentation(
        &mut self,
        device: &RenderDevice,
        queue: &RenderQueue,
        now: Duration,
    ) {
        let mut fades = HashMap::new();
        for (&key, fade) in &self.tile_handoffs {
            let step = fade.step(now);
            for column in key.columns() {
                let empty = self.empty_far.contains(&column) && !self.replacement_covers(column);
                fades.insert(column, (key, step, empty));
            }
        }
        for (&key, resident) in self
            .resident
            .iter_mut()
            .filter(|(_, resident)| resident.visible)
        {
            // Settled tiles never sample the presentation table.
            if resident.settled
                && !self.tile_handoffs.keys().any(|old| old.overlaps(key))
                && !self
                    .column_handoffs
                    .keys()
                    .any(|column| super::coverage::contains_column(key, *column))
            {
                continue;
            }
            let codes: Vec<_> = key
                .columns()
                .map(|column| {
                    let mut opacity = HANDOFF_STEPS;
                    let mut rank = 0;
                    let mut yields = 0;
                    let near = self.column_handoffs.get(&column);
                    if let Some(&(old, step, empty)) = fades.get(&column) {
                        if old == key {
                            if empty {
                                opacity = HANDOFF_STEPS - step;
                            } else if near.is_none() && resident.mesh.translucent > 0 {
                                opacity = step;
                                yields = HANDOFF_YIELDS;
                            }
                        } else if self.tile_goal.contains(&key) {
                            opacity = step;
                            rank = TILE_RANK;
                        }
                    }
                    if let Some(&code) = near {
                        let step = code & ((1 << HANDOFF_DIRECTION_SHIFT) - 1);
                        match code >> HANDOFF_DIRECTION_SHIFT {
                            HANDOFF_NEAR => opacity = opacity.min(step),
                            HANDOFF_FAR => opacity = opacity.min(HANDOFF_STEPS - step),
                            _ => {}
                        }
                        rank += NEAR_RANK;
                    }
                    (opacity | rank << HANDOFF_DEPTH_SHIFT | yields) as u8
                })
                .collect();
            if resident.presentation == codes {
                continue;
            }
            let settled = codes.iter().all(|&code| code == SETTLED);
            // A failed write discards this whole terrain generation, so nothing is recorded.
            if !settled
                && crate::gpu_allocation::terrain_write(
                    device,
                    "far terrain tile upload",
                    codes.len() as u64,
                    || write_rows(queue, &self.colours, resident.slot, TILE_CELLS, &codes),
                )
                .is_err()
            {
                return;
            }
            resident.ranked = codes.iter().any(|&code| depth_rank(code) != 0);
            resident.settled = settled;
            resident.presentation = codes;
        }
    }

    /// Adds the `drawn` tiles' translucent quads, farthest first so nearer ones blend over them.
    /// The two drawers of a fading tile never draw the same sample, so their order is free.
    pub(super) fn batch_translucent<'a>(
        drawn: impl Iterator<Item = &'a FarDraw>,
        camera: Vec3,
        translucent: &mut Vec<FarDraw>,
    ) {
        translucent.extend(drawn.filter(|draw| !draw.translucent.is_empty()).cloned());
        let distances = |draw: &FarDraw| draw.key.distances([camera.x, camera.z]);
        translucent.sort_unstable_by(|a, b| {
            let ((near, far), (other_near, other_far)) = (distances(a), distances(b));
            other_near.total_cmp(&near).then(other_far.total_cmp(&far))
        });
    }

    /// Adds the draws `in_view` to the pipeline each needs: only tiles with a depth rank leave
    /// the steady one, so settled tiles keep early depth beside a fade. Without a compiled
    /// `handoff` pipeline every tile is steady.
    pub(super) fn batch_draws(
        &self,
        in_view: impl Fn(&FarDraw) -> bool,
        steady: &mut Vec<FarDraw>,
        mut handoff: Option<&mut Vec<FarDraw>>,
    ) {
        for draw in self.draws.iter().filter(|draw| in_view(draw)) {
            let resident = &self.resident[&draw.key];
            let mut draw = draw.clone();
            draw.fading = !resident.settled;
            match handoff.as_deref_mut() {
                Some(handoff) if resident.ranked => handoff.push(draw),
                _ => steady.push(draw),
            }
        }
    }
}

/// The depth rank within a presentation byte.
fn depth_rank(code: u8) -> u32 {
    (u32::from(code) & (HANDOFF_YIELDS - 1)) >> HANDOFF_DEPTH_SHIFT
}

/// Number of bytes in the tile's dense, row-major presentation table.
fn column_count(key: TileKey) -> usize {
    (key.width_blocks() as usize / far_terrain::COLUMN_SIDE).pow(2)
}

/// Presentation of every column of a tile outside any transition.
pub(super) fn settled(key: TileKey) -> Vec<u8> {
    vec![SETTLED; column_count(key)]
}

/// Writes whole RGBA8 rows or a single short row for a fine tile's presentation.
pub(super) fn write_rows(
    queue: &RenderQueue,
    texture: &Texture,
    slot: u32,
    row: usize,
    bytes: &[u8],
) {
    if bytes.is_empty() {
        return;
    }
    let stride = bytes.len().min(TILE_CELLS * 4);
    debug_assert!(bytes.len().is_multiple_of(stride) && stride.is_multiple_of(4));
    let height = (bytes.len() / stride) as u32;
    queue.profiled_write_texture(
        TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: Origin3d {
                x: 0,
                y: row as u32,
                z: slot,
            },
            aspect: TextureAspect::All,
        },
        bytes,
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(stride as u32),
            rows_per_image: Some(height),
        },
        Extent3d {
            width: (stride / 4) as u32,
            height,
            depth_or_array_layers: 1,
        },
    );
}

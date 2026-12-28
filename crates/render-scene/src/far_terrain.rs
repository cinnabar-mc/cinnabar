//! Far-terrain tiles and the near-column mask the far pass draws with.

use bevy::{prelude::Resource, render::render_resource::WgpuLimits};
use far_terrain::{
    COLUMN_SIDE, ColumnPos, NearMask, PackedQuad, TileKey, TileMesh,
    config::{LEVEL_COUNT, TILE_CELLS},
};
use render_api::HardwareTier;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

/// GPU bytes of one packed quad.
pub const QUAD_BYTES: u64 = size_of::<PackedQuad>() as u64;
/// GPU bytes of one tile's record.
pub const TILE_RECORD_BYTES: u64 = 16;
/// Each RGBA8 texel below the immutable colours holds four column presentation bytes.
pub const TILE_LAYER_ROWS: usize = TILE_CELLS + MAX_TILE_COLUMNS.div_ceil(TILE_CELLS * 4);
const MAX_TILE_COLUMNS: usize = ((TILE_CELLS << (LEVEL_COUNT - 1)) / COLUMN_SIDE).pow(2);
pub const TILE_LAYER_BYTES: u64 = (TILE_CELLS * TILE_LAYER_ROWS * 4) as u64;
const _: () = assert!((TILE_CELLS / COLUMN_SIDE).is_multiple_of(4));

/// The most tiles and quads the far pass stores, whatever the scene asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FarTerrainCapacity {
    pub slots: u32,
    pub quads: u32,
}

impl FarTerrainCapacity {
    /// Each pool gets half the budget, including every growth copy. Quads double. Slots
    /// quadruple up to a power-of-two ceiling, so their copies cost at most 2/3 extra.
    #[must_use]
    pub const fn for_tier(tier: HardwareTier) -> Self {
        let share = tier.far_terrain_gpu_bytes() / 4;
        Self {
            slots: 1 << (share * 6 / 5 / (TILE_RECORD_BYTES + TILE_LAYER_BYTES)).ilog2(),
            quads: 1 << (share / QUAD_BYTES).ilog2(),
        }
    }

    /// Rounds layer growth to powers of four, except for the final device limit.
    #[must_use]
    pub fn slots_for(self, required: u32) -> u32 {
        let power = u64::from(required.max(1)).next_power_of_two().ilog2();
        (1_u64 << power.next_multiple_of(2)).min(u64::from(self.slots)) as u32
    }

    /// This capacity within what one device's bindings and texture arrays allow.
    #[must_use]
    pub fn within(self, limits: &WgpuLimits) -> Self {
        let binding = limits
            .max_storage_buffer_binding_size
            .min(limits.max_buffer_size);
        let fit = |capacity: u32, bytes: u64| u64::from(capacity).min(binding / bytes) as u32;
        Self {
            slots: fit(self.slots, TILE_RECORD_BYTES).min(limits.max_texture_array_layers),
            quads: fit(self.quads, QUAD_BYTES),
        }
    }
}

impl Default for FarTerrainCapacity {
    /// The middle tier, used until the device's own is known.
    fn default() -> Self {
        Self::for_tier(HardwareTier::Mid)
    }
}

/// What the far pass draws; replaced whole when anything in it changes.
#[derive(Resource, bevy::render::extract_resource::ExtractResource, Clone, Default)]
#[extract_app(bevy::render::RenderApp)]
pub struct FarTerrainScene {
    /// Near publication source; retained through feature toggles and replaced with the stream epoch.
    pub publications: Option<crate::terrain_publication::TerrainPublications>,
    pub tiles: Arc<[Arc<TileMesh>]>,
    /// CPU selection mask; used directly only without a render publication target.
    pub near: Arc<NearMask>,
    /// Drawable GPU revisions for this world, shared with the render-world extraction.
    pub residency: FarTerrainResidency,
    /// Requested near publications; render ownership determines the effective mask.
    pub target: Option<Arc<far_terrain::TerrainTarget>>,
    /// Hard ceiling on the storage these tiles may take.
    pub capacity: FarTerrainCapacity,
}

/// A world's drawable tile revisions; a new world starts with a separate acknowledgement.
#[derive(Clone, Default)]
pub struct FarTerrainResidency(Arc<Mutex<Residency>>);

#[derive(Default)]
struct Residency {
    tiles: HashMap<TileKey, u64>,
    near: Option<std::collections::HashSet<far_terrain::ColumnPos>>,
}

impl FarTerrainResidency {
    /// Whether the CPU-ready replacement is drawable over this column without another LOD.
    /// An empty tile is ready only after every old covering draw has retired.
    #[must_use]
    pub fn ready(&self, column: ColumnPos, mesh: &TileMesh) -> bool {
        let block = [column.x * COLUMN_SIDE as i32, column.z * COLUMN_SIDE as i32];
        if !mesh.covers(column)
            || mesh.key.level >= LEVEL_COUNT
            || mesh.key != TileKey::containing(mesh.key.level, block[0], block[1])
        {
            return false;
        }
        let resident = self.0.lock().expect("far terrain residency");
        (0..LEVEL_COUNT).all(|level| {
            let key = TileKey::containing(level, block[0], block[1]);
            if key == mesh.key && !mesh.quads.is_empty() {
                resident.tiles.get(&key) == Some(&mesh.revision)
            } else {
                !resident.tiles.contains_key(&key)
            }
        })
    }

    /// Whether two extractions acknowledge tiles in the same world.
    #[must_use]
    pub fn same_world(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Publishes only drawable revisions, after their uploads and coverage changes are queued.
    pub fn publish(&self, tiles: impl Iterator<Item = (TileKey, u64)>) {
        let mut resident = self.0.lock().expect("far terrain residency");
        resident.tiles.clear();
        resident.tiles.extend(tiles);
    }

    /// Acknowledges actual near draw ownership, independently of physical retirement receipts.
    pub fn publish_near(&self, columns: impl Iterator<Item = ColumnPos>) {
        self.0.lock().expect("far terrain residency").near = Some(columns.collect());
    }

    /// Whether the render owner has stopped drawing this outgoing column's near geometry.
    #[must_use]
    pub fn may_remove_near(&self, column: ColumnPos) -> bool {
        self.0
            .lock()
            .expect("far terrain residency")
            .near
            .as_ref()
            .is_some_and(|near| !near.contains(&column))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Full storage and every buffer its growth copied from stay within the tier's budget.
    #[test]
    fn capacity_and_its_growth_copies_fit_the_tier_budget() {
        for tier in [HardwareTier::Low, HardwareTier::Mid, HardwareTier::High] {
            let capacity = FarTerrainCapacity::for_tier(tier);
            let grown = |capacity: u32, bytes: u64| -> u64 {
                std::iter::successors(Some(1_u32), |size| size.checked_mul(2))
                    .take_while(|size| *size <= capacity)
                    .map(|size| u64::from(size) * bytes)
                    .sum()
            };
            let layers: u64 = std::iter::successors(Some(1), |&size| {
                (size < capacity.slots).then(|| capacity.slots_for(size + 1))
            })
            .map(u64::from)
            .sum();
            let peak =
                layers * (TILE_RECORD_BYTES + TILE_LAYER_BYTES) + grown(capacity.quads, QUAD_BYTES);
            assert!(
                peak <= tier.far_terrain_gpu_bytes(),
                "{tier:?} takes {peak}"
            );
        }
        assert_eq!(
            FarTerrainCapacity::for_tier(HardwareTier::Low),
            FarTerrainCapacity {
                slots: 512,
                quads: 1 << 20,
            }
        );
    }

    /// A device that offers fewer layers or smaller bindings lowers the tier's capacity.
    #[test]
    fn device_limits_lower_the_capacity() {
        let limits = WgpuLimits {
            max_texture_array_layers: 256,
            max_storage_buffer_binding_size: 1024 * QUAD_BYTES,
            ..Default::default()
        };
        assert_eq!(
            FarTerrainCapacity::for_tier(HardwareTier::High).within(&limits),
            FarTerrainCapacity {
                slots: 256,
                quads: 1024,
            }
        );
    }
}

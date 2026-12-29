//! Terrain colliders kept between frames for a body that queries the blocks around it repeatedly.

use std::{ops::ControlFlow, sync::Arc};

use assets::block_shapes::SelectionContext;
use world::{ChunkKey, ChunkStore, SubChunkKey};

use super::{
    Aabb, ActorMover, CollisionRegistry, CollisionWorld, EXACT_COORDINATE, PaletteWorld, Vec3,
    WorldQueryError, block_floor, validate_collision_query,
};

/// Scans one cache keeps: shallow and deep queries around both a body and its destination.
const MAX_SCANS: usize = 4;

/// One body's recent terrain scans, each reused until a column it read changes.
#[derive(Default)]
pub struct ColliderCache {
    /// Retaining the shape tables makes any registry edit replace them, which reveals the edit.
    registry: Option<CollisionRegistry>,
    dimension: i32,
    /// The store's collision generation every scan is current at.
    generation: u64,
    /// Most recently used first.
    scans: Vec<Scan>,
    palette_scans: u64,
}

/// The colliders meeting `bounds`.
struct Scan {
    bounds: Aabb,
    /// Empty for a retired entry. A missing column still versions a direct-read fallback.
    columns: Vec<(ChunkKey, Option<u64>)>,
    colliders: Vec<Aabb>,
    direct: bool,
}

impl ColliderCache {
    /// Palette scans made so far; visits answered from an earlier scan do not count.
    #[must_use]
    pub const fn palette_scans(&self) -> u64 {
        self.palette_scans
    }

    /// Drops every scan that may no longer match `world`.
    fn revalidate(&mut self, world: &PaletteWorld<'_>) {
        let same_shapes = self.dimension == world.dimension
            && self
                .registry
                .as_ref()
                .is_some_and(|registry| registry.shares_shapes_with(world.registry));
        if !same_shapes {
            for scan in &mut self.scans {
                scan.columns.clear();
            }
            self.registry = Some(world.registry.clone());
            self.dimension = world.dimension;
        }
        let generation = world.store.collision_generation();
        if self.generation != generation {
            for scan in &mut self.scans {
                if !scan.is_current(world.store) {
                    scan.columns.clear();
                }
            }
            self.generation = generation;
        }
    }

    /// The colliders of a scan containing `query`, scanning up to `reach` past it when none does.
    fn covering(&mut self, world: &PaletteWorld<'_>, query: Aabb, reach: Vec3) -> Option<&[Aabb]> {
        self.revalidate(world);
        let index = if let Some(hit) = self.scans.iter().position(|scan| scan.contains(query)) {
            hit
        } else {
            let margin = reach.component_max(Vec3::ZERO).component_min(Vec3::ONE);
            let bounds = Aabb::new(query.min - margin, query.max + margin);
            validate_collision_query(bounds).ok()?;
            let cells = world.registry.query_bounds(bounds).ok()?;
            let index = self
                .scans
                .iter()
                .position(|scan| scan.columns.is_empty())
                .unwrap_or_else(|| self.scans.len().min(MAX_SCANS - 1));
            if index == self.scans.len() {
                self.scans.push(Scan {
                    bounds,
                    columns: Vec::new(),
                    colliders: Vec::new(),
                    direct: true,
                });
            }
            let scan = &mut self.scans[index];
            scan.bounds = bounds;
            scan.colliders.clear();
            scan.columns.clear();
            scan.columns.extend(world.columns_in(cells).map(|key| {
                (
                    key,
                    world
                        .store
                        .collision_revision(key)
                        .map(|column| column.revision),
                )
            }));
            scan.direct = !scan.contains(query)
                || scan.columns.iter().any(|(_, rev)| rev.is_none())
                || !world
                    .scan_static_terrain(bounds, cells, &mut scan.colliders)
                    .unwrap_or(false);
            self.palette_scans += 1;
            index
        };
        self.scans[..=index].rotate_right(1);
        let scan = &self.scans[0];
        (!scan.direct).then_some(&scan.colliders)
    }
}

impl Scan {
    fn contains(&self, query: Aabb) -> bool {
        !self.columns.is_empty()
            && (0..3).all(|axis| {
                self.bounds.min[axis] <= query.min[axis] && query.max[axis] <= self.bounds.max[axis]
            })
    }

    /// Whether every column the scan read still has the revision it read.
    fn is_current(&self, store: &ChunkStore) -> bool {
        self.columns.iter().all(|&(key, revision)| {
            store.collision_revision(key).map(|column| column.revision) == revision
        })
    }
}

impl CollisionRegistry {
    /// Whether both registries still share the tables that every collision shape comes from.
    fn shares_shapes_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.blocks, &other.blocks)
            && Arc::ptr_eq(&self.shape_state_ids, &other.shape_state_ids)
            && self.air_runtime_id == other.air_runtime_id
            && self.full_height.is_same(&other.full_height)
    }
}

impl PaletteWorld<'_> {
    /// Visits colliders exactly as [`CollisionWorld::visit_colliders`] does, reading terrain
    /// through `cache`. A miss extends up to `reach` further, capped at one cell per side.
    pub fn visit_colliders_cached(
        &self,
        query: Aabb,
        reach: Vec3,
        cache: &mut ColliderCache,
        visitor: &mut dyn FnMut(Aabb) -> ControlFlow<()>,
    ) -> Result<(), WorldQueryError> {
        validate_collision_query(query)?;
        if query.min == query.max || !self.shows_only_stored_terrain() {
            return self.visit_colliders(query, visitor);
        }
        let Some(colliders) = cache.covering(self, query, reach) else {
            return self.visit_colliders(query, visitor);
        };
        let _ = colliders
            .iter()
            .copied()
            .filter(|shape| shape.intersects(query))
            .try_for_each(visitor);
        Ok(())
    }

    /// Whether column revisions alone decide this world's colliders.
    fn shows_only_stored_terrain(&self) -> bool {
        !self.unloaded_collision_barriers
            && self.actor_colliders.is_none()
            && self.dimension_bottom.is_none()
            && self.read_observation.is_none()
            && self.tick() == self.store.simulation_tick()
    }

    /// The halo can be skipped only if even its unused layers are known and cell-confined.
    fn confined(&self, [min, max]: [[i32; 3]; 2]) -> bool {
        let confined = |id| {
            self.registry.physics(id).is_some_and(|block| {
                block.random_offset.is_none()
                    && block.door.is_none()
                    && !block.shulker_box
                    && !matches!(
                        block.selection_context,
                        SelectionContext::MovingBlock | SelectionContext::PistonArm
                    )
                    && block.shapes.iter().all(|shape| {
                        (0..3).all(|axis| shape.min[axis] >= 0.0 && shape.max[axis] <= 1.0)
                    })
            })
        };
        self.columns_in([min, max]).all(|column| {
            (min[1] >> 4..=max[1] >> 4).all(|y| {
                let key = SubChunkKey::new(self.dimension, column.x, y, column.z);
                if !self.store.is_sub_chunk_loaded(key) {
                    return false;
                }
                let layers = self
                    .store
                    .sub_chunk_ref(key)
                    .map_or(&[][..], |s| s.storages());
                if layers.is_empty() {
                    return confined(self.registry.air_runtime_id);
                }
                layers
                    .iter()
                    .all(|layer| layer.palette().values().iter().copied().all(confined))
            })
        })
    }

    /// Piston shapes depend on the exact query's owner cells and must be visited directly.
    fn scan_static_terrain(
        &self,
        bounds: Aabb,
        cells: [[i32; 3]; 2],
        colliders: &mut Vec<Aabb>,
    ) -> Result<bool, WorldQueryError> {
        if cells
            .iter()
            .flatten()
            .any(|v| v.unsigned_abs() >= EXACT_COORDINATE as u32)
        {
            return Ok(false);
        }
        let cells = if self.confined(cells) {
            [block_floor(bounds.min)?, block_floor(bounds.max)?]
        } else {
            cells
        };
        let mut has_piston = false;
        let _ = self.scan_terrain(
            ActorMover::Player,
            bounds,
            cells,
            &mut |_| {
                has_piston = true;
                Ok(())
            },
            &mut |instance| {
                if !instance.powder_snow {
                    colliders.push(instance.shape);
                }
                ControlFlow::Continue(())
            },
        )?;
        Ok(!has_piston)
    }
}

#[cfg(test)]
mod tests;

//! Terrain colliders kept between frames for a body that queries the blocks around it repeatedly.

use std::{
    ops::ControlFlow,
    sync::{Arc, atomic::Ordering},
};

use world::{ChunkCollisionRevision, ChunkStore};

use super::{
    Aabb, CollisionRegistry, CollisionWorld, PaletteWorld, Vec3, WorldQueryError,
    validate_collision_query,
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
    /// `None` when `bounds` holds unavailable or piston-placed terrain, which is read directly.
    terrain: Option<Terrain>,
}

struct Terrain {
    columns: Vec<ChunkCollisionRevision>,
    colliders: Vec<Aabb>,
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
            self.scans.clear();
            self.registry = Some(world.registry.clone());
            self.dimension = world.dimension;
        }
        let generation = world.store.collision_generation();
        if self.generation != generation {
            self.scans.retain(|scan| scan.is_current(world.store));
            self.generation = generation;
        }
    }

    /// The colliders of a scan containing `query`, scanning `reach` past it when none does.
    fn covering(&mut self, world: &PaletteWorld<'_>, query: Aabb, reach: Vec3) -> Option<&[Aabb]> {
        self.revalidate(world);
        let covering = self.scans.iter().position(|scan| scan.contains(query));
        let index = covering.unwrap_or_else(|| {
            self.scans.truncate(MAX_SCANS - 1);
            let bounds = Aabb::new(query.min - reach, query.max + reach);
            self.scans.push(Scan {
                bounds,
                terrain: world.scan_static_terrain(bounds).ok().flatten(),
            });
            self.palette_scans += 1;
            self.scans.len() - 1
        });
        self.scans[..=index].rotate_right(1);
        let terrain = self.scans[0].terrain.as_ref()?;
        Some(&terrain.colliders)
    }
}

impl Scan {
    fn contains(&self, query: Aabb) -> bool {
        (0..3).all(|axis| {
            self.bounds.min[axis] <= query.min[axis] && query.max[axis] <= self.bounds.max[axis]
        })
    }

    /// Whether every column the scan read still has the revision it read.
    fn is_current(&self, store: &ChunkStore) -> bool {
        self.terrain.as_ref().is_some_and(|terrain| {
            terrain
                .columns
                .iter()
                .all(|column| store.collision_revision(column.chunk) == Some(*column))
        })
    }
}

impl CollisionRegistry {
    /// Whether both registries still share the tables that every collision shape comes from.
    fn shares_shapes_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.blocks, &other.blocks)
            && Arc::ptr_eq(&self.shape_state_ids, &other.shape_state_ids)
            && self.air_runtime_id == other.air_runtime_id
    }
}

impl PaletteWorld<'_> {
    /// Visits colliders exactly as [`CollisionWorld::visit_colliders`] does, reading terrain
    /// through `cache`. A query outside its scans makes one that extends `reach` further.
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
            && !self.pistons_settled.load(Ordering::Relaxed)
            && self.tick() == self.store.simulation_tick()
    }

    /// Reads the colliders meeting `bounds`, or `None` when a piston places one of them: its
    /// arm reaches further than a query looks for it, so a wider scan could find more.
    fn scan_static_terrain(&self, bounds: Aabb) -> Result<Option<Terrain>, WorldQueryError> {
        validate_collision_query(bounds)?;
        let cells = self.registry.query_bounds(bounds)?;
        let columns = self
            .columns_in(cells)
            .map(|column| self.column_revision(column))
            .collect::<Result<Vec<_>, _>>()?;
        let mut colliders = Vec::new();
        let mut has_piston = false;
        let _ = self.scan_terrain(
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
        Ok((!has_piston).then_some(Terrain { columns, colliders }))
    }
}

#[cfg(test)]
mod tests;

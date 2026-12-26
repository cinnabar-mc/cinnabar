//! Closed model-unit bounds shared across successive visible lists of one view.

use crate::chunk::gpu::model_layout::{Bounds, UNBOUNDED, include, overlaps};
use crate::chunk::pipeline::batches::{DrawableTerrain, TerrainBatchChanges};
use crate::chunk::*;
use bevy::ecs::entity::EntityHashMap;

/// Solid units that must remain in the two-sided pass to preserve equal-depth order.
#[derive(Clone, Default, PartialEq, Eq)]
pub(super) enum Demotions {
    #[default]
    None,
    Some(Arc<Vec<bool>>),
    All,
}

impl Demotions {
    /// Whether a solid unit must be drawn with its section's cutouts.
    pub(super) fn contains(&self, unit: usize) -> bool {
        match self {
            Self::None => false,
            Self::Some(mask) => mask[unit],
            Self::All => true,
        }
    }
}

#[derive(Default)]
struct Section {
    seen: bool,
    runs: [Vec<Bounds>; 2],
    extent: Option<Bounds>,
    demoted: Demotions,
}

impl Section {
    /// Translates unit bounds once per allocation, keeping overhangs in adjacent tiles.
    fn new(allocation: &GpuChunkAllocation) -> Self {
        let mut section = Self::default();
        let Some(layout) = &allocation.model_layout else {
            return section;
        };
        let origin = chunk_origin(allocation.key);
        for (run, bounds) in section.runs.iter_mut().zip(&layout.bounds) {
            for &local in bounds {
                if local == UNBOUNDED {
                    section.extent = Some(UNBOUNDED);
                    return section;
                }
                let world = local.map(|p| std::array::from_fn(|i| p[i].saturating_add(origin[i])));
                include(section.extent.get_or_insert(world), world);
                run.push(world);
            }
        }
        section
    }

    /// Adds only actual ties. A gap between disjoint units cannot propagate a demotion.
    fn touch(&mut self, bounds: Bounds, work: &mut Vec<Bounds>) {
        if self.demoted == Demotions::All {
            return;
        }
        for (index, &solid) in self.runs[0].iter().enumerate() {
            if !self.demoted.contains(index) && overlaps(bounds, solid) {
                if self.demoted == Demotions::None {
                    self.demoted = Demotions::Some(Arc::new(vec![false; self.runs[0].len()]));
                }
                if let Demotions::Some(mask) = &mut self.demoted {
                    Arc::make_mut(mask)[index] = true;
                    work.push(solid);
                }
            }
        }
        if let Demotions::Some(mask) = &self.demoted
            && mask.iter().all(|&tied| tied)
        {
            self.demoted = Demotions::All;
        }
    }
}

/// The spatial index belongs to the view. Published descriptors retain only their unit masks.
#[derive(Default)]
pub(in crate::chunk) struct ModelContacts {
    sections: EntityHashMap<Section>,
    buckets: HashMap<[i32; 3], Vec<Entity>>,
    unbounded: usize,
}

impl ModelContacts {
    /// Updates membership and revisits only neighbourhoods affected by a changed model.
    pub(super) fn update(
        &mut self,
        drawable: &[DrawableTerrain],
        allocations: &Query<&GpuChunkAllocation>,
        changes: &TerrainBatchChanges,
    ) {
        let mut added = Vec::new();
        for section in drawable.iter().filter(|s| s.model) {
            if changes.unchanged(section.entity)
                && let Some(old) = self.sections.get_mut(&section.entity)
            {
                old.seen = true;
            } else {
                added.push(section.entity);
            }
        }
        let mut dirty = HashSet::new();
        self.sections.retain(|entity, section| {
            if std::mem::take(&mut section.seen) {
                return true;
            }
            if let Some(extent) = section.extent {
                if extent == UNBOUNDED {
                    self.unbounded -= 1;
                } else {
                    for tile in tiles(extent) {
                        let bucket = self.buckets.get_mut(&tile).unwrap();
                        bucket.retain(|other| other != entity);
                        if bucket.is_empty() {
                            self.buckets.remove(&tile);
                        } else {
                            dirty.extend(bucket.iter().copied());
                        }
                    }
                }
            }
            false
        });
        for entity in added {
            let Ok(allocation) = allocations.get(entity) else {
                continue;
            };
            let section = Section::new(allocation);
            if let Some(extent) = section.extent {
                if extent == UNBOUNDED {
                    self.unbounded += 1;
                } else {
                    for tile in tiles(extent) {
                        let bucket = self.buckets.entry(tile).or_default();
                        bucket.push(entity);
                        dirty.extend(bucket.iter().copied());
                    }
                }
            }
            self.sections.insert(entity, section);
        }
        self.repair(dirty);
    }

    /// Removed ties can break a chain. Clear its old members before following surviving ties.
    fn repair(&mut self, mut dirty: HashSet<Entity>) {
        let mut revisit: Vec<_> = dirty.iter().copied().collect();
        while let Some(entity) = revisit.pop() {
            let Some(section) = self.sections.get_mut(&entity) else {
                continue;
            };
            if std::mem::take(&mut section.demoted) == Demotions::None {
                continue;
            }
            for tile in tiles(section.extent.unwrap()) {
                for &other in &self.buckets[&tile] {
                    if self.sections[&other].demoted != Demotions::None && dirty.insert(other) {
                        revisit.push(other);
                    }
                }
            }
        }

        let mut seeds = Vec::new();
        let mut reached = Vec::new();
        for entity in dirty {
            let Some(section) = self.sections.get(&entity) else {
                continue;
            };
            if section.runs[0].is_empty() {
                continue;
            }
            let Some(extent) = section.extent.filter(|&b| b != UNBOUNDED) else {
                continue;
            };
            for tile in tiles(extent) {
                for &other in &self.buckets[&tile] {
                    if other == entity {
                        continue;
                    }
                    let neighbour = &self.sections[&other];
                    if shared_tile(extent, neighbour.extent.unwrap()) == Some(tile) {
                        seeds.extend(
                            neighbour.runs[1]
                                .iter()
                                .copied()
                                .filter(|&b| overlaps(b, extent)),
                        );
                    }
                }
            }
            let section = self.sections.get_mut(&entity).unwrap();
            for cutout in seeds.drain(..) {
                section.touch(cutout, &mut reached);
            }
        }
        while let Some(bounds) = reached.pop() {
            for tile in tiles(bounds) {
                for &entity in &self.buckets[&tile] {
                    let section = self.sections.get_mut(&entity).unwrap();
                    if shared_tile(bounds, section.extent.unwrap()) == Some(tile) {
                        section.touch(bounds, &mut reached);
                    }
                }
            }
        }
    }

    /// Unknown overhangs require the original two-sided order everywhere.
    pub(super) fn demotions(&self, entity: Entity) -> Demotions {
        if self.unbounded != 0 {
            Demotions::All
        } else {
            self.sections
                .get(&entity)
                .map_or_else(Demotions::default, |s| s.demoted.clone())
        }
    }
}

/// Each pair is visited in just the first tile of its intersection.
fn shared_tile(a: Bounds, b: Bounds) -> Option<[i32; 3]> {
    overlaps(a, b).then(|| std::array::from_fn(|i| tile(a[0][i].max(b[0][i]))))
}

fn tile(n: i32) -> i32 {
    n.div_euclid(world::SUB_CHUNK_SIDE as i32)
}

/// Index closed bounds including section edges and model overhangs.
fn tiles([[x, y, z], [end_x, end_y, end_z]]: Bounds) -> impl Iterator<Item = [i32; 3]> {
    (tile(x)..=tile(end_x)).flat_map(move |x| {
        (tile(y)..=tile(end_y)).flat_map(move |y| (tile(z)..=tile(end_z)).map(move |z| [x, y, z]))
    })
}

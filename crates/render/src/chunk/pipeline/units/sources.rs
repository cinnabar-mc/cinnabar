//! Retained section descriptors in the order of the view's visible list.

use std::sync::OnceLock;

use bevy::ecs::entity::EntityHashMap;
use render_model::terrain_units::TerrainUnit;

use super::{LIQUID, MODEL_CUTOUT, MODEL_SOLID, OPAQUE_ORDER, STREAM_COUNT};
use crate::chunk::gpu::model_layout::{Bounds, UNBOUNDED, include, overlaps};
use crate::chunk::pipeline::batches::{DrawableTerrain, TerrainBatchChanges};
use crate::chunk::*;

/// Splits a stream's validated commands without crossing section, stream or directional-run
/// boundaries.
pub(super) fn allocation_units(
    allocation: &GpuChunkAllocation,
    stream: usize,
    split: bool,
) -> Vec<TerrainUnit> {
    if matches!(stream, MODEL_SOLID | MODEL_CUTOUT) {
        return model_units(allocation, stream, split);
    }
    let mut ranges: [Option<Range<u32>>; 6] = default();
    if stream == 0 {
        if let Some((cube, layout, _)) = cube_draw_base(allocation) {
            ranges = CubeQuadLayout::SOLID_FACE_ORDER.map(|face| {
                let range = layout.solid_range(face);
                Some(cube.start + range.start..cube.start + range.end)
            });
        }
    } else {
        let command = match stream {
            1 => cutout_indirect_command(allocation),
            LIQUID => depth_liquid_direct_draw_command(allocation),
            _ => unreachable!("unknown terrain stream"),
        };
        ranges[0] = command
            .map(|command| command.first_instance..command.first_instance + command.instance_count);
    }
    ranges
        .into_iter()
        .enumerate()
        .flat_map(|(index, range)| {
            range.into_iter().flat_map(move |range| {
                TerrainUnit::build(
                    range,
                    allocation.metadata_index,
                    bounds::FULL_BOUNDS,
                    (stream == 0).then(|| CubeQuadLayout::SOLID_FACE_ORDER[index] as u8),
                    allocation.generation,
                )
            })
        })
        .collect()
}

/// Keeps unsplit sections together in the original two-sided pass.
fn model_units(allocation: &GpuChunkAllocation, stream: usize, split: bool) -> Vec<TerrainUnit> {
    let Some(command) = model_direct_draw_command(allocation) else {
        return Vec::new();
    };
    let start = command.first_instance;
    let end = start + command.instance_count;
    let build = |range| {
        TerrainUnit::build(
            range,
            allocation.metadata_index,
            bounds::MODEL_BOUNDS,
            None,
            allocation.generation,
        )
    };
    let Some(layout) = &allocation.model_layout else {
        return if stream == MODEL_CUTOUT {
            build(start..end).collect()
        } else {
            Vec::new()
        };
    };
    let middle = start + layout.solid;
    let mut units = Vec::new();
    for (index, range) in [start..middle, middle..end].into_iter().enumerate() {
        if (split && index == 0) != (stream == MODEL_SOLID) {
            continue;
        }
        units.extend(build(range).enumerate().map(|(i, mut unit)| {
            unit.bounds = layout.bounds[index][i];
            unit
        }));
    }
    units
}

/// Index closed bounds including section edges and model overhangs.
fn tiles([[x, y, z], [end_x, end_y, end_z]]: Bounds) -> impl Iterator<Item = [i32; 3]> {
    let tile = |n: i32| n.div_euclid(world::SUB_CHUNK_SIDE as i32);
    (tile(x)..=tile(end_x)).flat_map(move |x| {
        (tile(y)..=tile(end_y)).flat_map(move |y| (tile(z)..=tile(end_z)).map(move |z| [x, y, z]))
    })
}

/// A solid touching a different section's cutout must keep the view's section order.
/// Follow newly demoted solids too. Adjacent all-solid sections can stay back-culled.
fn touching_sections(
    drawable: &[DrawableTerrain],
    allocations: &Query<&GpuChunkAllocation>,
) -> HashSet<Entity> {
    let mut solids = HashMap::<[i32; 3], Vec<(Entity, Bounds)>>::new();
    let mut cutouts = Vec::new();
    for section in drawable.iter().filter(|s| s.model) {
        let Ok(allocation) = allocations.get(section.entity) else {
            continue;
        };
        let Some(layout) = &allocation.model_layout else {
            continue;
        };
        let origin = chunk_origin(allocation.key);
        for (index, run) in layout.bounds.iter().enumerate() {
            let Some(mut extent) = run.iter().copied().reduce(|mut total, next| {
                include(&mut total, next);
                total
            }) else {
                continue;
            };
            if extent == UNBOUNDED {
                return drawable
                    .iter()
                    .filter(|s| s.model)
                    .map(|s| s.entity)
                    .collect();
            }
            for point in &mut extent {
                for axis in 0..3 {
                    point[axis] = point[axis].saturating_add(origin[axis]);
                }
            }
            if index == 0 {
                for tile in tiles(extent) {
                    solids
                        .entry(tile)
                        .or_default()
                        .push((section.entity, extent));
                }
            } else {
                cutouts.push((section.entity, extent));
            }
        }
    }
    let mut touching = HashSet::new();
    if solids.is_empty() {
        return touching;
    }
    while let Some((source, extent)) = cutouts.pop() {
        for tile in tiles(extent) {
            for &(entity, bounds) in solids.get(&tile).into_iter().flatten() {
                if entity != source && overlaps(extent, bounds) && touching.insert(entity) {
                    cutouts.push((entity, bounds));
                }
            }
        }
    }
    touching
}

/// A section's immutable descriptors, shared while its allocation is unchanged.
pub(super) struct SectionUnits {
    pub(super) entity: Entity,
    pub(super) main: MainEntity,
    pub(super) key: SubChunkKey,
    pub(super) units: Vec<TerrainUnit>,
    split: bool,
    pub(super) model: bool,
}

/// The model passes follow both cube passes to retain face-on equal-depth wins.
#[derive(Default)]
pub(in crate::chunk) struct UnitSources {
    pub(super) streams: [Vec<Arc<SectionUnits>>; STREAM_COUNT],
    lookup: [OnceLock<EntityHashMap<usize>>; STREAM_COUNT],
    pub(in crate::chunk) order: Vec<usize>,
}

impl UnitSources {
    /// Reuse descriptors while the allocation and its cross-section tie constraints match.
    /// `changes` must cover every change since `previous` was built.
    pub(in crate::chunk) fn build(
        drawable: &[DrawableTerrain],
        allocations: &Query<&GpuChunkAllocation>,
        previous: Option<&Self>,
        changes: &TerrainBatchChanges,
    ) -> Self {
        #[cfg(feature = "tracy")]
        let _span =
            bevy::log::info_span!("terrain.unit_descriptors", sections = drawable.len()).entered();
        let mut retained: [&[Arc<SectionUnits>]; STREAM_COUNT] =
            std::array::from_fn(|stream| previous.map_or(&[][..], |old| &old.streams[stream]));
        let mut result = Self {
            streams: retained.map(|sections| Vec::with_capacity(sections.len())),
            ..default()
        };
        let touching = touching_sections(drawable, allocations);
        for terrain in drawable {
            for (stream, enabled) in [
                terrain.solid,
                terrain.cutout,
                terrain.model,
                terrain.depth_liquid,
                terrain.model,
            ]
            .into_iter()
            .enumerate()
            {
                if !enabled {
                    continue;
                }
                let model = matches!(stream, MODEL_SOLID | MODEL_CUTOUT);
                let split = model && !touching.contains(&terrain.entity);
                if stream == MODEL_SOLID && !split {
                    continue;
                }
                let section = advance(&mut retained[stream], terrain.main, |_| {})
                    .filter(|old| {
                        old.entity == terrain.entity
                            && old.split == split
                            && changes.unchanged(old.entity)
                    })
                    .cloned()
                    .or_else(|| {
                        let allocation = allocations.get(terrain.entity).ok()?;
                        let units = allocation_units(allocation, stream, split);
                        if model && units.is_empty() {
                            return None;
                        }
                        Some(Arc::new(SectionUnits {
                            entity: terrain.entity,
                            main: terrain.main,
                            key: allocation.key,
                            units,
                            split,
                            model,
                        }))
                    });
                result.streams[stream].extend(section);
            }
        }
        result.order = OPAQUE_ORDER
            .into_iter()
            .chain([LIQUID])
            .filter(|&stream| !result.streams[stream].is_empty())
            .collect();
        result
    }

    /// The section `entity` draws in `stream`, for paths that select sections by entity.
    pub(super) fn section(&self, stream: usize, entity: Entity) -> Option<&Arc<SectionUnits>> {
        let sections = &self.streams[stream];
        self.lookup[stream]
            .get_or_init(|| {
                sections
                    .iter()
                    .enumerate()
                    .map(|(index, section)| (section.entity, index))
                    .collect()
            })
            .get(&entity)
            .map(|&index| &sections[index])
    }
}

/// Steps through `sections`, sorted by main entity, to the one for `main`, and passes those
/// before it to `skipped`. An unsorted list only misses entries, which callers rebuild.
pub(super) fn advance<'a>(
    sections: &mut &'a [Arc<SectionUnits>],
    main: MainEntity,
    mut skipped: impl FnMut(&'a Arc<SectionUnits>),
) -> Option<&'a Arc<SectionUnits>> {
    while let Some((first, rest)) = sections.split_first() {
        if first.main > main {
            return None;
        }
        *sections = rest;
        if first.main == main {
            return Some(first);
        }
        skipped(first);
    }
    None
}

/// Orders `sections` by the distance from `eye` to each section's centre, nearest first and
/// ties by entity, so depth testing rejects hidden terrain before it is shaded.
pub(super) fn near_first(sections: &[Arc<SectionUnits>], eye: [f64; 3]) -> Vec<Entity> {
    let mut order = sections
        .iter()
        .map(|section| {
            let origin = chunk_origin(section.key);
            let distance = (0..3)
                .map(|axis| f64::from(origin[axis]) + 8.0 - eye[axis])
                .map(|delta| delta * delta)
                .sum::<f64>();
            (distance, section.entity)
        })
        .collect::<Vec<_>>();
    order.sort_unstable_by(|left, right| left.0.total_cmp(&right.0).then(left.1.cmp(&right.1)));
    order.into_iter().map(|(_, entity)| entity).collect()
}

#[cfg(test)]
impl UnitSources {
    /// Wraps one stream's sections for slot-allocation fixtures.
    pub(super) fn fixture(sections: &[Arc<SectionUnits>]) -> Arc<Self> {
        Arc::new(Self {
            streams: std::array::from_fn(|i| {
                if i == 0 {
                    sections.to_vec()
                } else {
                    Vec::new()
                }
            }),
            ..default()
        })
    }
}

#[cfg(test)]
impl SectionUnits {
    /// Builds isolated slot-allocation fixtures without requiring a render device.
    pub(super) fn fixture(entity: Entity, units: Vec<TerrainUnit>) -> Arc<Self> {
        Self::fixture_at(entity, SubChunkKey::new(0, 0, 0, 0), units)
    }

    /// Builds a fixture for the section at `key`.
    pub(super) fn fixture_at(
        entity: Entity,
        key: SubChunkKey,
        units: Vec<TerrainUnit>,
    ) -> Arc<Self> {
        Arc::new(Self {
            entity,
            main: MainEntity::from(entity),
            key,
            units,
            split: false,
            model: false,
        })
    }
}

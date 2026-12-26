//! Retained section descriptors in the order of the view's visible list.

use std::sync::OnceLock;

use bevy::ecs::entity::EntityHashMap;
use render_model::terrain_units::TerrainUnit;

use crate::chunk::pipeline::batches::{DrawableTerrain, TerrainBatchChanges};
use crate::chunk::*;

/// Splits a stream's validated commands without crossing section, stream or directional-run
/// boundaries.
pub(super) fn allocation_units(allocation: &GpuChunkAllocation, stream: usize) -> Vec<TerrainUnit> {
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
            2 => model_direct_draw_command(allocation),
            3 => depth_liquid_direct_draw_command(allocation),
            _ => unreachable!("opaque terrain has four streams"),
        };
        ranges[0] = command
            .map(|command| command.first_instance..command.first_instance + command.instance_count);
    }
    let bounds = if stream == 2 {
        bounds::MODEL_BOUNDS
    } else {
        bounds::FULL_BOUNDS
    };
    ranges
        .into_iter()
        .enumerate()
        .flat_map(|(index, range)| {
            range.into_iter().flat_map(move |range| {
                TerrainUnit::build(
                    range,
                    allocation.metadata_index,
                    bounds,
                    (stream == 0).then(|| CubeQuadLayout::SOLID_FACE_ORDER[index] as u8),
                    allocation.generation,
                )
            })
        })
        .collect()
}

/// A section's immutable descriptors, shared while its allocation is unchanged.
pub(super) struct SectionUnits {
    pub(super) entity: Entity,
    pub(super) main: MainEntity,
    pub(super) key: SubChunkKey,
    pub(super) units: Vec<TerrainUnit>,
}

/// Each stream's sections, and the order the ordinary pass draws the streams in: solid, then
/// cutout, model and depth-writing liquid, so the first draws need no discard to fill depth.
/// Preparation orders solid, cutout and model sections nearest first.
#[derive(Default)]
pub(in crate::chunk) struct UnitSources {
    pub(super) streams: [Vec<Arc<SectionUnits>>; 4],
    lookup: [OnceLock<EntityHashMap<usize>>; 4],
    pub(in crate::chunk) order: Vec<usize>,
}

impl UnitSources {
    /// Lists the drawable sections, reading only those that entered since `previous` or whose
    /// allocation changed. `changes` must cover every change since `previous` was built.
    pub(in crate::chunk) fn build(
        drawable: &[DrawableTerrain],
        allocations: &Query<&GpuChunkAllocation>,
        previous: Option<&Self>,
        changes: &TerrainBatchChanges,
    ) -> Self {
        #[cfg(feature = "tracy")]
        let _span =
            bevy::log::info_span!("terrain.unit_descriptors", sections = drawable.len()).entered();
        let mut retained: [&[Arc<SectionUnits>]; 4] =
            std::array::from_fn(|stream| previous.map_or(&[][..], |old| &old.streams[stream]));
        let mut result = Self {
            streams: retained.map(|sections| Vec::with_capacity(sections.len())),
            ..default()
        };
        for terrain in drawable {
            for (stream, enabled) in [
                terrain.solid,
                terrain.cutout,
                terrain.model,
                terrain.depth_liquid,
            ]
            .into_iter()
            .enumerate()
            {
                if !enabled {
                    continue;
                }
                let section = advance(&mut retained[stream], terrain.main, |_| {})
                    .filter(|old| old.entity == terrain.entity && changes.unchanged(old.entity))
                    .cloned()
                    .or_else(|| {
                        let allocation = allocations.get(terrain.entity).ok()?;
                        Some(Arc::new(SectionUnits {
                            entity: terrain.entity,
                            main: terrain.main,
                            key: allocation.key,
                            units: allocation_units(allocation, stream),
                        }))
                    });
                result.streams[stream].extend(section);
            }
        }
        result.order = (0..result.streams.len())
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
            streams: [sections.to_vec(), Vec::new(), Vec::new(), Vec::new()],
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
        })
    }
}

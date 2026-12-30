//! Samples terrain for terrain-authorized mods before their frame callbacks.
use std::{ops::Range, sync::Arc};

use super::gameplay::GameplayContext;
use assets::NetworkIdMode;
use bevy::prelude::DetectChanges;
use client_extensions::modding::multi::ModHosts;
use client_interaction::movement::PhysicsCollisionRegistries;
use mod_host::{
    TerrainBlockState, TerrainCheck, TerrainChunkRevision, TerrainColumnState, TerrainGeometry,
    TerrainLightChannels, TerrainLightColumn, TerrainLightQuery, TerrainLightRegion,
    TerrainPhysics, TerrainPhysicsFlags, TerrainPosition, TerrainReadError, TerrainRefresh,
    TerrainRegion, TerrainRequest, TerrainSample, TerrainShape, TerrainShapeBinding,
    TerrainShapeOverride, TerrainStamp, TerrainSurfaceResponse,
};
use sim::{BlockPhysicsFlags, PaletteWorld, SurfaceResponse};
use world::{ChunkKey, LightChannel, SUB_CHUNK_SIDE, SubChunkKey, SubChunkLight};

/// Each simulation physics flag beside its contract flag.
const PHYSICS_FLAGS: [(BlockPhysicsFlags, TerrainPhysicsFlags); 7] = [
    (BlockPhysicsFlags::CLIMBABLE, TerrainPhysicsFlags::CLIMBABLE),
    (BlockPhysicsFlags::WATER, TerrainPhysicsFlags::WATER),
    (BlockPhysicsFlags::LAVA, TerrainPhysicsFlags::LAVA),
    (BlockPhysicsFlags::COBWEB, TerrainPhysicsFlags::COBWEB),
    (
        BlockPhysicsFlags::POWDER_SNOW,
        TerrainPhysicsFlags::POWDER_SNOW,
    ),
    (
        BlockPhysicsFlags::SCAFFOLDING,
        TerrainPhysicsFlags::SCAFFOLDING,
    ),
    (BlockPhysicsFlags::PASSABLE, TerrainPhysicsFlags::PASSABLE),
];

/// Sampler scratch, cached block metadata, the registry generation they describe, the
/// round-robin cursors across every mod's subscriptions and the scans behind block searches.
#[derive(Default)]
pub(super) struct TerrainSampling {
    /// The last callback pass left watches to revoke if the runtime is suspended.
    pub(super) watching_blocks: bool,
    sampler: sim::TerrainSampler,
    descriptors: mod_host::TerrainDescriptors,
    scheduler: mod_host::TerrainScheduler,
    columns: mod_host::ColumnScheduler,
    searches: super::block_search::BlockSearches,
    scope: Option<(u64, NetworkIdMode)>,
    generation: u64,
}

/// The block registry's metadata in the session's runtime-ID space.
struct Metadata<'a>(&'a PhysicsCollisionRegistries, NetworkIdMode);
impl mod_host::TerrainMetadata for Metadata<'_> {
    fn identifier(&self, runtime_id: u32) -> Option<&str> {
        self.0.block_identifier(self.1, runtime_id)
    }
    fn canonical_state(&self, runtime_id: u32) -> Option<&str> {
        self.0.block_canonical_state(self.1, runtime_id)
    }
    fn tags(&self, runtime_id: u32) -> &[Arc<str>] {
        self.0.block_tags(self.1, runtime_id)
    }
}

impl Metadata<'_> {
    /// Names a state for column reads, including the custom states region reads leave out of
    /// their smaller budget.
    fn column_state(&self, runtime_id: u32) -> TerrainColumnState {
        let Self(registries, mode) = self;
        let identifier = registries.block_identifier(*mode, runtime_id);
        let canonical_state = registries.block_canonical_state(*mode, runtime_id);
        TerrainColumnState {
            runtime_id,
            identifier: identifier.map(str::to_owned),
            canonical_state: canonical_state
                .map(str::to_owned)
                .or_else(|| registries.custom_block_canonical_state(*mode, runtime_id)),
        }
    }
}

/// This frame's world, with the scratch that samples it.
struct Source<'a> {
    stream: &'a chunk_pipeline::WorldStream,
    registries: &'a PhysicsCollisionRegistries,
    mode: NetworkIdMode,
    observation: &'a mod_host::WorldObservation,
    generation: u64,
    sampler: &'a mut sim::TerrainSampler,
    descriptors: &'a mut mod_host::TerrainDescriptors,
}

impl TerrainSampling {
    /// Refreshes every mod's subscriptions once, before callbacks, under one cell budget, and
    /// answers their block searches. Without a current world, subscriptions keep their samples
    /// until it returns.
    pub(super) fn refresh(
        &mut self,
        hosts: &mut ModHosts,
        context: &GameplayContext<'_>,
        observation: Option<&mod_host::WorldObservation>,
    ) {
        let stream = context.world.as_ref().and_then(|world| world.stream());
        let (Some(observation), Some(stream), Some(registries)) =
            (observation, stream, context.collisions.as_ref())
        else {
            return;
        };
        let authority = stream.authority();
        let mode = authority.network_id_mode();
        let scope = Some((observation.session, mode));
        if self.scope != scope || registries.is_changed() {
            self.scope = scope;
            self.generation += 1;
        }
        let mut source = Source {
            stream,
            registries,
            mode,
            observation,
            generation: self.generation,
            sampler: &mut self.sampler,
            descriptors: &mut self.descriptors,
        };
        let mut hosts: Vec<_> = hosts.iter_mut().collect();
        self.scheduler
            .refresh(&mut hosts, mod_api::MAX_TERRAIN_FRAME_CELLS, &mut source);
        // Without a known height range, columns still list and report which are held.
        let sections = authority
            .dimension_range(observation.dimension)
            .map_or(0..0, |range| {
                let bottom = range.base_sub_chunk_y;
                bottom..bottom.saturating_add(range.sub_chunk_count as i32)
            });
        let metadata = Metadata(registries, mode);
        let mut columns = super::terrain_columns::Source {
            store: authority.terrain(),
            sections,
            scope: source.stamp(),
            describe: |runtime_id| metadata.column_state(runtime_id),
        };
        self.columns
            .refresh(&mut hosts, mod_host::ColumnBudget::FRAME, &mut columns);
        self.searches.refresh(&mut hosts, stream, observation);
    }
}

impl Source<'_> {
    fn stamp(&self) -> TerrainStamp {
        TerrainStamp {
            session: self.observation.session,
            dimension: self.observation.dimension,
            registry: self.generation,
            revision: 0,
        }
    }

    /// Moves a sample's bulk arrays into a response and copies metadata once per state.
    fn region(&mut self, sample: sim::TerrainSample) -> TerrainRefresh {
        let metadata = Metadata(self.registries, self.mode);
        let mut bytes = 0;
        let mut palette = Vec::with_capacity(sample.palette.len());
        for state in &sample.palette {
            let (description, size) =
                self.descriptors
                    .describe(self.generation, state.runtime_id, &metadata);
            bytes += size;
            if bytes > mod_api::MAX_TERRAIN_METADATA_BYTES {
                return TerrainRefresh::Failed(TerrainReadError::LimitExceeded);
            }
            palette.push(TerrainBlockState {
                physics: state.physics.map(physics),
                collision: binding(state.collision),
                selection: binding(state.selection),
                ..description.clone()
            });
        }
        TerrainRefresh::Replace(Arc::new(TerrainSample::Blocks(TerrainRegion {
            stamp: self.stamp(),
            chunks: sample
                .columns
                .iter()
                .map(|column| TerrainChunkRevision {
                    x: column.x,
                    z: column.z,
                    revision: column.revision,
                })
                .collect(),
            layer_count: sample.layer_count,
            loaded: sample.loaded,
            states: sample.states,
            palette,
            shape_offsets: sample.shape_offsets,
            shape_boxes: sample.shape_boxes,
            overrides: sample
                .overrides
                .iter()
                .map(|entry| TerrainShapeOverride {
                    slot: entry.slot,
                    collision: entry.collision.map(shape),
                    selection: entry.selection.map(shape),
                })
                .collect(),
        })))
    }

    /// Both block contents and section availability use the terrain store's revision.
    fn column(&self, key: ChunkKey) -> TerrainChunkRevision {
        TerrainChunkRevision {
            x: key.x,
            z: key.z,
            revision: self
                .stream
                .authority()
                .terrain()
                .collision_revision(key)
                .map(|r| r.revision),
        }
    }

    /// A previously solved section may become authoritative without another solve.
    fn light_column(&self, key: ChunkKey) -> TerrainLightColumn {
        TerrainLightColumn {
            terrain: self.column(key),
            light: self.stream.column_light_revision(key),
        }
    }
}

impl mod_host::TerrainSource for Source<'_> {
    /// Current when the session, dimension, registry and every column read are unchanged.
    fn check(&mut self, query: &TerrainRequest, retained: Option<&TerrainSample>) -> TerrainCheck {
        let position = self.observation.position;
        let size = match mod_host::terrain_query_size(query, [position.0, position.1, position.2]) {
            Ok(size) => size,
            Err(error) => return TerrainCheck::Failed(error),
        };
        let stamp = self.stamp();
        let current = retained.is_some_and(|sample| {
            let old = sample.stamp();
            if (old.session, old.dimension, old.registry)
                != (stamp.session, stamp.dimension, stamp.registry)
            {
                return false;
            }
            let key =
                |column: &TerrainChunkRevision| ChunkKey::new(stamp.dimension, column.x, column.z);
            match sample {
                TerrainSample::Blocks(region) => region
                    .chunks
                    .iter()
                    .all(|chunk| self.column(key(chunk)) == *chunk),
                TerrainSample::Light(region) => region
                    .chunks
                    .iter()
                    .all(|chunk| self.light_column(key(&chunk.terrain)) == *chunk),
            }
        });
        if current {
            return TerrainCheck::Current;
        }
        TerrainCheck::Stale {
            cells: size.iter().map(|&side| usize::from(side)).product(),
        }
    }

    fn sample(&mut self, query: &TerrainRequest) -> TerrainRefresh {
        let position = self.observation.position;
        let size = match mod_host::terrain_query_size(query, [position.0, position.1, position.2]) {
            Ok(size) => size,
            Err(error) => return TerrainRefresh::Failed(error),
        };
        let query = match query {
            TerrainRequest::Blocks(query) => query,
            TerrainRequest::Light(query) => {
                let region = light_region(
                    query,
                    size,
                    self.stamp(),
                    |key| self.light_column(key),
                    |key| self.stream.solved_light_section(key),
                );
                return TerrainRefresh::Replace(Arc::new(TerrainSample::Light(region)));
            }
        };
        let geometry = sim::TerrainGeometry {
            collision: query.geometry.contains(TerrainGeometry::COLLISION),
            selection: query.geometry.contains(TerrainGeometry::SELECTION),
        };
        let registry = self.registries.registry(self.mode);
        let world = PaletteWorld::new(
            self.stream.authority().terrain(),
            registry,
            self.observation.dimension,
            Default::default(),
        );
        let min = [query.min.x, query.min.y, query.min.z];
        match self
            .sampler
            .sample(&world, min, size, geometry, mod_api::MAX_TERRAIN_BOXES)
        {
            Ok(sample) => self.region(sample),
            Err(sim::TerrainSampleError::OutOfRange) => {
                TerrainRefresh::Failed(TerrainReadError::OutOfRange)
            }
            Err(_) => TerrainRefresh::Failed(TerrainReadError::LimitExceeded),
        }
    }
}

/// Splits an admitted half-open block range into its intersections with sections.
fn section_spans(min: i32, max: i32) -> impl Iterator<Item = (i32, Range<i32>)> {
    let side = SUB_CHUNK_SIDE as i32;
    (min.div_euclid(side)..=(max - 1).div_euclid(side)).map(move |section| {
        let origin = section * side;
        (
            section,
            min.max(origin)..max.min(origin.saturating_add(side)),
        )
    })
}

/// Visits each column and section once. Missing solutions leave the requested bytes unknown.
fn light_region<'a>(
    query: &TerrainLightQuery,
    size: [u8; 3],
    stamp: TerrainStamp,
    mut column: impl FnMut(ChunkKey) -> TerrainLightColumn,
    mut section: impl FnMut(SubChunkKey) -> Option<&'a SubChunkLight>,
) -> TerrainLightRegion {
    let [sx, sy, sz] = size.map(usize::from);
    let channel = |flag| {
        if query.channels.contains(flag) {
            vec![u8::MAX; sx * sy * sz]
        } else {
            Vec::new()
        }
    };
    let mut region = TerrainLightRegion {
        stamp,
        chunks: Vec::new(),
        sky_light: channel(TerrainLightChannels::SKY),
        block_light: channel(TerrainLightChannels::BLOCK),
    };
    let (min, max) = (query.min, query.max);
    for (cx, xs) in section_spans(min.x, max.x) {
        for (cz, zs) in section_spans(min.z, max.z) {
            let key = ChunkKey::new(stamp.dimension, cx, cz);
            region.chunks.push(column(key));
            for (cy, ys) in section_spans(min.y, max.y) {
                if let Some(light) = section(SubChunkKey::from_chunk(key, cy)) {
                    copy_light_section(&mut region, light, min, size, [xs.clone(), ys, zs.clone()]);
                }
            }
        }
    }
    region
}

/// Copies contiguous Y runs in region order, filling uniform channels without per-cell reads.
fn copy_light_section(
    region: &mut TerrainLightRegion,
    light: &SubChunkLight,
    min: TerrainPosition,
    size: [u8; 3],
    [xs, ys, zs]: [Range<i32>; 3],
) {
    let [_, sy, sz] = size.map(usize::from);
    let local = |block: i32| block.rem_euclid(SUB_CHUNK_SIDE as i32) as u8;
    for (channel, levels) in [
        (LightChannel::Sky, &mut region.sky_light),
        (LightChannel::Block, &mut region.block_light),
    ] {
        if levels.is_empty() {
            continue;
        }
        let storage = light.channel(channel);
        let uniform = storage
            .is_uniform()
            .then(|| storage.get(0).expect("first light cell"));
        for x in xs.clone() {
            for z in zs.clone() {
                let base = ((x - min.x) as usize * sz + (z - min.z) as usize) * sy;
                let start = base + (ys.start - min.y) as usize;
                let run = &mut levels[start..start + ys.len()];
                if let Some(level) = uniform {
                    run.fill(level);
                } else {
                    for (cell, y) in run.iter_mut().zip(ys.clone()) {
                        *cell = light
                            .get(channel, local(x), local(y), local(z))
                            .expect("section-local cell");
                    }
                }
            }
        }
    }
}

fn physics(facts: sim::BlockPhysicsFacts) -> TerrainPhysics {
    TerrainPhysics {
        friction: facts.friction,
        horizontal_speed_factor: facts.horizontal_speed_factor,
        vertical_speed_factor: facts.vertical_speed_factor,
        fluid_height: facts.fluid_height_blocks,
        flags: PHYSICS_FLAGS
            .iter()
            .filter(|(flag, _)| facts.flags.contains(*flag))
            .fold(TerrainPhysicsFlags::empty(), |flags, (_, flag)| {
                flags | *flag
            }),
        surface: match facts.surface_response {
            SurfaceResponse::None
            | SurfaceResponse::Geyser
            | SurfaceResponse::Carpet
            | SurfaceResponse::LilyPad => TerrainSurfaceResponse::None,
            SurfaceResponse::Slime | SurfaceResponse::MovedSlime => TerrainSurfaceResponse::Slime,
            SurfaceResponse::Bed => TerrainSurfaceResponse::Bed,
            SurfaceResponse::Honey => TerrainSurfaceResponse::Honey,
            SurfaceResponse::SoulSand => TerrainSurfaceResponse::SoulSand,
            SurfaceResponse::BubbleUp => TerrainSurfaceResponse::BubbleUp,
            SurfaceResponse::BubbleDown => TerrainSurfaceResponse::BubbleDown,
        },
    }
}

fn shape(value: sim::TerrainShape) -> TerrainShape {
    match value {
        sim::TerrainShape::Unavailable => TerrainShape::Unavailable,
        sim::TerrainShape::Known(index) => TerrainShape::Known(index),
    }
}

fn binding(value: sim::TerrainShapeBinding) -> TerrainShapeBinding {
    match value {
        sim::TerrainShapeBinding::NotRequested => TerrainShapeBinding::NotRequested,
        sim::TerrainShapeBinding::Fixed(value) => TerrainShapeBinding::Fixed(shape(value)),
        sim::TerrainShapeBinding::PerCell => TerrainShapeBinding::PerCell,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An odd cell beyond 2^23 must not round up into the next section.
    #[test]
    fn light_reads_use_integer_cells_and_visit_each_section_once() {
        let x = (1 << 23) + 15;
        let query = TerrainLightQuery {
            min: TerrainPosition { x, y: -1, z: -2 },
            max: TerrainPosition {
                x: x + 2,
                y: 1,
                z: 0,
            },
            channels: TerrainLightChannels::SKY | TerrainLightChannels::BLOCK,
        };
        let stamp = TerrainStamp {
            session: 1,
            dimension: 1,
            registry: 2,
            revision: 0,
        };
        let column = |key: ChunkKey| TerrainLightColumn {
            terrain: TerrainChunkRevision {
                x: key.x,
                z: key.z,
                revision: Some(1),
            },
            light: Some(2),
        };
        let mut dark = SubChunkLight::dark(0);
        dark.set(LightChannel::Sky, 15, 15, 14, 13).unwrap();
        dark.set(LightChannel::Block, 15, 15, 15, 4).unwrap();
        let lit = SubChunkLight::uniform(6, 15, 9).unwrap();
        let mut visited = Vec::new();
        let first = x.div_euclid(SUB_CHUNK_SIDE as i32);
        let region = light_region(&query, [2; 3], stamp, column, |key| {
            visited.push(key);
            match (key.x - first, key.y) {
                (0, -1) => Some(&dark),
                (1, 0) => Some(&lit),
                _ => None,
            }
        });
        assert_eq!(
            visited,
            [
                SubChunkKey::new(1, first, -1, -1),
                SubChunkKey::new(1, first, 0, -1),
                SubChunkKey::new(1, first + 1, -1, -1),
                SubChunkKey::new(1, first + 1, 0, -1),
            ]
        );
        assert_eq!(region.chunks.len(), 2);
        assert_eq!(region.sky_light, [13, 255, 0, 255, 255, 15, 255, 15]);
        assert_eq!(region.block_light, [0, 255, 4, 255, 255, 6, 255, 6]);

        let sky_only = TerrainLightQuery {
            channels: TerrainLightChannels::SKY,
            ..query
        };
        let region = light_region(&sky_only, [2; 3], stamp, column, |_| Some(&lit));
        assert_eq!(region.sky_light, [15; 8]);
        assert!(region.block_light.is_empty());
    }

    /// Every simulation flag maps to its own contract flag, so none is dropped.
    #[test]
    fn physics_flags_cover_every_simulation_flag() {
        let mut covered = 0;
        let mut seen = TerrainPhysicsFlags::empty();
        for (flag, contract) in PHYSICS_FLAGS {
            assert_eq!(flag.bits().count_ones(), 1);
            assert!(!seen.intersects(contract));
            covered |= flag.bits();
            seen |= contract;
        }
        assert_eq!(covered, BlockPhysicsFlags::KNOWN_BITS);
        assert_eq!(seen, TerrainPhysicsFlags::all());
    }
}

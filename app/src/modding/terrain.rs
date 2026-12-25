//! Samples terrain for terrain-authorized mods before their frame callbacks.
use std::sync::Arc;

use super::gameplay::GameplayContext;
use assets::NetworkIdMode;
use bevy::prelude::DetectChanges;
use client_extensions::modding::multi::ModHosts;
use client_interaction::movement::PhysicsCollisionRegistries;
use mod_host::{
    TerrainBlockState, TerrainCheck, TerrainChunkRevision, TerrainGeometry, TerrainPhysics,
    TerrainLightChannels, TerrainPhysicsFlags, TerrainQuery, TerrainReadError, TerrainRefresh,
    TerrainRegion, TerrainShape, TerrainShapeBinding, TerrainShapeOverride, TerrainStamp,
    TerrainSurfaceResponse,
};
use sim::{BlockPhysicsFlags, PaletteWorld, SurfaceResponse};
use world::{ChunkKey, ChunkStore};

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
/// round-robin cursor across every mod's subscriptions and the scans behind block searches.
#[derive(Default)]
pub(super) struct TerrainSampling {
    sampler: sim::TerrainSampler,
    descriptors: mod_host::TerrainDescriptors,
    scheduler: mod_host::TerrainScheduler,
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

/// This frame's world, with the scratch that samples it.
struct Source<'a> {
    store: &'a ChunkStore,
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
            store: authority.terrain(),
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
    fn region(
        &mut self,
        sample: sim::TerrainSample,
        min: [i32; 3],
        size: [u8; 3],
        light: TerrainLightChannels,
    ) -> TerrainRefresh {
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
        let (sky_light, block_light) = light_cells(min, size, &sample.loaded, light, |position| {
            self.stream
                .solved_light_at(position.map(|value| value as f32 + 0.5))
        });
        let light_generation = light.contains(TerrainLightChannels::SKY)
            || light.contains(TerrainLightChannels::BLOCK);
        TerrainRefresh::Replace(Box::new(TerrainRegion {
            stamp: self.stamp(),
            chunks: sample
                .columns
                .iter()
                .map(|column| TerrainChunkRevision {
                    x: column.x,
                    z: column.z,
                    revision: column.revision,
                    light: if light_generation {
                        self.stream.column_light_generation(ChunkKey::new(
                            self.observation.dimension,
                            column.x,
                            column.z,
                        ))
                    } else {
                        None
                    },
                })
                .collect(),
            layer_count: sample.layer_count,
            loaded: sample.loaded,
            states: sample.states,
            sky_light,
            block_light,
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
        }))
    }
}

impl mod_host::TerrainSource for Source<'_> {
    /// Current when the session, dimension, registry and every column read are unchanged.
    fn check(&mut self, query: &TerrainQuery, retained: Option<&TerrainRegion>) -> TerrainCheck {
        let position = self.observation.position;
        let size = match mod_host::terrain_query_size(query, [position.0, position.1, position.2]) {
            Ok(size) => size,
            Err(error) => return TerrainCheck::Failed(error),
        };
        let stamp = self.stamp();
        let light = retained.is_some_and(|region| {
            !region.sky_light.is_empty() || !region.block_light.is_empty()
        });
        let current = retained.is_some_and(|region| {
            (
                region.stamp.session,
                region.stamp.dimension,
                region.stamp.registry,
            ) == (stamp.session, stamp.dimension, stamp.registry)
                && region.chunks.iter().all(|chunk| {
                    let key = ChunkKey::new(stamp.dimension, chunk.x, chunk.z);
                    self.store
                        .collision_revision(key)
                        .map(|value| value.revision)
                        == chunk.revision
                        && (!light
                            || chunk.light == self.stream.column_light_generation(key))
                })
        });
        if current {
            return TerrainCheck::Current;
        }
        TerrainCheck::Stale {
            cells: size.iter().map(|&side| usize::from(side)).product(),
        }
    }

    fn sample(&mut self, query: &TerrainQuery) -> TerrainRefresh {
        let position = self.observation.position;
        let size = match mod_host::terrain_query_size(query, [position.0, position.1, position.2]) {
            Ok(size) => size,
            Err(error) => return TerrainRefresh::Failed(error),
        };
        let geometry = sim::TerrainGeometry {
            collision: query.geometry.contains(TerrainGeometry::COLLISION),
            selection: query.geometry.contains(TerrainGeometry::SELECTION),
        };
        let registry = self.registries.registry(self.mode);
        let world = PaletteWorld::new(
            self.store,
            registry,
            self.observation.dimension,
            Default::default(),
        );
        let min = [query.min.x, query.min.y, query.min.z];
        match self
            .sampler
            .sample(&world, min, size, geometry, mod_api::MAX_TERRAIN_BOXES)
        {
            Ok(sample) => self.region(sample, min, size, query.light),
            Err(sim::TerrainSampleError::OutOfRange) => {
                TerrainRefresh::Failed(TerrainReadError::OutOfRange)
            }
            Err(_) => TerrainRefresh::Failed(TerrainReadError::LimitExceeded),
        }
    }
}

/// Per-cell sky and block light in cell order; 255 marks a cell not loaded or not solved.
fn light_cells(
    min: [i32; 3],
    size: [u8; 3],
    loaded: &[u64],
    channels: TerrainLightChannels,
    mut light_at: impl FnMut([i32; 3]) -> Option<(u8, u8)>,
) -> (Vec<u8>, Vec<u8>) {
    let [sx, sy, sz] = size.map(usize::from);
    let cells = sx * sy * sz;
    let sky = channels.contains(TerrainLightChannels::SKY);
    let block = channels.contains(TerrainLightChannels::BLOCK);
    let (mut sky_light, mut block_light) = (Vec::new(), Vec::new());
    if !sky && !block {
        return (sky_light, block_light);
    }
    if sky {
        sky_light.reserve(cells);
    }
    if block {
        block_light.reserve(cells);
    }
    for x in 0..sx {
        for z in 0..sz {
            for y in 0..sy {
                let cell = ((x * sz) + z) * sy + y;
                let known = loaded
                    .get(cell / 64)
                    .is_some_and(|word| word & (1 << (cell % 64)) != 0);
                let light = known
                    .then(|| {
                        light_at([
                            min[0] + x as i32,
                            min[1] + y as i32,
                            min[2] + z as i32,
                        ])
                    })
                    .flatten();
                if sky {
                    sky_light.push(light.map_or(u8::MAX, |light| light.1));
                }
                if block {
                    block_light.push(light.map_or(u8::MAX, |light| light.0));
                }
            }
        }
    }
    (sky_light, block_light)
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
            SurfaceResponse::None | SurfaceResponse::Geyser | SurfaceResponse::Carpet => {
                TerrainSurfaceResponse::None
            }
            SurfaceResponse::Slime => TerrainSurfaceResponse::Slime,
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

    /// Light follows cell order, and unloaded or unsolved cells read 255.
    #[test]
    fn light_cells_cover_loaded_cells_in_cell_order() {
        let loaded = [0b1011_u64];
        let mut asked = Vec::new();
        let channels = TerrainLightChannels::SKY | TerrainLightChannels::BLOCK;
        let (sky, block) =
            light_cells([10, 60, 20], [2, 2, 1], &loaded, channels, |position| {
                asked.push(position);
                match position {
                    [10, 60, 20] => Some((5, 12)),
                    [10, 61, 20] => Some((0, 15)),
                    [11, 61, 20] => Some((3, 7)),
                    _ => None,
                }
            });
        assert_eq!(asked, vec![[10, 60, 20], [10, 61, 20], [11, 61, 20]]);
        assert_eq!(sky, vec![12, 15, u8::MAX, 7]);
        assert_eq!(block, vec![5, 0, u8::MAX, 3]);
    }

    /// An unrequested channel costs nothing and reads no light.
    #[test]
    fn light_cells_skip_unrequested_channels() {
        let (sky, block) = light_cells(
            [0; 3],
            [1, 1, 1],
            &[1],
            TerrainLightChannels::empty(),
            |_| panic!("no channel was requested"),
        );
        assert!(sky.is_empty() && block.is_empty());
    }
}

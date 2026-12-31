use chunk_pipeline::WorldStream;
use client_world::ActorFluidProbe;
use sim::{
    Aabb, BlockPhysicsFacts, CollisionWorld, Vec3, WorldQueryError, sample_actor_liquid_submersion,
    sample_actor_liquids,
};

use crate::observations::CollisionLookup;

/// Shares the breathing cell between the body and eye probes of one immutable world read.
/// Larger stacks and failed visits fall back to the original palette query.
struct ProbeWorld<'a> {
    world: &'a sim::PaletteWorld<'a>,
    eye: [i32; 3],
    layers: std::cell::Cell<Option<(BlockPhysicsFacts, Option<BlockPhysicsFacts>)>>,
}

impl CollisionWorld for ProbeWorld<'_> {
    fn collision_boxes(
        &self,
        query: Aabb,
    ) -> Result<sim::CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        self.world.collision_boxes(query)
    }

    fn visit_block_materials(
        &self,
        block: [i32; 3],
        visitor: &mut dyn FnMut(BlockPhysicsFacts),
    ) -> Result<(), WorldQueryError> {
        if block != self.eye {
            return self.world.visit_block_materials(block, visitor);
        }
        if let Some((first, second)) = self.layers.get() {
            visitor(first);
            if let Some(second) = second {
                visitor(second);
            }
            return Ok(());
        }
        let mut layers = [None; 2];
        let mut count = 0;
        self.world.visit_block_materials(block, &mut |facts| {
            if count < layers.len() {
                layers[count] = Some(facts);
            }
            count += 1;
            visitor(facts);
        })?;
        if count <= layers.len() {
            self.layers.set(layers[0].map(|first| (first, layers[1])));
        }
        Ok(())
    }
}

#[derive(PartialEq)]
struct FluidTerrain {
    generation: (u64, u64),
    dimension: i32,
    content: u64,
    collision: u64,
    registry: sim::CollisionRegistryIdentity,
    mode: assets::NetworkIdMode,
}

struct FluidSample {
    probe: ActorFluidProbe,
    contact: (bool, bool),
    submerged: bool,
    seen: bool,
}

/// Keeps successful probes for the last tick's actors in one terrain snapshot.
#[derive(Default)]
pub struct ActorFluidSampler {
    terrain: Option<FluidTerrain>,
    complete_revision: Option<u64>,
    samples: std::collections::HashMap<u64, FluidSample>,
    fluids: Vec<(u64, bool, bool)>,
    breathing: Vec<(u64, bool)>,
    #[cfg(test)]
    sampled: usize,
}

impl ActorFluidSampler {
    /// Samples body contact and breathing submersion, keeping each previous value on errors.
    pub fn sample(&mut self, stream: &mut WorldStream, collisions: &dyn CollisionLookup) {
        if stream.authority().needs_actor_block_tags() {
            stream.set_actor_block_tags(collisions.actor_block_tags(stream));
        }
        self.fluids.clear();
        self.breathing.clear();
        let mode = stream.network_id_mode();
        let registry = collisions.registry(mode);
        let terrain = FluidTerrain {
            generation: stream.terrain_generation(),
            dimension: stream.current_dimension(),
            content: stream.collision_store().content_revision(),
            collision: stream.collision_store().collision_generation(),
            registry: registry.identity(),
            mode,
        };
        let authority = stream.authority();
        if self.terrain.as_ref() != Some(&terrain) {
            self.terrain = Some(terrain);
            self.samples.clear();
        } else if self.complete_revision == Some(authority.actor_store_revision()) {
            return;
        }
        let world = sim::PaletteWorld::new(
            stream.collision_store(),
            registry,
            stream.current_dimension(),
            Default::default(),
        );
        let mut complete = true;
        for probe in authority.actor_fluid_probes() {
            let id = probe.runtime_id;
            // The eye is derived entirely from the bounds. A reused ID can still need
            // both writes, so compare against the live actor even on a cache hit.
            let (contact, submerged) = if let Some(sample) = self.samples.get_mut(&id)
                && sample.probe == probe
            {
                sample.seen = true;
                (Some(sample.contact), Some(sample.submerged))
            } else {
                #[cfg(test)]
                {
                    self.sampled += 1;
                }
                let result = sample_probe(&world, probe);
                if let (Some(contact), Some(submerged)) = result {
                    self.samples.insert(
                        id,
                        FluidSample {
                            probe,
                            contact,
                            submerged,
                            seen: true,
                        },
                    );
                } else {
                    complete = false;
                }
                result
            };
            let status = &authority
                .actor(id)
                .expect("probe belongs to a live actor")
                .status;
            if let Some((water, lava)) = contact
                && status.fluid != contact
            {
                self.fluids.push((id, water, lava));
            }
            if let Some(value) = submerged
                && status.breathing_submerged != submerged
            {
                self.breathing.push((id, value));
            }
        }
        self.samples
            .retain(|_, sample| std::mem::take(&mut sample.seen));
        if !self.fluids.is_empty() {
            stream.set_actor_fluids(&self.fluids);
        }
        if !self.breathing.is_empty() {
            stream.set_actor_breathing_liquids(&self.breathing);
        }
        self.complete_revision = complete.then(|| stream.authority().actor_store_revision());
    }
}

/// Preserve each successful result independently when the other probe crosses missing terrain.
fn sample_probe(
    world: &sim::PaletteWorld<'_>,
    probe: ActorFluidProbe,
) -> (Option<(bool, bool)>, Option<bool>) {
    let vector = |[x, y, z]: [f32; 3]| Vec3::new(f64::from(x), f64::from(y), f64::from(z));
    let bounds = Aabb::new(vector(probe.min), vector(probe.max));
    let eye = probe.breathing_point();
    let world = ProbeWorld {
        world,
        eye: eye.map(|v| v.floor() as i32),
        layers: Default::default(),
    };
    (
        sample_actor_liquids(&world, bounds).ok(),
        sample_actor_liquid_submersion(&world, vector(eye)).ok(),
    )
}

/// Samples bed headings before frame presentation, including frames without an actor tick.
pub fn sample_actor_bed_rotations(stream: &mut WorldStream, collisions: &dyn CollisionLookup) {
    let points = stream.authority().actor_bed_sample_points();
    if points.is_empty() {
        return;
    }
    let mode = stream.network_id_mode();
    let world = sim::PaletteWorld::new(
        stream.collision_store(),
        collisions.registry(mode),
        stream.current_dimension(),
        Default::default(),
    );
    let beds: Vec<_> = points
        .into_iter()
        .filter_map(|(runtime_id, block)| {
            Some((
                runtime_id,
                sampled_bed_rotation(&world, collisions, mode, block)?,
            ))
        })
        .collect();
    stream.set_actor_bed_rotations(&beds);
}

/// Resolves the shared bed-direction state for camera and actor sampling.
fn sampled_bed_rotation(
    world: &sim::PaletteWorld<'_>,
    collisions: &dyn CollisionLookup,
    mode: assets::NetworkIdMode,
    bed: [i32; 3],
) -> Option<f32> {
    let runtime = world.primary_runtime_id(bed).ok()?;
    collisions.bed_rotation_degrees(mode, runtime)
}

#[cfg(test)]
#[path = "actor_sampling/tests.rs"]
mod fluid_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// Fails if an empty sleeper set tries to borrow or sample the world registry.
    struct NoBedQueries;

    impl CollisionLookup for NoBedQueries {
        /// No sleeper means no registry borrow is needed.
        fn registry(&self, _: assets::NetworkIdMode) -> &sim::CollisionRegistry {
            panic!("an empty sleeper set must not query the registry")
        }

        /// No sleeper means no heading lookup is needed.
        fn bed_rotation_degrees(&self, _: assets::NetworkIdMode, _: u32) -> Option<f32> {
            panic!("an empty sleeper set must not query bed facts")
        }

        /// Bed sampling does not need block names.
        fn block_identifier(&self, _: assets::NetworkIdMode, _: u32) -> Option<&str> {
            panic!("bed sampling must not query block names")
        }
    }

    #[test]
    fn no_sleepers_skip_registry_and_terrain_queries() {
        let mut stream = WorldStream::new(protocol::WorldBootstrap {
            local_player_unique_id: 1,
            local_player_runtime_id: 1,
            dimension: 0,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
            block_network_ids_are_hashes: false,
        });
        sample_actor_bed_rotations(&mut stream, &NoBedQueries);
    }
}

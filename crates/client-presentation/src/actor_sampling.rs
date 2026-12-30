use chunk_pipeline::WorldStream;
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

/// Retains result storage across actor ticks; each tick replaces all pending samples.
#[derive(Default)]
pub struct ActorFluidSampler {
    fluids: Vec<(u64, bool, bool)>,
    breathing: Vec<(u64, bool)>,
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
        let world = sim::PaletteWorld::new(
            stream.collision_store(),
            collisions.registry(mode),
            stream.current_dimension(),
            Default::default(),
        );
        let vector = |[x, y, z]: [f32; 3]| Vec3::new(f64::from(x), f64::from(y), f64::from(z));
        for probe in stream.authority().actor_fluid_probes() {
            let bounds = Aabb::new(vector(probe.min), vector(probe.max));
            let eye = probe.breathing_point();
            let world = ProbeWorld {
                world: &world,
                eye: eye.map(|v| v.floor() as i32),
                layers: Default::default(),
            };
            // Keep the previous sample when a probe crosses unavailable chunk data.
            if let Ok((water, lava)) = sample_actor_liquids(&world, bounds) {
                self.fluids.push((probe.runtime_id, water, lava));
            }
            if let Ok(submerged) = sample_actor_liquid_submersion(&world, vector(eye)) {
                self.breathing.push((probe.runtime_id, submerged));
            }
        }
        stream.set_actor_fluids(&self.fluids);
        stream.set_actor_breathing_liquids(&self.breathing);
    }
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

//! Converts each immutable actor collider snapshot once for movement and replay.

use std::sync::{Arc, Mutex};

use client_world::ActorCollider;

#[derive(Debug)]
struct ConvertedSnapshot {
    source: Arc<[ActorCollider]>,
    colliders: Arc<[sim::ActorCollider]>,
}

/// Holds one conversion; source ownership prevents pointer reuse across actor-store resets.
#[derive(Debug, Default)]
pub struct MovementColliderCache(Mutex<Option<ConvertedSnapshot>>);

impl MovementColliderCache {
    /// Reuses converted storage until the actor owner publishes a different immutable source.
    pub fn snapshot(&self, source: Arc<[ActorCollider]>) -> Arc<[sim::ActorCollider]> {
        let mut cached = self.0.lock().expect("movement collider cache lock");
        if let Some(snapshot) = cached.as_ref()
            && Arc::ptr_eq(&snapshot.source, &source)
        {
            return Arc::clone(&snapshot.colliders);
        }
        let colliders = source
            .iter()
            .map(|collider| {
                let vector = |v: [f32; 3]| sim::Vec3::new(v[0].into(), v[1].into(), v[2].into());
                let (min, max) = collider.bounds;
                sim::ActorCollider {
                    bounds: sim::Aabb::new(vector(min), vector(max)),
                    collidable: collider.collidable,
                    stackable: collider.stackable,
                    falling_block: collider.falling_block,
                    ejection_limit: collider.ejection_limit,
                }
            })
            .collect();
        *cached = Some(ConvertedSnapshot { source, colliders });
        Arc::clone(
            &cached
                .as_ref()
                .expect("installed collider conversion")
                .colliders,
        )
    }
}

/// Measures how far each falling block can fall, so that the player meets it where its own next
/// tick takes it.
pub fn measure_falling_blocks(
    stream: &mut chunk_pipeline::WorldStream,
    registry: &sim::CollisionRegistry,
) {
    let mut blocks = stream.authority().falling_blocks().peekable();
    if blocks.peek().is_none() {
        return;
    }
    let world = sim::PaletteWorld::for_movement(
        stream.collision_store(),
        registry,
        stream.current_dimension(),
    );
    let rooms: Vec<_> = blocks
        .map(|block| {
            let corner = |v: [f32; 3]| sim::Vec3::new(v[0].into(), v[1].into(), v[2].into());
            let body = sim::Aabb::new(corner(block.bounds.0), corner(block.bounds.1));
            let room = sim::free_drop(&world, body, block.reach.into());
            (block.runtime, room)
        })
        .collect();
    for (runtime, room) in rooms {
        stream.set_fall_room(runtime, room);
    }
}

/// Borrows terrain and retains solid actor bounds and the floor under the current dimension
/// for prediction and correction replay.
pub fn collision_world<'a>(
    stream: &'a chunk_pipeline::WorldStream,
    registry: &'a sim::CollisionRegistry,
    cache: &MovementColliderCache,
) -> sim::PaletteWorld<'a> {
    let colliders = cache.snapshot(stream.authority().movement_actor_colliders());
    let dimension = stream.current_dimension();
    let world = sim::PaletteWorld::for_movement(stream.collision_store(), registry, dimension)
        .with_actor_colliders(colliders);
    match stream.dimension_range(dimension) {
        Some(range) => world.with_dimension_floor(range.base_sub_chunk_y.saturating_mul(16)),
        None => world,
    }
}

#[cfg(test)]
mod tests;

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

use super::*;

/// An immutable collision world retained for one prediction frame.
///
/// The retained terrain is shared between clones; each clone keeps its own simulation tick,
/// so replay can show piston arms at the progress of the tick it replays.
#[derive(Debug)]
pub struct CollisionSnapshot {
    data: Arc<SnapshotData>,
    tick: AtomicU64,
    pistons_settled: AtomicBool,
}

#[derive(Debug)]
struct SnapshotData {
    store: Arc<ChunkStore>,
    registry: CollisionRegistry,
    dimension: i32,
    unloaded_collision_barriers: bool,
    actor_colliders: Option<Arc<[ActorCollider]>>,
    dimension_bottom: Option<i32>,
}

impl Clone for CollisionSnapshot {
    fn clone(&self) -> Self {
        Self {
            data: Arc::clone(&self.data),
            tick: AtomicU64::new(self.tick.load(Ordering::Relaxed)),
            pistons_settled: AtomicBool::new(self.pistons_settled.load(Ordering::Relaxed)),
        }
    }
}

impl PartialEq for CollisionSnapshot {
    /// Snapshots are equal when they retain the same captured world.
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.data, &other.data)
    }
}

impl CollisionSnapshot {
    /// Keeps the original palette pages alive after updates or chunk unloads.
    /// Retains the world's simulation tick as well.
    pub(super) fn capture(world: &PaletteWorld<'_>) -> Self {
        Self {
            data: Arc::new(SnapshotData {
                store: world.store.collision_snapshot(),
                registry: world.registry.clone(),
                dimension: world.dimension,
                unloaded_collision_barriers: world.unloaded_collision_barriers,
                actor_colliders: world.actor_colliders.clone(),
                dimension_bottom: world.dimension_bottom,
            }),
            tick: AtomicU64::new(world.tick()),
            pistons_settled: AtomicBool::new(false),
        }
    }

    /// Borrows the ordinary palette adapter so replay uses the live query implementation.
    fn world(&self) -> PaletteWorld<'_> {
        let data = &self.data;
        let mut world = PaletteWorld::new(
            &data.store,
            &data.registry,
            data.dimension,
            Default::default(),
        );
        world.unloaded_collision_barriers = data.unloaded_collision_barriers;
        world.actor_colliders = data.actor_colliders.clone();
        world.dimension_bottom = data.dimension_bottom;
        world.begin_tick(self.tick.load(Ordering::Relaxed));
        if self.pistons_settled.load(Ordering::Relaxed) {
            world.settle_pistons();
        }
        world
    }
}

impl CollisionWorld for CollisionSnapshot {
    /// Checks the origin against the terrain retained by the prediction frame.
    fn ensure_movement_origin(&self, feet: Vec3) -> Result<(), WorldQueryError> {
        self.world().ensure_movement_origin(feet)
    }

    fn registry_identity(&self) -> CollisionRegistryIdentity {
        self.data.registry.identity()
    }

    fn begin_tick(&self, tick: u64) {
        self.tick.store(tick, Ordering::Relaxed);
        self.pistons_settled.store(false, Ordering::Relaxed);
    }

    fn settle_pistons(&self) {
        self.pistons_settled.store(true, Ordering::Relaxed);
    }

    fn piston_pushes(
        &self,
        query: Aabb,
        tick: u64,
    ) -> Result<Option<CollisionQuery<Vec<PistonPush>>>, WorldQueryError> {
        self.world().piston_pushes(query, tick)
    }

    fn liquid_current(
        &self,
        previous_pose: Aabb,
    ) -> Result<Option<CollisionQuery<Vec3>>, WorldQueryError> {
        self.world().liquid_current(previous_pose)
    }

    fn is_near_absent_column(&self, volume: Aabb) -> bool {
        self.world().is_near_absent_column(volume)
    }

    fn actor_ejection_limit(&self, mover: ActorMover, body: Aabb) -> [f32; 3] {
        self.world().actor_ejection_limit(mover, body)
    }

    fn is_one_way(&self, runtime_id: u64) -> bool {
        self.data.registry.is_one_way(runtime_id)
    }

    fn collision_boxes(&self, query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        self.world().collision_boxes(query)
    }

    fn collision_boxes_with_provenance(
        &self,
        query: Aabb,
    ) -> Result<CollisionQuery<Vec<ProvenancedCollider>>, WorldQueryError> {
        self.world().collision_boxes_with_provenance(query)
    }

    fn collision_boxes_for_boat(
        &self,
        query: Aabb,
    ) -> Result<CollisionQuery<Vec<ProvenancedCollider>>, WorldQueryError> {
        self.world().collision_boxes_for_boat(query)
    }

    fn collision_boxes_for_mover(
        &self,
        query: Aabb,
    ) -> Result<CollisionQuery<MoverColliders>, WorldQueryError> {
        self.world().collision_boxes_for_mover(query)
    }

    fn sample_layers(
        &self,
        block: [i32; 3],
        identity: &mut Option<WorldCollisionIdentity>,
    ) -> Result<PhysicsLayers, WorldQueryError> {
        self.world().sample_layers(block, identity)
    }

    fn may_have_surface(&self, bottom: [i32; 3], top: i32, surface: SurfaceResponse) -> bool {
        self.world().may_have_surface(bottom, top, surface)
    }

    fn block_physics(&self, block: [i32; 3]) -> Result<BlockPhysicsSample, WorldQueryError> {
        self.world().block_physics(block)
    }

    /// Uses the retained palette pages without constructing material-sample identities.
    fn visit_block_materials(
        &self,
        block: [i32; 3],
        visitor: &mut dyn FnMut(BlockPhysicsFacts),
    ) -> Result<(), WorldQueryError> {
        self.world().visit_block_materials(block, visitor)
    }

    fn primary_is_air(
        &self,
        block: [i32; 3],
    ) -> Result<Option<CollisionQuery<bool>>, WorldQueryError> {
        self.world().primary_is_air(block)
    }

    fn snapshot(&self) -> Option<CollisionSnapshot> {
        Some(self.clone())
    }
}

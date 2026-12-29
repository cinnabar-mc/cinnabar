use std::ops::ControlFlow;

use super::{section::SectionCache, *};

// Collision revision allocation starts at one; zero identifies an absent column.
const UNLOADED_BOUNDARY_REVISION: u64 = 0;
// Extend beyond valid i32 coordinates so f32-rounded queries overlap at both limits.
pub(super) const COLUMN_VERTICAL_LIMIT: f64 = -(i32::MIN as f64) * 2.0;
/// Blocks around a move in which a missing column changes how its collisions end.
const ABSENT_COLUMN_REACH: i32 = 8;
/// Blocks between a dimension's lowest block row and the top of the floor beneath it.
const DIMENSION_FLOOR_DEPTH: i32 = 40;

impl WorldCollisionIdentity {
    /// Whether the query reached a column that has not arrived, which movement meets as a
    /// solid barrier rather than its blocks.
    #[must_use]
    pub fn reaches_absent_columns(&self) -> bool {
        self.chunks
            .iter()
            .any(|revision| revision.revision == UNLOADED_BOUNDARY_REVISION)
    }
}

impl<'a> PaletteWorld<'a> {
    /// Keeps anchors in absent terrain blocked until their own feet region arrives.
    pub(super) fn require_movement_origin(&self, feet: Vec3) -> Result<(), WorldQueryError> {
        validate_collision_query(Aabb::new(feet, feet))?;
        let [x, y, z] = block_floor(feet)?;
        let section = SubChunkKey::new(self.dimension, x >> 4, y >> 4, z >> 4);
        if self.unloaded_collision_barriers && !self.store.is_sub_chunk_loaded(section) {
            return Err(WorldQueryError::UnloadedChunk(section.chunk()));
        }
        Ok(())
    }

    /// Borrows movement terrain with solid unloaded-column collision barriers.
    /// Prediction still waits for the column containing the player's feet.
    /// Partially received columns still require authoritative data for every queried section.
    #[must_use]
    pub fn for_movement(
        store: &'a ChunkStore,
        registry: &'a CollisionRegistry,
        dimension: i32,
    ) -> Self {
        let mut world = Self::new(store, registry, dimension, Default::default());
        world.unloaded_collision_barriers = true;
        world
    }

    /// Identifies an absent column without assigning it a loaded collision revision.
    pub(super) fn unloaded_boundary_revision(
        &self,
        chunk: ChunkKey,
    ) -> Option<ChunkCollisionRevision> {
        (self.unloaded_collision_barriers && self.store.collision_revision(chunk).is_none())
            .then_some(ChunkCollisionRevision {
                chunk,
                revision: UNLOADED_BOUNDARY_REVISION,
            })
    }

    /// Whether a column within [`ABSENT_COLUMN_REACH`] of `volume` stands as a barrier. A volume
    /// outside the world reaches none.
    pub(super) fn reaches_absent_column(&self, volume: Aabb) -> bool {
        let (Ok(min), Ok(max)) = (block_floor(volume.min), block_floor(volume.max)) else {
            return false;
        };
        self.columns_in([
            min.map(|axis| axis.saturating_sub(ABSENT_COLUMN_REACH)),
            max.map(|axis| axis.saturating_add(ABSENT_COLUMN_REACH)),
        ])
        .any(|chunk| self.unloaded_boundary_revision(chunk).is_some())
    }

    /// The solid column standing in for an absent `chunk`, when it meets `query`.
    fn unloaded_boundary_shape(&self, query: Aabb, chunk: ChunkKey) -> Option<Aabb> {
        self.unloaded_boundary_revision(chunk)?;
        let side = world::SUB_CHUNK_SIDE as f64;
        let x = f64::from(chunk.x) * side;
        let z = f64::from(chunk.z) * side;
        let shape = Aabb::new(
            Vec3::new(x, -COLUMN_VERTICAL_LIMIT, z),
            Vec3::new(x + side, COLUMN_VERTICAL_LIMIT, z + side),
        );
        shape.intersects(query).then_some(shape)
    }

    /// The solid floor under the dimension, when it meets `query`. Like vanilla, it only exists
    /// for queries whose top is below the dimension's lowest block row, spans the query's
    /// horizontal extent and ends [`DIMENSION_FLOOR_DEPTH`] blocks under that row.
    fn dimension_floor_shape(&self, query: Aabb) -> Option<Aabb> {
        let bottom = self.dimension_bottom?;
        if query.max.y >= f64::from(bottom) {
            return None;
        }
        let top = f64::from(bottom) - f64::from(DIMENSION_FLOOR_DEPTH);
        let shape = Aabb::new(
            Vec3::new(query.min.x, -COLUMN_VERTICAL_LIMIT, query.min.z),
            Vec3::new(query.max.x, top, query.max.z),
        );
        shape.intersects(query).then_some(shape)
    }

    /// The columns holding the inclusive block bounds, in ascending order.
    pub(super) fn columns_in(
        &self,
        [min, max]: [[i32; 3]; 2],
    ) -> impl Iterator<Item = ChunkKey> + use<> {
        let dimension = self.dimension;
        (min[0] >> 4..=max[0] >> 4).flat_map(move |x| {
            (min[2] >> 4..=max[2] >> 4).map(move |z| ChunkKey::new(dimension, x, z))
        })
    }

    /// Visits every collider a player meets: terrain, then solid actors.
    pub(super) fn visit_collision_instances(
        &self,
        query: Aabb,
        emit: &mut impl FnMut(CollisionInstance),
    ) -> Result<WorldCollisionIdentity, WorldQueryError> {
        let identity = self.visit_terrain_instances(query, emit)?;
        self.emit_actor_instances(ActorMover::Player, query, emit);
        Ok(identity)
    }

    /// Backs [`CollisionWorld::visit_colliders`] with the colliders and order of
    /// [`Self::visit_collision_instances`]. Blocks with static shapes allocate nothing.
    pub(super) fn visit_colliders_until(
        &self,
        query: Aabb,
        visitor: &mut dyn FnMut(Aabb) -> ControlFlow<()>,
    ) -> Result<(), WorldQueryError> {
        validate_collision_query(query)?;
        let mut flow = ControlFlow::Continue(());
        if query.min != query.max {
            let bounds = self.registry.query_bounds(query)?;
            for column in self.columns_in(bounds) {
                self.column_revision(column)?;
            }
            flow = self.scan_terrain(
                query,
                bounds,
                &mut |owner| self.column_revision(owner).map(|_| ()),
                &mut |instance| {
                    if instance.powder_snow {
                        ControlFlow::Continue(())
                    } else {
                        visitor(instance.shape)
                    }
                },
            )?;
        }
        if flow.is_continue() {
            let _ = self
                .actor_bounds(ActorMover::Player, query)
                .try_for_each(visitor);
        }
        Ok(())
    }

    /// Emits the terrain colliders of `query` and returns the scanned columns' identity;
    /// on error the instances already emitted must be discarded.
    pub(super) fn visit_terrain_instances(
        &self,
        query: Aabb,
        emit: &mut impl FnMut(CollisionInstance),
    ) -> Result<WorldCollisionIdentity, WorldQueryError> {
        validate_collision_query(query)?;
        if query.min == query.max {
            return WorldCollisionIdentity::new(self.registry.identity(), []);
        }
        let bounds = self.registry.query_bounds(query)?;
        let chunks = self.columns_in(bounds).collect::<Vec<_>>();
        let mut identity = self.identity_for_chunks(chunks.iter().copied())?;
        // Piston arm collision follows its owner's actor, which may sit outside the scan.
        let mut owner_columns = Vec::new();
        let _ = self.scan_terrain(
            query,
            bounds,
            &mut |column| {
                if !chunks.contains(&column) && !owner_columns.contains(&column) {
                    owner_columns.push(column);
                }
                Ok(())
            },
            &mut |instance| {
                emit(instance);
                ControlFlow::Continue(())
            },
        )?;
        if !owner_columns.is_empty() {
            identity = self.identity_for_chunks(chunks.iter().chain(&owner_columns).copied())?;
        }
        Ok(identity)
    }

    /// Shared emission core behind every public collision surface so their
    /// outputs structurally cannot diverge: one translated registry shape
    /// instance per (block, layer, shape) triple in block-scan order, each
    /// kept only when it intersects `query`. `bounds` are the query's owner cells, and
    /// `visit_owner` receives the column of each piston actor that places a scanned shape.
    /// A break from `emit` ends the scan and is returned.
    pub(super) fn scan_terrain(
        &self,
        query: Aabb,
        [min, max]: [[i32; 3]; 2],
        visit_owner: &mut impl FnMut(ChunkKey) -> Result<(), WorldQueryError>,
        emit: &mut impl FnMut(CollisionInstance) -> ControlFlow<()>,
    ) -> Result<ControlFlow<()>, WorldQueryError> {
        let unattributed = self
            .columns_in([min, max])
            .filter_map(|chunk| self.unloaded_boundary_shape(query, chunk))
            .chain(self.dimension_floor_shape(query));
        for shape in unattributed {
            if emit(CollisionInstance::unattributed(shape)).is_break() {
                return Ok(ControlFlow::Break(()));
            }
        }
        let carried = self.carried_blocks(min, max);
        for block in &carried {
            visit_owner(ChunkKey::new(
                self.dimension,
                block.piston[0] >> 4,
                block.piston[2] >> 4,
            ))?;
            if block.shape.intersects(query)
                && emit(CollisionInstance {
                    shape: block.shape,
                    block: Some(block.from),
                    runtime_id: Some(block.runtime_id),
                    cell_has_scaffolding: Some(false),
                    powder_snow: false,
                })
                .is_break()
            {
                return Ok(ControlFlow::Break(()));
            }
        }
        let mut section = SectionCache::default();
        // Consecutive scan columns share a chunk column; check its boundary state once.
        let mut column: Option<(ChunkKey, bool)> = None;
        for x in min[0]..=max[0] {
            for z in min[2]..=max[2] {
                let chunk = ChunkKey::new(self.dimension, x >> 4, z >> 4);
                let boundary = match column {
                    Some((cached, boundary)) if cached == chunk => boundary,
                    _ => {
                        let boundary = self.unloaded_boundary_revision(chunk).is_some();
                        column = Some((chunk, boundary));
                        boundary
                    }
                };
                if boundary {
                    continue;
                }
                for y in min[1]..=max[1] {
                    let block = [x, y, z];
                    if carried.iter().any(|carried| carried.from == block) {
                        continue;
                    }
                    let layers = self.layers_at(block, &mut section)?;
                    // Every shape of the cell carries its any-layer scaffolding fact. An unknown
                    // layer fails below in scan order, discarding the whole query.
                    let resolve = |id| (id, self.registry.physics(id));
                    let mut common = [(0, None); 2];
                    let extra;
                    let resolved = if layers.len() <= common.len() {
                        for (slot, id) in common.iter_mut().zip(layers.iter()) {
                            *slot = resolve(id);
                        }
                        &common[..layers.len()]
                    } else {
                        extra = layers.iter().map(resolve).collect::<Vec<_>>();
                        &extra[..]
                    };
                    let cell_has_scaffolding = resolved.iter().any(|(_, physics)| {
                        physics.is_some_and(|physics| {
                            physics.flags.contains(BlockPhysicsFlags::SCAFFOLDING)
                        })
                    });
                    for &(runtime_id, physics) in resolved {
                        let physics = physics
                            .ok_or(WorldQueryError::UnknownRuntimeId { runtime_id, block })?;
                        let shapes = self.block_collision_shapes(block, physics, query)?;
                        if let Some(owner) = self.collision_actor_owner(block, physics)? {
                            visit_owner(ChunkKey::new(
                                self.dimension,
                                owner[0] >> 4,
                                owner[2] >> 4,
                            ))?;
                        }
                        if shapes.is_empty() {
                            // Powder snow has no shape of its own; a mover-aware
                            // query decides whether its block box collides.
                            let cell = unit_block_box(block);
                            if physics.flags.contains(BlockPhysicsFlags::POWDER_SNOW)
                                && cell.intersects(query)
                                && emit(CollisionInstance {
                                    shape: cell,
                                    block: Some(block),
                                    runtime_id: Some(runtime_id),
                                    cell_has_scaffolding: Some(cell_has_scaffolding),
                                    powder_snow: true,
                                })
                                .is_break()
                            {
                                return Ok(ControlFlow::Break(()));
                            }
                            continue;
                        }
                        let offset = physics.shape_offset(block);
                        for shape in shapes.iter() {
                            let shape = shape.translated(offset);
                            if shape.intersects(query)
                                && emit(CollisionInstance {
                                    shape,
                                    block: Some(block),
                                    runtime_id: Some(runtime_id),
                                    cell_has_scaffolding: Some(cell_has_scaffolding),
                                    powder_snow: false,
                                })
                                .is_break()
                            {
                                return Ok(ControlFlow::Break(()));
                            }
                        }
                    }
                }
            }
        }
        for chunk in self.columns_in([min, max]) {
            for instance in self.full_height_instances(query, chunk) {
                if emit(instance).is_break() {
                    return Ok(ControlFlow::Break(()));
                }
            }
        }
        Ok(ControlFlow::Continue(()))
    }

    /// The boxes of the solid actors that block `mover` and meet `query`.
    pub(super) fn actor_bounds(
        &self,
        mover: ActorMover,
        query: Aabb,
    ) -> impl Iterator<Item = Aabb> + '_ {
        self.actor_colliders
            .iter()
            .flat_map(|all| all.iter())
            .filter(move |collider| collider.blocks(mover) && collider.bounds.intersects(query))
            .map(|collider| collider.bounds)
    }

    /// The boxes of the falling blocks that meet `query`, without the collidable ones that
    /// already block players on every side.
    pub(super) fn falling_blocks(&self, query: Aabb) -> impl Iterator<Item = Aabb> + '_ {
        self.actor_colliders
            .iter()
            .flat_map(|all| all.iter())
            .filter(move |collider| {
                collider.falling_block
                    && !collider.blocks(ActorMover::Player)
                    && collider.bounds.intersects(query)
            })
            .map(|collider| collider.bounds)
    }

    /// Emits the boxes of the solid actors that block `mover`.
    pub(super) fn emit_actor_instances(
        &self,
        mover: ActorMover,
        query: Aabb,
        emit: &mut impl FnMut(CollisionInstance),
    ) {
        for bounds in self.actor_bounds(mover, query) {
            emit(CollisionInstance::unattributed(bounds));
        }
    }
}

/// The unit box of one block cell.
fn unit_block_box(block: [i32; 3]) -> Aabb {
    let min = Vec3::new(
        f64::from(block[0]),
        f64::from(block[1]),
        f64::from(block[2]),
    );
    Aabb::new(min, Vec3::new(min.x + 1.0, min.y + 1.0, min.z + 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        MovementInput, MovementMode, PlayerState, SimulationError, Simulator, SneakProfile,
    };

    /// Builds an air registry and one authoritative column beside absent terrain.
    fn terrain() -> (ChunkStore, CollisionRegistry) {
        let mut registry = CollisionRegistry::new();
        registry.register(0, []).unwrap();
        let mut store = ChunkStore::new();
        store.mark_chunk_loaded(ChunkKey::new(0, 0, 0)).unwrap();
        (store, registry)
    }

    #[test]
    fn geyser_palette_checks_cross_sections_and_keep_snapshot_contents() {
        let (mut store, mut registry) = terrain();
        registry
            .register_physics(
                7,
                [],
                0.6,
                1.0,
                1.0,
                0.0,
                BlockPhysicsFlags::default(),
                SurfaceResponse::Geyser,
            )
            .unwrap();
        let dry = PaletteWorld::for_movement(&store, &registry, 0)
            .snapshot()
            .unwrap();
        store
            .update_block(
                SubChunkKey::new(0, 0, -1, 0),
                world::BlockUpdate::new(8, 15, 8, 0, 7),
                0,
            )
            .unwrap();
        let world = PaletteWorld::for_movement(&store, &registry, 0);
        let surface = SurfaceResponse::Geyser;
        assert!(!dry.may_have_surface([8, -1, 8], 22, surface));
        assert!(!world.may_have_surface([8, 0, 8], 22, surface));
        assert!(world.may_have_surface([8, -1, 8], 22, surface));
        assert!(
            world
                .snapshot()
                .unwrap()
                .may_have_surface([8, -1, 8], 22, surface)
        );
    }

    #[test]
    fn repeated_layer_reads_share_the_identity_and_keep_both_layers_inline() {
        let (mut store, mut registry) = terrain();
        registry.register(1, []).unwrap();
        registry.register(2, []).unwrap();
        let key = SubChunkKey::new(0, 0, 0, 0);
        for layer in 0..2 {
            store
                .update_block(key, world::BlockUpdate::new(8, 8, 8, layer, layer + 1), 0)
                .unwrap();
            let world = PaletteWorld::for_movement(&store, &registry, 0);
            let expected = world.block_physics([8; 3]).unwrap();
            let mut identity = Some(expected.identity.clone());
            let (layers, allocations) =
                test_alloc::count(|| world.sample_layers([8; 3], &mut identity).unwrap());
            assert_eq!(allocations, 0);
            assert_eq!(layers.as_ref(), expected.layers.as_ref());
            assert_eq!(identity, Some(expected.identity));
        }
    }

    #[test]
    fn secondary_scaffolding_annotates_the_primary_shape_without_changing_scan_order() {
        let (mut store, mut registry) = terrain();
        registry.register(1, [unit_block_box([0; 3])]).unwrap();
        registry
            .register_physics(
                2,
                [],
                0.6,
                1.0,
                1.0,
                0.0,
                BlockPhysicsFlags::SCAFFOLDING,
                SurfaceResponse::None,
            )
            .unwrap();
        let key = SubChunkKey::new(0, 0, 0, 0);
        store
            .update_sub_chunk_blocks(
                key,
                &[
                    world::BlockUpdate::new(8, 8, 8, 0, 1),
                    world::BlockUpdate::new(8, 8, 8, 1, 2),
                ],
                0,
            )
            .unwrap();
        let world = PaletteWorld::for_movement(&store, &registry, 0);
        let mut hits = Vec::new();
        let result = world
            .scan_terrain(
                unit_block_box([8; 3]),
                [[8; 3]; 2],
                &mut |_| Ok(()),
                &mut |hit| {
                    hits.push((hit.runtime_id, hit.cell_has_scaffolding));
                    ControlFlow::Continue(())
                },
            )
            .unwrap();
        assert!(result.is_continue());
        assert_eq!(hits, [(Some(1), Some(true))]);
    }

    /// The overworld's lowest block row, which puts its floor top at Y -104.
    const OVERWORLD_BOTTOM: i32 = -64;

    #[test]
    fn dimension_floor_spans_queries_entirely_below_the_dimension() {
        let (store, registry) = terrain();
        let world =
            PaletteWorld::for_movement(&store, &registry, 0).with_dimension_floor(OVERWORLD_BOTTOM);
        let query = Aabb::new(Vec3::new(7.7, -104.5, 7.7), Vec3::new(8.3, -102.7, 8.3));
        let boxes = world.collision_boxes(query).unwrap();
        assert_eq!(boxes.value.len(), 1);
        let floor = boxes.value[0];
        assert_eq!(floor.max.y, -104.0);
        assert_eq!([floor.min.x, floor.min.z], [query.min.x, query.min.z]);
        assert_eq!([floor.max.x, floor.max.z], [query.max.x, query.max.z]);
        assert!(floor.min.y <= COLLISION_QUERY_COORDINATE_RANGE[0]);
        let provenance = world.collision_boxes_with_provenance(query).unwrap();
        assert_eq!(provenance.value[0].block, None);
        assert_eq!(provenance.value[0].runtime_id, None);
        assert_eq!(
            world.snapshot().unwrap().collision_boxes(query).unwrap(),
            boxes
        );
    }

    #[test]
    fn dimension_floor_is_absent_when_the_query_reaches_the_dimension_or_no_floor_is_set() {
        let (store, registry) = terrain();
        let floored =
            PaletteWorld::for_movement(&store, &registry, 0).with_dimension_floor(OVERWORLD_BOTTOM);
        let reaching = Aabb::new(Vec3::new(7.7, -110.0, 7.7), Vec3::new(8.3, -64.0, 8.3));
        assert!(floored.collision_boxes(reaching).unwrap().value.is_empty());
        let below = Aabb::new(Vec3::new(7.7, -104.5, 7.7), Vec3::new(8.3, -102.7, 8.3));
        let unfloored = PaletteWorld::for_movement(&store, &registry, 0);
        assert!(unfloored.collision_boxes(below).unwrap().value.is_empty());
        assert!(
            unfloored
                .snapshot()
                .unwrap()
                .collision_boxes(below)
                .unwrap()
                .value
                .is_empty()
        );
    }

    #[test]
    fn falling_players_land_on_the_floor_forty_blocks_below_the_dimension() {
        let (store, registry) = terrain();
        let world =
            PaletteWorld::for_movement(&store, &registry, 0).with_dimension_floor(OVERWORLD_BOTTOM);
        let mut state = PlayerState::new(Vec3::new(8.0, -103.9, 8.0));
        state.velocity.y = -0.5;
        let result = Simulator::default()
            .tick(
                &mut state,
                MovementInput::default(),
                &world.snapshot().unwrap(),
            )
            .unwrap();
        assert!(result.on_ground);
        assert!(result.collisions.y);
        assert_eq!(state.position.y, -104.0);
    }

    /// Getting off beside a column that has not arrived places no one until it does, whatever
    /// the rider's height.
    #[test]
    fn a_dismount_beside_an_absent_column_waits_for_it() {
        let (store, registry) = terrain();
        let world = PaletteWorld::for_movement(&store, &registry, 0);
        let dismount = |x| crate::Dismount {
            vehicle: Vec3::new(x, 80.0, 8.5),
            vehicle_motion: Vec3::ZERO,
            seat: Vec3::new(x, 80.0, 8.5),
            seated: Vec3::new(x, 80.0, 8.5),
            rider_width: crate::PLAYER_WIDTH,
            rider_height: crate::PLAYER_HEIGHT,
        };
        assert!(dismount(8.5).exit_position(&world).is_some());
        assert_eq!(dismount(15.5).exit_position(&world), None);
        let giant = crate::Dismount {
            rider_height: 2.0 * crate::MAX_COLLISION_QUERY_EXTENT,
            ..dismount(8.5)
        };
        assert!(giant.exit_position(&world).is_some(), "a giant gets off");
    }

    const STONE: u32 = 1;
    const SLAB: u32 = 2;

    /// Ground whose top is Y 11, in a column holding only the section below Y 16.
    fn ground_section() -> (ChunkStore, CollisionRegistry) {
        let (_, mut registry) = terrain();
        let shape = |height| Aabb::new(Vec3::ZERO, Vec3::new(1.0, height, 1.0));
        registry.register(STONE, [shape(1.0)]).unwrap();
        registry.register(SLAB, [shape(0.5)]).unwrap();
        let mut store = ChunkStore::new();
        store
            .mark_sub_chunk_loaded(SubChunkKey::new(0, 0, 0, 0))
            .unwrap();
        for x in 0..16 {
            for z in 0..16 {
                place(&mut store, [x, 10, z], STONE);
            }
        }
        (store, registry)
    }

    /// Places a block in the column at the origin.
    fn place(store: &mut ChunkStore, [x, y, z]: [u8; 3], runtime_id: u32) {
        let section = SubChunkKey::new(0, 0, i32::from(y / 16), 0);
        let update = world::BlockUpdate::new(x, y % 16, z, 0, runtime_id);
        store.update_block(section, update, 0).unwrap();
    }

    /// Where the feet of a rider `height` tall land when it gets off a still boat at `y` over
    /// the middle of the column.
    fn exit_feet(
        store: &ChunkStore,
        registry: &CollisionRegistry,
        y: f64,
        height: f64,
    ) -> Option<[f32; 3]> {
        let [x, y, z] = crate::Dismount {
            vehicle: Vec3::new(8.5, y + 0.375, 8.5),
            vehicle_motion: Vec3::ZERO,
            seat: Vec3::new(8.5, y, 8.5),
            seated: Vec3::new(8.5, y, 8.5),
            rider_width: crate::PLAYER_WIDTH,
            rider_height: height,
        }
        .exit_position(&PaletteWorld::for_movement(store, registry, 0))?;
        Some([x, y - crate::PLAYER_NETWORK_OFFSET, z])
    }

    fn assert_near(actual: Option<[f32; 3]>, expected: [f32; 3]) {
        let near = actual.is_some_and(|actual| {
            (0..3).all(|axis| (actual[axis] - expected[axis]).abs() < 1.0e-4)
        });
        assert!(near, "{actual:?} != {expected:?}");
    }

    /// Sections of a column arrive one by one. While the one above a ledge to the north is
    /// missing, the rider waits instead of taking the ledge for blocked and going south.
    #[test]
    fn a_dismount_waits_for_the_section_its_head_reaches() {
        let (mut store, registry) = ground_section();
        place(&mut store, [8, 12, 7], STONE);
        place(&mut store, [8, 13, 7], SLAB);
        assert_eq!(exit_feet(&store, &registry, 12.0, 2.7), None);
        store
            .mark_sub_chunk_loaded(SubChunkKey::new(0, 0, 1, 0))
            .unwrap();
        assert_near(exit_feet(&store, &registry, 12.0, 2.7), [8.5, 13.501, 7.5]);
    }

    /// A rider taller than one collision query stands beside its vehicle on clear ground, and a
    /// block high up its box still sends it to another side.
    #[test]
    fn a_rider_taller_than_a_query_finds_the_ground_beside_it() {
        let (mut store, registry) = ground_section();
        store.mark_chunk_loaded(ChunkKey::new(0, 0, 0)).unwrap();
        let tall = 2.0 * crate::MAX_COLLISION_QUERY_EXTENT;
        for height in [tall, f64::from(f32::MAX)] {
            assert_near(
                exit_feet(&store, &registry, 11.0, height),
                [8.5, 11.001, 7.5],
            );
        }
        place(&mut store, [8, 211, 7], STONE);
        assert_near(exit_feet(&store, &registry, 11.0, tall), [8.5, 11.001, 9.5]);
    }

    #[test]
    fn unloaded_boundaries_block_travel_past_the_previous_vertical_limits() {
        let (store, registry) = terrain();
        let world = PaletteWorld::for_movement(&store, &registry, 0);
        for y in [-100_002.0, 100_001.0] {
            let query = Aabb::new(Vec3::new(15.5, y, 7.5), Vec3::new(16.5, y + 1.0, 8.5));
            let boxes = world.collision_boxes(query).unwrap();
            assert_eq!(boxes.value.len(), 1);
            assert!(boxes.value[0].intersects(query));
            assert!(world.block_physics([16, y as i32, 8]).is_ok());
        }
    }

    /// Column 0 is present and column 1, from X=16, is not.
    #[test]
    fn a_missing_column_is_near_within_eight_blocks_of_a_move() {
        let (mut store, registry) = terrain();
        for x in -1..=0 {
            for z in -1..=1 {
                store.mark_chunk_loaded(ChunkKey::new(0, x, z)).unwrap();
            }
        }
        let near = |world: &PaletteWorld<'_>, x: f64| {
            world.is_near_absent_column(Aabb::new(
                Vec3::new(x - 0.3, 80.0, 7.5),
                Vec3::new(x, 82.0, 8.1),
            ))
        };
        let movement = PaletteWorld::for_movement(&store, &registry, 0);
        assert!(!near(&movement, 7.9));
        assert!(near(&movement, 8.0));
        let other = PaletteWorld::new(&store, &registry, 0, Default::default());
        assert!(!near(&other, 8.0));
    }

    #[test]
    fn flight_boundary_has_absence_identity_and_no_invented_block_provenance() {
        let (store, registry) = terrain();
        let query = Aabb::new(Vec3::new(15.5, 80.0, 7.5), Vec3::new(16.5, 82.0, 8.5));
        let flight = PaletteWorld::for_movement(&store, &registry, 0);
        let boxes = flight.collision_boxes_with_provenance(query).unwrap();
        assert_eq!(boxes.value.len(), 1);
        assert_eq!(boxes.value[0].block, None);
        assert_eq!(boxes.value[0].runtime_id, None);
        assert_eq!(boxes.value[0].aabb.min.x, world::SUB_CHUNK_SIDE as f64);
        assert!(boxes.identity.chunks.iter().any(
            |revision| revision.chunk.x == 1 && revision.revision == UNLOADED_BOUNDARY_REVISION
        ));
        assert!(!store.is_chunk_loaded(ChunkKey::new(0, 1, 0)));
        assert!(
            PaletteWorld::new(&store, &registry, 0, Default::default())
                .collision_boxes(query)
                .is_err()
        );
    }

    #[test]
    fn absent_occupied_columns_pause_prediction_and_retained_snapshots() {
        for position in [
            Vec3::new(24.0, 80.0, 8.0),
            Vec3::new(16.125, 80.0, 8.0),
            Vec3::new(-0.125, 80.0, 8.0),
            Vec3::new(8.0, 80.0, 16.125),
        ] {
            for mode in [MovementMode::Walking, MovementMode::Flying] {
                let (mut store, registry) = terrain();
                let world = PaletteWorld::for_movement(&store, &registry, 0);
                let snapshot = world.snapshot().unwrap();
                let chunk = ChunkKey::new(
                    0,
                    position.x.floor() as i32 >> 4,
                    position.z.floor() as i32 >> 4,
                );
                let mut state = PlayerState::new(position);
                state.velocity = Vec3::new(0.25, -0.5, 0.0);
                let anchor = state.clone();
                let input = MovementInput {
                    mode,
                    forward: 1.0,
                    ..Default::default()
                };
                let simulator = Simulator::default();
                assert!(matches!(
                    simulator.tick(&mut state, input, &world),
                    Err(SimulationError::World(WorldQueryError::UnloadedChunk(key))) if key == chunk
                ));
                assert_eq!(state, anchor);
                assert_eq!(
                    simulator.movement_environment(
                        position,
                        mode,
                        false,
                        SneakProfile::Current,
                        &world
                    ),
                    Err(WorldQueryError::UnloadedChunk(chunk))
                );
                store.mark_chunk_loaded(chunk).unwrap();
                assert!(matches!(
                    simulator.tick(&mut state, input, &snapshot),
                    Err(SimulationError::World(WorldQueryError::UnloadedChunk(key))) if key == chunk
                ));
                assert_eq!(state, anchor);
                simulator
                    .tick(
                        &mut state,
                        input,
                        &PaletteWorld::for_movement(&store, &registry, 0),
                    )
                    .unwrap();
                assert_eq!(state.tick, anchor.tick + 1);
            }
        }
    }

    #[test]
    fn unloaded_boundaries_cover_the_supported_vertical_query_range() {
        let (store, registry) = terrain();
        let world = PaletteWorld::for_movement(&store, &registry, 0);
        let snapshot = world.snapshot().unwrap();
        let [min_coordinate, max_coordinate] = COLLISION_QUERY_COORDINATE_RANGE;
        // Owner-cell scans use f32 arithmetic, so the endpoint faces must stay
        // inside the validated range after conversion to that precision.
        let min_y = f64::from((min_coordinate as f32).next_up());
        let max_y = f64::from((max_coordinate as f32).next_down());
        let height = 2.0;
        for y in [-1_000_000.0, 1_000_000.0, min_y, max_y - height] {
            let query = Aabb::new(Vec3::new(15.5, y, 7.5), Vec3::new(16.5, y + height, 8.5));
            validate_collision_query(query).unwrap();
            let boxes = world.collision_boxes(query).unwrap();
            assert_eq!(boxes.value.len(), 1, "query at Y={y}");
            assert!(boxes.value[0].intersects(query), "query at Y={y}");
            assert!(boxes.value[0].min.y <= min_coordinate);
            assert!(boxes.value[0].max.y >= max_coordinate);
            let provenance = world.collision_boxes_with_provenance(query).unwrap();
            assert_eq!(provenance.value.len(), 1);
            assert_eq!(provenance.value[0].aabb, boxes.value[0]);
            assert_eq!(provenance.value[0].block, None);
            assert_eq!(provenance.value[0].runtime_id, None);
            assert_eq!(provenance.identity, boxes.identity);
            assert_eq!(snapshot.collision_boxes(query).unwrap(), boxes);
        }
        for y in [
            f64::from((min_y as f32).next_down()),
            f64::from((max_y as f32).next_up()),
        ] {
            let query = Aabb::new(Vec3::new(15.5, y, 7.5), Vec3::new(16.5, y + height, 8.5));
            assert_eq!(
                world.collision_boxes(query),
                Err(WorldQueryError::CoordinateOutOfRange)
            );
            assert_eq!(
                snapshot.collision_boxes(query),
                Err(WorldQueryError::CoordinateOutOfRange)
            );
        }
    }

    #[test]
    fn movement_cannot_enter_absent_columns_at_high_or_low_altitudes() {
        let (store, registry) = terrain();
        let world = PaletteWorld::for_movement(&store, &registry, 0);
        for y in [-1_000_000.0, 1_000_000.0] {
            let mut state = PlayerState::new(Vec3::new(15.5, y, 8.0));
            state.velocity.x = 1.0;
            let result = Simulator::default()
                .tick(
                    &mut state,
                    MovementInput {
                        mode: MovementMode::Flying,
                        ..Default::default()
                    },
                    &world,
                )
                .unwrap();
            assert!(result.collisions.x, "movement at Y={y}");
            assert!(
                Aabb::player_at(state.position).max.x <= world::SUB_CHUNK_SIDE as f64 + 0.00001,
                "movement at Y={y} entered absent terrain"
            );
        }
    }

    #[test]
    fn terrain_arrival_replaces_boundary_while_snapshot_preserves_it() {
        let (mut store, registry) = terrain();
        let query = Aabb::new(Vec3::new(15.5, 80.0, 7.5), Vec3::new(16.5, 82.0, 8.5));
        let flight = PaletteWorld::for_movement(&store, &registry, 0);
        let before = flight.collision_boxes(query).unwrap();
        let snapshot = flight.snapshot().unwrap();
        store.mark_chunk_loaded(ChunkKey::new(0, 1, 0)).unwrap();
        let arrived = PaletteWorld::for_movement(&store, &registry, 0)
            .collision_boxes(query)
            .unwrap();
        assert!(arrived.value.is_empty());
        assert!(
            arrived
                .identity
                .chunks
                .iter()
                .all(|revision| revision.revision != UNLOADED_BOUNDARY_REVISION)
        );
        assert_ne!(arrived.identity, before.identity);
        assert_eq!(snapshot.collision_boxes(query).unwrap(), before);
    }

    #[test]
    fn flight_boundaries_preserve_partial_section_and_unknown_block_errors() {
        let (mut store, registry) = terrain();
        let key = SubChunkKey::new(0, 1, 0, 0);
        store.mark_sub_chunk_loaded(key).unwrap();
        let flight = PaletteWorld::for_movement(&store, &registry, 0);
        assert!(matches!(
            flight.block_physics([16, 80, 8]),
            Err(WorldQueryError::UnloadedChunk(_))
        ));
        store.mark_chunk_loaded(key.chunk()).unwrap();
        let high = SubChunkKey::new(0, 1, 5, 0);
        store
            .update_block(high, world::BlockUpdate::new(0, 0, 8, 0, 99), 0)
            .unwrap();
        let flight = PaletteWorld::for_movement(&store, &registry, 0);
        assert!(matches!(
            flight.block_physics([16, 80, 8]),
            Err(WorldQueryError::UnknownRuntimeId { runtime_id: 99, .. })
        ));
    }
}

//! A payload larger than a whole publication frame uploads alone, can be replaced and removed, and
//! never keeps other payloads out while it cannot upload.

use super::*;
use bevy::ecs::system::RunSystemOnce;
use render_api::{PublicationAllowance, PublicationServiceConfig};

const CONFIG: PublicationServiceConfig = PublicationServiceConfig::DEFAULT;
const OVERSIZED_QUADS: usize =
    (CONFIG.maximum_frame_bytes / (PACKED_QUAD_BYTES + PACKED_QUAD_LIGHTING_BYTES)) as usize + 1;

/// A cube mesh whose payload is just over one publication frame.
fn oversized_mesh() -> ChunkMesh {
    let cube = solid_test_mesh();
    ChunkMesh::from_streams(
        vec![cube.quads()[0]; OVERSIZED_QUADS],
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        cube.connectivity(),
    )
}

/// The publication allowance and render queue feeding a noop GPU arena.
struct Fixture {
    app: App,
    allowance: PublicationAllowance,
    acknowledgements: ChunkUploadAcknowledgements,
    frame: u64,
}

impl Fixture {
    fn new() -> Self {
        let acknowledgements = ChunkUploadAcknowledgements::default();
        let mut app = noop_gpu_publication_app(acknowledgements.clone(), default());
        app.insert_resource(ChunkUploadBudget::new(
            CONFIG.maximum_frame_items,
            CONFIG.maximum_frame_bytes,
        ));
        Self {
            app,
            allowance: PublicationAllowance::new(CONFIG),
            acknowledgements,
            frame: 0,
        }
    }

    /// Limits the arena to one oversized payload and room for a few small ones.
    fn with_room_for_one() -> Self {
        let mut fixture = Self::new();
        let mut arena = fixture.app.world_mut().resource_mut::<ChunkGpuArena>();
        let words = (PACKED_QUAD_LIGHTING_BYTES / GEOMETRY_STREAM_WORD_BYTES) as usize;
        arena.limits.max_quad_items = OVERSIZED_QUADS * 3 / 2;
        arena.limits.max_geometry_stream_words = OVERSIZED_QUADS * words * 3 / 2;
        drop(arena);
        fixture
    }

    /// Admits `mesh` in a new frame with full credit and hands it through the render queue, or
    /// returns none when the allowance refuses it.
    fn publish(
        &mut self,
        x: i32,
        mesh: ChunkMesh,
        generation: u64,
        tints: ChunkBiomeTintIdentity,
    ) -> Option<ChunkRenderInstance> {
        self.frame += 1;
        self.allowance.begin_frame(
            self.frame,
            CONFIG.maximum_frame_items,
            CONFIG.maximum_burst_bytes,
            0,
            CONFIG.maximum_frame_items,
        );
        let biome = PackedBiomeRecord::fallback();
        let permit = self
            .allowance
            .try_admit_payload(ChunkRenderQueue::upload_byte_len(&mesh, &biome))?;
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(ChunkRenderQueue::default())
            .insert_resource(self.acknowledgements.clone())
            .add_plugins(ChunkRenderPlugin::with_budget(ChunkUploadBudget::new(0, 0)));
        let queued = app
            .world_mut()
            .resource_mut::<ChunkRenderQueue>()
            .try_update_tracked_with_biome_identity_permitted(
                SubChunkKey::new(0, x, 0, 12),
                mesh,
                biome,
                tints,
                ChunkUploadPriority::new(0.0),
                ChunkUploadToken {
                    generation,
                    dirty_since: Instant::now(),
                },
                permit,
            );
        assert!(
            queued.is_ok(),
            "the render queue takes what a permit covers"
        );
        app.update();
        let world = app.world_mut();
        let mut query = world.query::<&ChunkRenderInstance>();
        Some(query.single(world).unwrap().clone())
    }

    fn spawn(&mut self, instance: ChunkRenderInstance) -> Entity {
        let entity = self.app.world_mut().spawn_empty().id();
        self.insert(entity, instance);
        entity
    }

    /// Gives `entity` its next instance, as a newer publication of the same section does.
    fn insert(&mut self, entity: Entity, instance: ChunkRenderInstance) {
        let world = self.app.world_mut();
        world.entity_mut(entity).insert(instance);
        world
            .resource::<render_scene::ChunkInstanceChanges>()
            .mark(entity);
    }

    /// Prepares one frame, then completes the GPU work every retired allocation waits for.
    fn prepare(&mut self) {
        let world = self.app.world_mut();
        world.run_system_once(prepare_gpu_chunks).unwrap();
        let fence = world.resource::<TransparentRetirementFence>().clone();
        let epoch = fence.try_reserve().unwrap();
        for retirement in &mut world.resource_mut::<ChunkGpuArena>().retired_allocations {
            retirement.release_epoch = Some(epoch);
        }
        assert!(fence.complete(epoch));
    }

    fn resident(&self, entity: Entity) -> Option<u64> {
        let arena = self.app.world().resource::<ChunkGpuArena>();
        arena
            .allocations
            .get(&entity)
            .map(|allocation| allocation.generation)
    }

    fn prepare_until_resident(&mut self, entity: Entity, generation: u64) {
        for _ in 0..32 {
            self.prepare();
            if self.resident(entity) == Some(generation) {
                return;
            }
        }
        panic!("generation {generation} never uploaded");
    }
}

#[test]
fn a_payload_larger_than_a_frame_uploads_replaces_and_retires() {
    let mut fixture = Fixture::new();
    let tints = ChunkBiomeTintIdentity::default();
    let first = fixture
        .publish(16, oversized_mesh(), 1, tints)
        .expect("a full frame of credit admits one oversized payload");
    let entity = fixture.spawn(first);
    fixture.prepare_until_resident(entity, 1);
    assert_eq!(fixture.acknowledgements.drain().len(), 1);
    assert_eq!(fixture.allowance.live_permits(), 0);

    let second = fixture.publish(16, oversized_mesh(), 2, tints).unwrap();
    fixture.insert(entity, second);
    fixture.prepare_until_resident(entity, 2);

    fixture
        .app
        .world_mut()
        .entity_mut(entity)
        .remove::<ChunkRenderInstance>();
    let small = fixture.publish(17, solid_test_mesh(), 1, tints).unwrap();
    let small = fixture.spawn(small);
    fixture.prepare_until_resident(small, 1);
    fixture.prepare();
    assert_eq!(fixture.resident(entity), None);
    let arena = fixture.app.world().resource::<ChunkGpuArena>();
    assert!(arena.pending_removals.is_empty());
    assert_eq!(fixture.allowance.live_permits(), 0);
}

/// Copy-on-write needs both versions at once. When the arena cannot hold them, the old one must
/// go first, or the replacement and everything behind its permit would wait forever.
#[test]
fn a_replacement_the_arena_cannot_hold_beside_its_predecessor_still_uploads() {
    let mut fixture = Fixture::with_room_for_one();
    let tints = ChunkBiomeTintIdentity::default();
    let first = fixture.publish(16, oversized_mesh(), 1, tints).unwrap();
    let entity = fixture.spawn(first);
    fixture.prepare_until_resident(entity, 1);

    let second = fixture.publish(16, oversized_mesh(), 2, tints).unwrap();
    fixture.insert(entity, second);
    fixture.prepare_until_resident(entity, 2);
    assert_eq!(fixture.allowance.live_permits(), 0);
    assert!(fixture.publish(17, solid_test_mesh(), 1, tints).is_some());
}

/// With the arena full of other sections nothing will make room soon, so the payload waits
/// without its hold on the publication window, keeps every resident, and uploads once it fits.
#[test]
fn a_payload_without_room_lets_others_upload_until_it_fits() {
    let mut fixture = Fixture::with_room_for_one();
    let tints = ChunkBiomeTintIdentity::default();
    let resident = fixture.publish(16, oversized_mesh(), 1, tints).unwrap();
    let resident = fixture.spawn(resident);
    fixture.prepare_until_resident(resident, 1);

    let waiting = fixture.publish(17, oversized_mesh(), 1, tints).unwrap();
    let waiting = fixture.spawn(waiting);
    for _ in 0..4 {
        fixture.prepare();
    }
    let small = fixture
        .publish(18, solid_test_mesh(), 1, tints)
        .expect("a payload without room must not hold back others");
    let small = fixture.spawn(small);
    fixture.prepare_until_resident(small, 1);
    assert_eq!(fixture.resident(resident), Some(1));
    assert_eq!(fixture.resident(waiting), None);

    fixture
        .app
        .world_mut()
        .entity_mut(resident)
        .remove::<ChunkRenderInstance>();
    fixture.prepare_until_resident(waiting, 1);
    assert_eq!(fixture.allowance.live_permits(), 0);
}

/// A tint revision makes a waiting payload unusable. Its replacement needs the whole publication
/// window, which the obsolete payload must give up without being replaced first.
#[test]
fn a_payload_with_obsolete_tints_gives_way_to_its_replacement() {
    let mut fixture = Fixture::new();
    let obsolete = fixture
        .publish(16, oversized_mesh(), 1, ChunkBiomeTintIdentity::default())
        .unwrap();
    let tints = ChunkBiomeTints::with_revision(Arc::from([]), 1);
    let revised = tints.table_identity();
    fixture.app.insert_resource(tints);
    let entity = fixture.spawn(obsolete);
    fixture.prepare();
    assert_eq!(fixture.resident(entity), None);

    let replacement = fixture
        .publish(16, oversized_mesh(), 2, revised)
        .expect("an obsolete payload must not hold back its replacement");
    fixture.insert(entity, replacement);
    fixture.prepare_until_resident(entity, 2);
    assert_eq!(fixture.allowance.live_permits(), 0);
}

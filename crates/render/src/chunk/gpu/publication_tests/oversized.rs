//! A payload larger than a whole publication frame uploads alone, can be replaced and removed, and
//! never keeps other payloads out while it cannot upload.

use super::*;
use bevy::ecs::system::RunSystemOnce;
use render_api::{PublicationAllowance, PublicationServiceConfig};

const CONFIG: PublicationServiceConfig = PublicationServiceConfig::DEFAULT;
const LIT_QUAD_BYTES: u64 = PACKED_QUAD_BYTES + PACKED_QUAD_LIGHTING_BYTES;
const OVERSIZED_QUADS: usize = (CONFIG.maximum_frame_bytes / LIT_QUAD_BYTES) as usize + 1;

/// A cube mesh whose payload is just over one publication frame.
fn oversized_mesh() -> ChunkMesh {
    cube_mesh(OVERSIZED_QUADS)
}

/// A cube mesh of four fifths of a frame, so two never fit [`Fixture::with_room_for_one`].
fn ordinary_mesh() -> ChunkMesh {
    cube_mesh(OVERSIZED_QUADS * 4 / 5)
}

fn cube_mesh(quads: usize) -> ChunkMesh {
    let cube = solid_test_mesh();
    ChunkMesh::from_streams(
        vec![cube.quads()[0]; quads],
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
        fixture.limit_arena(OVERSIZED_QUADS * 3 / 2);
        fixture
    }

    /// Ends every frame's preparation after its first upload.
    fn without_preparation_time(&mut self) {
        let mut budget = self.app.world_mut().resource_mut::<ChunkUploadBudget>();
        *budget = budget.with_preparation_time(Duration::ZERO);
    }

    /// Limits the arena to `quads` cube quads and their lighting.
    fn limit_arena(&mut self, quads: usize) {
        let mut arena = self.app.world_mut().resource_mut::<ChunkGpuArena>();
        let words = (PACKED_QUAD_LIGHTING_BYTES / GEOMETRY_STREAM_WORD_BYTES) as usize;
        arena.limits.max_quad_items = quads;
        arena.limits.max_geometry_stream_words = quads * words;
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

    /// Uploads `waiting` while another section takes an urgent edit in every frame.
    fn prepare_beside_urgent_edits(&mut self, waiting: Entity) {
        let edited = self.app.world_mut().spawn_empty().id();
        let mut generation = 0;
        while self.resident(waiting).is_none() {
            generation += 1;
            assert!(generation < 32, "urgent uploads starve the payload");
            let tints = ChunkBiomeTintIdentity::default();
            let mut edit = self
                .publish(32, solid_test_mesh(), generation, tints)
                .unwrap();
            edit.priority = ChunkUploadPriority::urgent();
            self.insert(edited, edit);
            self.prepare();
        }
        self.prepare_until_resident(edited, generation);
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

/// A payload within one frame can outgrow the room beside its predecessor just as well.
#[test]
fn an_ordinary_replacement_the_arena_cannot_hold_twice_still_uploads() {
    let mut fixture = Fixture::with_room_for_one();
    let tints = ChunkBiomeTintIdentity::default();
    let first = fixture.publish(16, ordinary_mesh(), 1, tints).unwrap();
    let entity = fixture.spawn(first);
    fixture.prepare_until_resident(entity, 1);

    let second = fixture.publish(16, ordinary_mesh(), 2, tints).unwrap();
    fixture.insert(entity, second);
    fixture.prepare_until_resident(entity, 2);
    assert_eq!(fixture.allowance.live_permits(), 0);
}

/// An ordinary payload without room must not keep the window from one that needs all of it.
#[test]
fn an_ordinary_payload_without_room_does_not_hold_back_an_oversized_one() {
    let mut fixture = Fixture::with_room_for_one();
    let tints = ChunkBiomeTintIdentity::default();
    let resident = fixture.publish(16, oversized_mesh(), 1, tints).unwrap();
    let resident = fixture.spawn(resident);
    fixture.prepare_until_resident(resident, 1);

    let waiting = fixture.publish(17, ordinary_mesh(), 1, tints).unwrap();
    let waiting = fixture.spawn(waiting);
    fixture.prepare();
    assert_eq!(fixture.resident(waiting), None);
    assert!(fixture.publish(18, oversized_mesh(), 1, tints).is_some());
    assert_eq!(fixture.resident(resident), Some(1));
}

/// Steady replacements retire something every frame. That must not look like room on its way
/// forever, whether the waiting payload is new or replaces a resident.
#[test]
fn steady_replacements_do_not_keep_a_blocked_payload_waiting_forever() {
    let mut fixture = Fixture::with_room_for_one();
    let tints = ChunkBiomeTintIdentity::default();
    let first = fixture.publish(16, ordinary_mesh(), 1, tints).unwrap();
    let replaced = fixture.spawn(first);
    fixture.prepare_until_resident(replaced, 1);
    let small = fixture.publish(18, solid_test_mesh(), 1, tints).unwrap();
    let small = fixture.spawn(small);
    fixture.prepare_until_resident(small, 1);

    let fresh = fixture.publish(17, ordinary_mesh(), 1, tints).unwrap();
    let fresh = fixture.spawn(fresh);
    let mut generation = 1;
    let mut churn = |fixture: &mut Fixture| {
        for _ in 0..GPU_UPDATE_STARVED_FRAMES + 8 {
            generation += 1;
            let next = fixture
                .publish(18, solid_test_mesh(), generation, tints)
                .unwrap();
            fixture.insert(small, next);
            fixture.prepare();
        }
        assert_eq!(fixture.resident(small), Some(generation));
    };
    churn(&mut fixture);
    assert_eq!(fixture.resident(fresh), None);
    let second = fixture
        .publish(16, ordinary_mesh(), 2, tints)
        .expect("the starved payload gave up the window");
    fixture.app.world_mut().despawn(fresh);
    fixture.insert(replaced, second);
    churn(&mut fixture);
    assert_eq!(fixture.resident(replaced), Some(2));
}

/// A section that gave up its ranges must get them back, not lose them to a payload that has
/// waited longer; that one still uploads once the section leaves.
#[test]
fn an_older_waiting_payload_does_not_take_the_room_a_replacement_made() {
    let mut fixture = Fixture::with_room_for_one();
    let tints = ChunkBiomeTintIdentity::default();
    let first = fixture.publish(16, ordinary_mesh(), 1, tints).unwrap();
    let replaced = fixture.spawn(first);
    fixture.prepare_until_resident(replaced, 1);
    let waiting = fixture.publish(17, ordinary_mesh(), 1, tints).unwrap();
    let waiting = fixture.spawn(waiting);
    for _ in 0..GPU_UPDATE_STARVED_FRAMES + 8 {
        fixture.prepare();
    }

    for generation in 2..5 {
        let next = fixture
            .publish(16, ordinary_mesh(), generation, tints)
            .unwrap();
        fixture.insert(replaced, next);
        fixture.prepare_until_resident(replaced, generation);
        assert_eq!(fixture.resident(waiting), None);
    }

    let last = fixture.publish(16, ordinary_mesh(), 5, tints).unwrap();
    fixture.insert(replaced, last);
    fixture.prepare();
    assert_eq!(fixture.resident(replaced), None, "its ranges are retiring");
    fixture.app.world_mut().despawn(replaced);
    fixture.prepare_until_resident(waiting, 1);
    assert_eq!(fixture.allowance.live_permits(), 0);
}

/// A larger replacement also needs the free space beside its predecessor, which a small payload
/// must leave alone while the GPU still holds the predecessor.
#[test]
fn a_small_payload_does_not_take_the_space_beside_a_retiring_section() {
    let mut fixture = Fixture::with_room_for_one();
    let mut arena = fixture.app.world_mut().resource_mut::<ChunkGpuArena>();
    arena.limits.max_quad_items = OVERSIZED_QUADS * 24 / 25;
    let tints = ChunkBiomeTintIdentity::default();
    let first = fixture.publish(16, ordinary_mesh(), 1, tints).unwrap();
    let replaced = fixture.spawn(first);
    fixture.prepare_until_resident(replaced, 1);

    let larger = cube_mesh(OVERSIZED_QUADS * 19 / 20);
    let larger = fixture.publish(16, larger, 2, tints).unwrap();
    let small = cube_mesh(OVERSIZED_QUADS / 33);
    let small = fixture.publish(17, small, 1, tints).unwrap();
    fixture.insert(replaced, larger);
    let small = fixture.spawn(small);
    fixture.prepare_until_resident(replaced, 2);
    assert_eq!(fixture.resident(small), None);
}

/// A payload past the adapter's binding limit can never upload. Its publication must still finish,
/// or terrain recovery and startup would wait for it, and its section must take a smaller mesh.
#[test]
fn a_payload_past_the_adapter_limit_blocks_nothing_and_can_be_replaced() {
    let mut fixture = Fixture::new();
    let mut arena = fixture.app.world_mut().resource_mut::<ChunkGpuArena>();
    arena.limits.max_quad_items = OVERSIZED_QUADS / 2;
    let tints = ChunkBiomeTintIdentity::default();
    let hopeless = fixture.publish(16, oversized_mesh(), 1, tints).unwrap();
    let entity = fixture.spawn(hopeless);
    fixture.prepare();
    let stats = *fixture.app.world().resource::<ChunkGpuUploadStats>();
    assert!(stats.publication_complete);
    assert_eq!(stats.chunk_updates, 0);
    let completed = fixture.acknowledgements.drain();
    assert_eq!(completed.len(), 1);
    assert_eq!(
        (completed[0].token.generation, completed[0].uploaded_bytes),
        (1, 0)
    );
    assert_eq!(fixture.allowance.live_permits(), 0);
    let other = fixture.publish(17, solid_test_mesh(), 1, tints).unwrap();
    let other = fixture.spawn(other);
    fixture.prepare_until_resident(other, 1);
    assert_eq!(fixture.resident(entity), None);

    let smaller = fixture.publish(16, solid_test_mesh(), 2, tints).unwrap();
    fixture.insert(entity, smaller);
    fixture.prepare_until_resident(entity, 2);
    assert_eq!(fixture.allowance.live_permits(), 0);
}

/// A replacement past the adapter's limit completes undrawn, so the geometry it replaces must not
/// keep drawing or holding arena space.
#[test]
fn a_replacement_past_the_adapter_limit_withdraws_its_predecessor() {
    let mut fixture = Fixture::new();
    let mut arena = fixture.app.world_mut().resource_mut::<ChunkGpuArena>();
    arena.limits.max_quad_items = OVERSIZED_QUADS / 2;
    let tints = ChunkBiomeTintIdentity::default();
    let drawn = fixture.publish(16, solid_test_mesh(), 1, tints).unwrap();
    let entity = fixture.spawn(drawn);
    fixture.prepare_until_resident(entity, 1);
    assert_eq!(fixture.acknowledgements.drain().len(), 1);

    let hopeless = fixture.publish(16, oversized_mesh(), 2, tints).unwrap();
    fixture.insert(entity, hopeless);
    fixture.prepare();
    assert_eq!(fixture.acknowledgements.drain().len(), 1);
    assert_eq!(fixture.resident(entity), None);
    let world = fixture.app.world();
    assert!(world.get::<GpuChunkAllocation>(entity).is_none());
    fixture.prepare();
    let arena = fixture.app.world().resource::<ChunkGpuArena>();
    assert!(arena.retired_allocations.is_empty());
    assert_eq!(fixture.allowance.live_permits(), 0);

    let smaller = fixture.publish(16, solid_test_mesh(), 3, tints).unwrap();
    fixture.insert(entity, smaller);
    fixture.prepare_until_resident(entity, 3);
}

/// Every upload takes some of the frame an oversized payload needs whole, so once there is room an
/// urgent edit in every frame must not keep it out.
#[test]
fn steady_urgent_uploads_cannot_starve_an_oversized_payload_that_fits() {
    let mut fixture = Fixture::with_room_for_one();
    let tints = ChunkBiomeTintIdentity::default();
    let resident = fixture.publish(16, oversized_mesh(), 1, tints).unwrap();
    let resident = fixture.spawn(resident);
    fixture.prepare_until_resident(resident, 1);
    let waiting = fixture.publish(17, oversized_mesh(), 1, tints).unwrap();
    let waiting = fixture.spawn(waiting);
    for _ in 0..GPU_UPDATE_STARVED_FRAMES + 8 {
        fixture.prepare();
    }
    assert_eq!(fixture.resident(waiting), None);

    fixture.limit_arena(OVERSIZED_QUADS * 3);
    fixture.prepare_beside_urgent_edits(waiting);
    assert_eq!(fixture.resident(resident), Some(1));
    assert_eq!(fixture.allowance.live_permits(), 0);
}

/// Older oversized payloads without room must not keep trading the front of the frame between
/// themselves while urgent uploads leave a younger one that fits no whole frame.
#[test]
fn oversized_payloads_without_room_do_not_keep_the_front_from_one_that_fits() {
    one_that_fits_uploads_behind_two_without_room(Fixture::with_room_for_one());
    let mut fixture = Fixture::with_room_for_one();
    fixture.without_preparation_time();
    one_that_fits_uploads_behind_two_without_room(fixture);
}

fn one_that_fits_uploads_behind_two_without_room(mut fixture: Fixture) {
    let tints = ChunkBiomeTintIdentity::default();
    let resident = fixture.publish(16, oversized_mesh(), 1, tints).unwrap();
    let resident = fixture.spawn(resident);
    fixture.prepare_until_resident(resident, 1);
    let larger = OVERSIZED_QUADS * 7 / 5;
    let [older, old, fitting] =
        [(17, larger), (18, larger), (19, OVERSIZED_QUADS)].map(|(x, quads)| {
            let waiting = fixture.publish(x, cube_mesh(quads), 1, tints).unwrap();
            let waiting = fixture.spawn(waiting);
            fixture.prepare();
            waiting
        });
    for _ in 0..GPU_UPDATE_STARVED_FRAMES + 8 {
        fixture.prepare();
    }
    assert_eq!(fixture.resident(fitting), None);

    fixture.limit_arena(OVERSIZED_QUADS * 11 / 5);
    fixture.prepare_beside_urgent_edits(fitting);
    assert_eq!(
        [older, old].map(|entity| fixture.resident(entity)),
        [None; 2]
    );
    assert_eq!(fixture.resident(resident), Some(1));
}

/// One upload can use up a frame's preparation time. Urgent edits in every frame must then not keep
/// other payloads out, nor may a queue of those hold an edit back for longer than a frame.
#[test]
fn urgent_edits_and_waiting_payloads_share_frames_without_time_for_both() {
    let mut fixture = Fixture::new();
    fixture.without_preparation_time();
    let tints = ChunkBiomeTintIdentity::default();
    let waiting = [17, 18, 19, 20].map(|x| {
        let waiting = fixture.publish(x, solid_test_mesh(), 1, tints).unwrap();
        fixture.spawn(waiting)
    });
    let edited = fixture.app.world_mut().spawn_empty().id();
    for generation in 1..=u64::from(GPU_UPDATE_STARVED_FRAMES) + 16 {
        let mut edit = fixture
            .publish(16, solid_test_mesh(), generation, tints)
            .unwrap();
        edit.priority = ChunkUploadPriority::urgent();
        fixture.insert(edited, edit);
        fixture.prepare();
        let drawn = fixture.resident(edited).unwrap_or(0);
        assert!(
            drawn + 1 >= generation,
            "edit {generation} still shows {drawn}"
        );
    }
    assert_eq!(waiting.map(|entity| fixture.resident(entity)), [Some(1); 4]);
}

/// A payload keeps its turn until a frame has bytes for it, then waits behind the others. One that
/// stops for any other reason must not keep the front, and one that uploads there sits a frame out.
#[test]
fn starved_payloads_take_turns_at_the_front() {
    let [urgent, first, second] = [1, 2, 3].map(|index| Entity::from_raw_u32(index).unwrap());
    let selected = [urgent, second, first];
    let mut fairness = GpuUpdateFairness::default();
    let mut front_after = |without_bytes: &[Entity], uploaded: &[Entity]| {
        for entity in selected {
            let place = fairness.turns.leave(entity);
            if without_bytes.contains(&entity) {
                fairness.turns.wait(entity, place);
            }
        }
        fairness.finish_frame(&selected, uploaded, &[urgent]);
        fairness.examination_order(&selected, None).next()
    };
    assert_eq!(front_after(&[first], &[]), Some(first));
    assert_eq!(front_after(&[first, second], &[]), Some(first));
    assert_eq!(front_after(&[second], &[]), Some(second));
    assert_eq!(front_after(&[first], &[]), Some(first));
    assert_eq!(front_after(&[second], &[first]), Some(urgent));
    assert_eq!(front_after(&[second], &[]), Some(second));
    assert_eq!(front_after(&[], &[]), Some(urgent));
}

/// Growing the arena for a replacement can use up the frame it needs whole. Its room must outlast
/// that frame, or a smaller payload takes it and the section stays undrawn.
#[test]
fn a_replacement_keeps_its_room_when_growth_uses_up_its_frame() {
    let quads = |mebibytes: usize| (mebibytes << 20) / LIT_QUAD_BYTES as usize;
    let mut fixture = Fixture::new();
    fixture.limit_arena(quads(96));
    let tints = ChunkBiomeTintIdentity::default();
    let [retained, replaced] = [(15, 4), (16, 52)].map(|(x, mebibytes)| {
        let first = cube_mesh(quads(mebibytes));
        let first = fixture.publish(x, first, 1, tints).unwrap();
        let entity = fixture.spawn(first);
        fixture.prepare_until_resident(entity, 1);
        entity
    });
    let waiting = fixture.publish(17, cube_mesh(quads(44)), 1, tints).unwrap();
    let waiting = fixture.spawn(waiting);
    fixture.prepare();
    assert_eq!(fixture.resident(waiting), None);

    let second = cube_mesh(quads(72));
    let second = fixture.publish(16, second, 2, tints).unwrap();
    fixture.insert(replaced, second);
    fixture.prepare_until_resident(replaced, 2);
    assert_eq!(fixture.resident(waiting), None);
    assert_eq!(fixture.resident(retained), Some(1));

    fixture.app.world_mut().despawn(replaced);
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

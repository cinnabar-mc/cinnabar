use super::*;

fn entity(index: u32) -> Entity {
    Entity::from_raw_u32(index).unwrap()
}

/// Applies `batch` to `pending` as a recorded bake does.
fn commit(pending: &mut HashMap<Entity, Owed>, batch: &Batch) {
    for &(entity, progress) in &batch.progress {
        match progress {
            Some(done) => {
                if let Some(owed) = pending.get_mut(&entity) {
                    owed.done = done;
                }
            }
            None => {
                pending.remove(&entity);
            }
        }
    }
}

/// A queue of freshly uploaded allocations.
fn queued(entities: &[u32]) -> HashMap<Entity, Owed> {
    entities
        .iter()
        .map(|&index| (entity(index), Owed::default()))
        .collect()
}

/// A noop device with every table a bake binds, and a cache prepared over them.
struct BakeFixture {
    device: RenderDevice,
    layouts: (BindGroupLayout, BindGroupLayout),
    tables: [Buffer; 5],
    query_tables: Buffer,
}

impl BakeFixture {
    fn new() -> Self {
        let (device, _queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
        let device = RenderDevice::from(device);
        let tables = ["quads", "origins", "materials", "records", "tints"]
            .map(|label| create(&device, label, 64).unwrap());
        let query_tables = device.create_buffer(&BufferDescriptor {
            label: Some("query tables"),
            size: 64,
            usage: BufferUsages::UNIFORM,
            mapped_at_creation: false,
        });
        let layouts = (
            device.create_bind_group_layout(None, &plan::source_layout_entries()),
            device.create_bind_group_layout(None, &plan::output_layout_entries()),
        );
        Self {
            device,
            layouts,
            tables,
            query_tables,
        }
    }

    fn state(&self) -> TintCacheState {
        let mut state = TintCacheState::default();
        state.prepare(
            &self.device,
            64,
            TintInputs {
                materials: self.tables[2].id(),
                biome_tints: self.tables[4].id(),
                biome_tint_table: ChunkBiomeTintResourceIdentity {
                    pointer: 1,
                    table: meshing::ChunkBiomeTintIdentity::new(1, 1),
                },
            },
        );
        assert!(state.cache.is_some());
        state
    }

    /// The fixture's tables, with `quads` in place of its own when given.
    fn sources<'a>(&'a self, quads: Option<&'a Buffer>) -> BakeSources<'a> {
        let [own_quads, origins, materials, biome_records, biome_tints] = &self.tables;
        BakeSources {
            quads: quads.unwrap_or(own_quads),
            origins,
            materials,
            biome_records,
            biome_tints,
            query_tables: &self.query_tables,
        }
    }

    fn prepare(&self, state: &mut TintCacheState, rebuilding: bool, quads: Option<&Buffer>) {
        state.prepare_bake(
            &self.device,
            rebuilding,
            (&self.layouts.0, &self.layouts.1),
            &self.sources(quads),
        );
    }

    /// Prepares with the device refusing the bind group labelled `refused`.
    fn prepare_refusing(&self, state: &mut TintCacheState, refused: &str) {
        state.prepare_bake_with(
            &self.device,
            true,
            (&self.layouts.0, &self.layouts.1),
            &self.sources(None),
            |label, layout, entries| {
                (label != refused).then(|| self.device.create_bind_group(label, layout, entries))
            },
        );
    }
}

fn identity(
    state: &TintCacheState,
) -> (
    BufferId,
    bevy::render::render_resource::BindGroupId,
    bevy::render::render_resource::BindGroupId,
) {
    let cache = state.cache.as_ref().unwrap();
    (
        cache.jobs.id(),
        cache.source_group.as_ref().unwrap().1.id(),
        cache.output_group.as_ref().unwrap().id(),
    )
}

#[test]
fn bakes_reuse_buffers_and_bind_groups_until_one_is_replaced() {
    let fixture = BakeFixture::new();
    let mut state = fixture.state();
    fixture.prepare(&mut state, true, None);
    let first = identity(&state);
    fixture.prepare(&mut state, true, None);
    assert_eq!(identity(&state), first, "unchanged inputs create nothing");
    state.wanted_jobs = plan::INITIAL_JOB_CAPACITY as usize + 1;
    fixture.prepare(&mut state, false, None);
    assert_eq!(
        identity(&state),
        first,
        "stable terrain groups defer growth"
    );
    assert_eq!(state.wanted_jobs, plan::INITIAL_JOB_CAPACITY as usize + 1);
    fixture.prepare(&mut state, true, None);
    let grown = identity(&state);
    assert_ne!(grown.0, first.0, "an overflowing bake grows the job buffer");
    assert_eq!(grown.1, first.1, "the source tables were not replaced");
    assert_ne!(grown.2, first.2);
    let moved = create(&fixture.device, "migrated quads", 64).unwrap();
    fixture.prepare(&mut state, true, Some(&moved));
    let rebound = identity(&state);
    assert_eq!(rebound.0, grown.0);
    assert_ne!(rebound.1, grown.1, "a replaced table rebinds the sources");
}

#[test]
fn refused_bake_bindings_release_the_cache_or_keep_the_current_jobs() {
    let fixture = BakeFixture::new();
    for refused in ["terrain tint bake sources", "terrain tint bake output"] {
        let mut state = fixture.state();
        state.queue_bake(entity(1));
        fixture.prepare_refusing(&mut state, refused);
        assert!(
            state.cache.is_none(),
            "{refused}: a new cache without bindings is released"
        );
        assert!(!state.has_work() && state.id().is_none());
        fixture.prepare(&mut state, true, None);
        assert!(
            state.cache.is_none(),
            "{refused}: not recreated for the same inputs"
        );
    }
    let mut state = fixture.state();
    fixture.prepare(&mut state, true, None);
    let before = identity(&state);
    let wanted = plan::INITIAL_JOB_CAPACITY as usize + 1;
    state.wanted_jobs = wanted;
    fixture.prepare_refusing(&mut state, "terrain tint bake output");
    assert_eq!(
        identity(&state),
        before,
        "a refused growth keeps the paired buffer and group"
    );
    assert_eq!(
        state.cache.as_ref().unwrap().job_capacity,
        plan::INITIAL_JOB_CAPACITY
    );
    assert_eq!(state.wanted_jobs, wanted, "the growth stays owed");
}

#[test]
fn owed_work_drops_departed_empty_and_uncached_allocations_without_a_dispatch() {
    let mut pending = queued(&[1, 2, 3]);
    let resident = |e: Entity| match e.index_u32() {
        2 => Some((10..10, 0)),
        3 => Some((200..210, 1)),
        _ => None,
    };
    let batch = plan_owed(&mut pending, resident, 100, 65_535, 256);
    assert!(batch.jobs.is_empty() && batch.waiting.is_empty());
    assert!(pending.is_empty());
}

#[test]
fn deferred_work_advances_every_frame_and_retires_when_baked() {
    // Two workgroups per axis: at most four 128-quad pieces per dispatch.
    let mut pending = queued(&[1, 2]);
    let resident = |e: Entity| match e.index_u32() {
        1 => Some((0..600, 0)),
        2 => Some((1000..1010, 1)),
        _ => None,
    };
    let mut baked = Vec::new();
    for _frame in 0..4 {
        if pending.is_empty() {
            break;
        }
        let batch = plan_owed(&mut pending, resident, 4096, 2, plan::reach(2));
        assert!(!batch.jobs.is_empty() && batch.jobs.len() <= 4);
        assert!(batch.jobs.iter().all(|job| job[1] <= 128));
        for &[start, count, metadata, _] in &batch.jobs {
            baked.extend((start..start + count).map(|quad| (quad, metadata)));
        }
        commit(&mut pending, &batch);
    }
    assert!(pending.is_empty(), "the queue drains");
    baked.sort_unstable();
    let expected: Vec<_> = (0..600)
        .map(|quad| (quad, 0))
        .chain((1000..1010).map(|quad| (quad, 1)))
        .collect();
    assert_eq!(baked, expected, "every quad bakes exactly once");
}

#[test]
fn waiting_entries_are_cleared_once_until_their_allocation_is_uploaded_again() {
    // One piece per dispatch, so most of the allocation waits.
    let resident = |e: Entity| (e.index_u32() == 1).then_some((0..512, 0));
    let mut pending = queued(&[1]);
    let first = plan_owed(&mut pending, resident, 4096, 1, 1);
    assert_eq!(first.jobs.len(), 1);
    let rest = 512 - first.jobs[0][1];
    assert!(rest > 0);
    assert_eq!(
        first.waiting.iter().map(|piece| piece[1]).sum::<u32>(),
        rest,
        "the first wait clears every entry past the bake"
    );
    commit(&mut pending, &first);
    let second = plan_owed(&mut pending, resident, 4096, 1, 1);
    assert_eq!(second.jobs.len(), 1, "the bake still advances");
    assert!(
        second.waiting.is_empty(),
        "entries cleared earlier are not cleared again"
    );
    assert_eq!(
        second.deferred,
        first.deferred - 1,
        "pieces that need no clear still count toward the owed growth"
    );
    pending.insert(entity(1), Owed::default());
    let reuploaded = plan_owed(&mut pending, resident, 4096, 1, 1);
    assert_eq!(
        reuploaded.waiting.iter().map(|piece| piece[1]).sum::<u32>(),
        rest,
        "a new upload clears its waiting entries again"
    );
}

#[test]
fn growth_is_owed_only_while_the_backlog_exceeds_the_job_buffer() {
    let mut state = TintCacheState::default();
    state.owe_growth(300, 256);
    assert_eq!(state.wanted_jobs, 300);
    state.owe_growth(40, 256);
    assert_eq!(state.wanted_jobs, 0, "a drained backlog owes no growth");
}

#[test]
fn only_a_complete_cache_covers_the_arena() {
    let fixture = BakeFixture::new();
    let absent = TintCacheState::default();
    assert!(
        !absent.covers(0),
        "without a cache the alias binds and draws take the uncached program"
    );
    let state = fixture.state();
    assert!(state.covers(64), "one entry per prepared quad");
    assert!(
        !state.covers(65),
        "a quad past the last entry can never bake and must stay uncached"
    );
    let capped = plan::entry_count(usize::MAX, &fixture.device.limits());
    let mut clipped = TintCacheState::default();
    clipped.prepare(
        &fixture.device,
        usize::MAX,
        TintInputs {
            materials: fixture.tables[2].id(),
            biome_tints: fixture.tables[4].id(),
            biome_tint_table: ChunkBiomeTintResourceIdentity {
                pointer: 1,
                table: meshing::ChunkBiomeTintIdentity::new(1, 1),
            },
        },
    );
    assert!(
        clipped.covers(capped as usize),
        "the entries one buffer may hold cover that many quads"
    );
    assert!(
        !clipped.covers(usize::MAX),
        "a capacity past the buffer limit leaves quads uncovered"
    );
}

#[test]
fn the_cache_needs_a_slot_beside_the_unit_binding_and_the_kernel() {
    let compute = wgpu::DownlevelFlags::COMPUTE_SHADERS;
    let limits = |slots| wgpu::Limits {
        max_storage_buffers_per_shader_stage: slots,
        ..wgpu::Limits::default()
    };
    assert!(supported(false, compute, &limits(10), 9));
    assert!(!supported(false, compute, &limits(9), 9));
    assert!(!supported(true, compute, &limits(32), 9));
    assert!(!supported(
        false,
        wgpu::DownlevelFlags::empty(),
        &limits(32),
        9
    ));
}

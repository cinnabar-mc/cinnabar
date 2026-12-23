use super::*;

/// The same captured inputs, without what changed.
fn whole_job(job: &PreparedLightJob) -> PreparedLightJob {
    PreparedLightJob {
        key: job.key,
        identity: job.identity,
        blocks: job.blocks.clone(),
        prior: job.prior.clone(),
        bounds: job.bounds,
        queued_at: job.queued_at,
        changed: None,
    }
}

/// Solves one pending key on this thread and lands it. Returns whether it kept its changed cells,
/// having compared that solve with a whole one.
fn relight_one(stream: &mut WorldStream, key: SubChunkKey, context: &str) -> bool {
    let job = stream.take_pending_light_job(key);
    let identity = job.identity;
    let seeded = job.changed.is_some();
    let whole = seeded.then(|| solve_prepared_light_job(whole_job(&job)).unwrap());
    let solved = solve_prepared_light_job(job).unwrap();
    if let Some(whole) = whole {
        assert_eq!(solved.replacement, whole.replacement, "{context}");
        assert_eq!(solved.direct_sky, whole.direct_sky, "{context}");
        assert_eq!(
            [solved.light_levels_changed, solved.direct_sky_changed],
            [whole.light_levels_changed, whole.direct_sky_changed],
            "{context}"
        );
        assert_eq!(solved.changed_faces, whole.changed_faces, "{context}");
        assert_eq!(
            solved.equal_prior.is_some(),
            whole.equal_prior.is_some(),
            "{context}"
        );
    }
    stream.accept_light_completion(LightCompletion {
        key,
        identity,
        result: Ok(solved),
        queue_wait: Duration::ZERO,
        duration: Duration::ZERO,
    });
    seeded
}

/// Whether open sky reaches some but not all of the section.
fn has_partial_direct_sky(stream: &WorldStream, key: SubChunkKey) -> bool {
    let direct = &stream.lighting.direct_sky[&key];
    matches!(direct.mask.as_ref(), DirectSkyMask::Packed(_))
}

/// Commits one block and the relight it asks for.
fn set_block(stream: &mut WorldStream, key: SubChunkKey, [x, y, z]: [u8; 3], id: u32) {
    let mutation = ChunkStore::prepare_sub_chunk_blocks(
        key,
        stream.authority.terrain().sub_chunk(key).as_deref(),
        &[BlockUpdate::new(x, y, z, 0, id)],
        stream.mesh_inputs.classifier.air_network_id(),
    )
    .unwrap();
    stream.commit_block_mutations(vec![mutation]);
}

/// A section relit while its neighbour's light is stale leaves that light out, so an edit made
/// before the neighbour lands unchanged must not relight only its own cell.
#[test]
fn an_edit_relights_the_whole_section_when_its_light_left_out_a_neighbour() {
    let mut stream = lit_stream(1);
    let [edited, source] = [0, 1].map(|x| SubChunkKey::new(1, x, 0, 0));
    for key in [edited, source] {
        stream
            .authority
            .commit_sub_chunk(key, uniform_sub_chunk(3))
            .unwrap();
        stream.residency.resident.insert(key);
    }
    stream.mark_light_changed_sources([edited, source]);
    set_block(&mut stream, source, [0, 7, 7], 1);
    let settle = |stream: &mut WorldStream| {
        while let Some(&key) = stream.lighting.jobs.pending.keys().min() {
            relight_one(stream, key, "settling");
        }
    };
    let beside_the_source = |stream: &WorldStream| {
        let light = stream.lighting.store.light(edited).unwrap();
        light.get(LightChannel::Block, 15, 7, 7)
    };
    settle(&mut stream);
    assert_eq!(beside_the_source(&stream), Some(14));

    stream.mark_light_dirty_exact(source);
    stream.mark_light_dirty_exact(edited);
    relight_one(&mut stream, edited, "without the source");
    assert_eq!(beside_the_source(&stream), Some(0));
    set_block(&mut stream, edited, [7, 7, 7], 2);
    relight_one(&mut stream, source, "unchanged source");
    settle(&mut stream);
    assert_eq!(beside_the_source(&stream), Some(14));
}

/// Edits land while neighbours still wait for theirs, so light around an edited section is often
/// stale, replaced or missing by the time it relights; whatever a relight keeps as its changed
/// cells must still give what solving the whole section gives. The overworld ends just above the
/// edited sections, so daylight enters what the edits open.
#[test]
fn changed_cell_relights_match_whole_solves_while_neighbours_change() {
    for dimension in [0, 1] {
        let mut stream = lit_stream(dimension);
        stream
            .authority
            .set_start_game_overworld_range(DimensionRange {
                base_sub_chunk_y: 0,
                sub_chunk_count: 4,
            });
        let mut random = 0x6c07_8965_u32;
        let mut next = move |below: u32| {
            random ^= random << 13;
            random ^= random >> 17;
            random ^= random << 5;
            random % below
        };
        let mut keys = Vec::new();
        for x in 0..2 {
            for z in 0..2 {
                for y in 0..3 {
                    let key = SubChunkKey::new(dimension, x, y, z);
                    stream
                        .authority
                        .commit_sub_chunk(key, uniform_sub_chunk(2))
                        .unwrap();
                    stream.residency.resident.insert(key);
                    keys.push(key);
                }
                stream.record_known_air(SubChunkKey::new(dimension, x, 3, z));
                keys.push(SubChunkKey::new(dimension, x, 3, z));
            }
        }
        stream.mark_light_changed_sources(keys.iter().copied());
        let mut seeded = 0;
        let mut sunlit = 0;
        for step in 0..3_000 {
            let context = format!("dimension {dimension}, step {step}");
            if next(8) == 0 {
                let key =
                    SubChunkKey::new(dimension, next(2) as i32, next(3) as i32, next(2) as i32);
                let mut axis = || match next(4) {
                    0 => 0,
                    1 => 15,
                    2 => 7,
                    _ => next(16) as u8,
                };
                let [x, y, z] = [axis(), axis(), axis()];
                let id = [0, 0, 0, 1, 2, 3][next(6) as usize];
                set_block(&mut stream, key, [x, y, z], id);
                continue;
            }
            let mut ready = stream
                .lighting
                .jobs
                .pending
                .keys()
                .copied()
                .filter(|&key| stream.light_dispatch_ready(key))
                .collect::<Vec<_>>();
            ready.sort_unstable();
            if ready.is_empty() {
                continue;
            }
            let key = ready[next(ready.len() as u32) as usize];
            let kept_cells = relight_one(&mut stream, key, &context);
            seeded += usize::from(kept_cells);
            sunlit += usize::from(kept_cells && has_partial_direct_sky(&stream, key));
        }
        assert!(seeded > 100, "only {seeded} relights kept their cells");
        assert!(
            dimension != 0 || sunlit > 20,
            "only {sunlit} of them in daylight"
        );
    }
}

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

/// Edits land while neighbours still wait for theirs, so light around an edited section is often
/// stale, replaced or missing by the time it relights; whatever a relight keeps as its changed
/// cells must still give what solving the whole section gives.
#[test]
fn changed_cell_relights_match_whole_solves_while_neighbours_change() {
    for dimension in [0, 1] {
        let mut stream = lit_stream(dimension);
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
                    stream.resident.insert(key);
                    keys.push(key);
                }
                stream.record_known_air(SubChunkKey::new(dimension, x, 3, z));
                keys.push(SubChunkKey::new(dimension, x, 3, z));
            }
        }
        stream.mark_light_changed_sources(keys.iter().copied());
        let mut seeded = 0;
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
                let mutation = ChunkStore::prepare_sub_chunk_blocks(
                    key,
                    stream.authority.terrain().sub_chunk(key).as_deref(),
                    &[BlockUpdate::new(x, y, z, 0, id)],
                    stream.classifier.air_network_id(),
                )
                .unwrap();
                stream.commit_block_mutations(vec![mutation]);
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
            seeded += usize::from(relight_one(&mut stream, key, &context));
        }
        assert!(seeded > 100, "only {seeded} relights kept their cells");
    }
}

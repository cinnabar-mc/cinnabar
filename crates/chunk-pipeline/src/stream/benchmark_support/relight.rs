//! Measures the light job of one block edit without scheduling or executing workers.

use super::*;

/// A section edited inside settled terrain, ready to relight repeatedly.
pub struct RelightFixture {
    job: PreparedLightJob,
    scratch: world::LightSolverScratch,
}

impl RelightFixture {
    /// Settles the light of `sections`, where `None` is known air, then applies `edit` to section
    /// `key` through the path a block update takes.
    pub fn new(
        mut stream: WorldStream,
        sections: Vec<(SubChunkKey, Option<SubChunk>)>,
        key: SubChunkKey,
        edit: BlockUpdate,
    ) -> Self {
        let mut keys = Vec::with_capacity(sections.len());
        for (key, section) in sections {
            if let Some(section) = section {
                stream.authority.commit_sub_chunk(key, section).unwrap();
                stream.residency.resident.insert(key);
            } else {
                stream.record_known_air(key);
            }
            keys.push(key);
        }
        stream.mark_light_changed_sources_reaching(keys, false, NeighbourReach::ALL, None);
        let mut scratch = world::LightSolverScratch::default();
        // Highest first, the order daylight needs its sections solved in.
        while let Some(&key) = stream
            .lighting
            .jobs
            .pending
            .keys()
            .max_by_key(|key| (key.y, key.x, key.z))
        {
            let job = stream.take_pending_light_job(key);
            for entry in solve_prepared_light_batch_with_scratch(vec![job], &mut scratch) {
                stream.accept_light_completion(LightCompletion {
                    key: entry.key,
                    identity: entry.identity,
                    result: entry.result,
                    queue_wait: Duration::ZERO,
                    duration: Duration::ZERO,
                });
            }
        }
        let mutation = ChunkStore::prepare_sub_chunk_blocks(
            key,
            stream.authority.terrain().sub_chunk(key).as_deref(),
            &[edit],
            stream.mesh_inputs.classifier.air_network_id(),
        )
        .unwrap();
        assert!(stream.commit_block_mutations(vec![mutation]));
        let job = stream.take_pending_light_job(key);
        assert!(job.changed.is_some(), "the edit must keep its cell");
        Self { job, scratch }
    }

    /// Runs the edit's light job as a light worker does, or with `whole` as one that lost track of
    /// what changed.
    #[inline(never)]
    pub fn relight(&mut self, whole: bool) {
        let job = PreparedLightJob {
            key: self.job.key,
            identity: self.job.identity,
            blocks: self.job.blocks.clone(),
            prior: self.job.prior.clone(),
            bounds: self.job.bounds,
            queued_at: self.job.queued_at,
            changed: self.job.changed.clone().filter(|_| !whole),
        };
        std::hint::black_box(solve_prepared_light_batch_with_scratch(
            vec![job],
            &mut self.scratch,
        ));
    }
}

use super::*;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PublicationStageCounters {
    pub requests_constructed: u64,
    pub requests_sent: u64,
    pub responses_admitted: u64,
    pub decode_jobs_dispatched: u64,
    pub decode_jobs_completed: u64,
    pub inline_sections_decoded: u64,
    pub inline_sections_reused: u64,
    pub inline_decode_worker_time: Duration,
    pub subchunks_committed: u64,
    pub light_jobs_dispatched: u64,
    pub light_jobs_completed: u64,
    pub mesh_jobs_dispatched: u64,
    pub mesh_jobs_completed: u64,
    pub mesh_changes_queued: u64,
    pub mesh_changes_dequeued: u64,
    pub mesh_uploads_acknowledged: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SubChunkOutcomeCounters {
    pub success: u64,
    pub all_air: u64,
    pub unavailable: u64,
    pub malformed: u64,
    pub stale: u64,
    pub timed_out: u64,
}

pub(super) fn deterministic_chunk_key_hash(keys: &BTreeSet<ChunkKey>) -> u64 {
    const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

    keys.iter()
        .flat_map(|key| [key.dimension, key.x, key.z])
        .flat_map(i32::to_le_bytes)
        .fold(FNV_OFFSET_BASIS, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(FNV_PRIME)
        })
}

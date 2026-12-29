//! Fixture-only access for headless benchmarks; absent from normal client builds.

use client_world::ingestion::vanilla_dimension_range;
use {super::*, render_api::MAX_VIEW_RADIUS_CHUNKS};

/// Recreates the resident-key population of the former radius-16 cohort timing test.
/// No terrain is decoded here: this measures the diagnostic's key scans, not streaming.
pub fn cohort_fixture(mut stream: WorldStream, radius: i32) -> WorldStream {
    assert!((1..=MAX_VIEW_RADIUS_CHUNKS).contains(&radius));
    let range = vanilla_dimension_range(stream.current_dimension()).unwrap();
    for x in -radius..=radius {
        for z in -radius..=radius {
            let column = ChunkKey::new(stream.current_dimension(), x, z);
            stream.residency.loaded_columns.insert(column);
            for offset in 0..range.sub_chunk_count {
                stream.residency.resident.insert(SubChunkKey::from_chunk(
                    column,
                    range.base_sub_chunk_y + offset as i32,
                ));
            }
        }
    }
    stream
}

/// Retained block-storage bytes, including edit bookkeeping and materialized canonical caches.
pub fn terrain_block_bytes(stream: &WorldStream) -> usize {
    stream
        .residency
        .loaded_columns
        .iter()
        .filter_map(|column| stream.authority.terrain().chunk(*column))
        .flat_map(|chunk| chunk.sub_chunks().map(|(_, section)| section))
        .map(|section| {
            std::mem::size_of::<SubChunk>()
                + section
                    .storages()
                    .iter()
                    .map(|storage| std::mem::size_of_val(storage) + storage.retained_heap_bytes())
                    .sum::<usize>()
        })
        .sum()
}

/// Lets every poll finish the work it can reach, so counts do not depend on machine speed.
pub fn remove_poll_deadline(stream: &mut WorldStream) {
    stream.budget.poll_budget = Duration::from_secs(3600);
}

/// Whether every dispatched worker job has published its result.
pub fn workers_are_quiet(stream: &WorldStream) -> bool {
    stream.decode.decode_rx.len() >= stream.decode.in_flight_decode_jobs
        && stream.lighting.rx.len() >= stream.lighting.jobs.in_flight.len()
        && stream.mesh.mesh_rx.len() >= stream.mesh.admitted_mesh_jobs.load(Ordering::Acquire)
}

/// Checks completion without performing the diagnostic population scans being benchmarked.
pub fn work_is_idle(stream: &WorldStream) -> bool {
    stream.decode.pending_decode.is_empty()
        && stream.decode.in_flight_decode_jobs == 0
        && stream.lighting.jobs.pending.is_empty()
        && stream.lighting.jobs.in_flight.is_empty()
        && stream.mesh.mesh_jobs.pending.is_empty()
        && stream.mesh.mesh_jobs.in_flight.is_empty()
        && stream.mesh.mesh_changes.is_empty()
        && stream.mesh.staged_mesh_completions.is_empty()
        && stream.requests.requested.is_empty()
        && stream.far_summaries_idle()
}

mod dispatch;
pub use dispatch::DispatchFixture;
pub mod biomes;

mod light_solve;
pub use light_solve::{LightJobs, LightSolveFixture};

mod mutations;
pub use mutations::MutationBurstFixture;

mod relight;
pub use relight::RelightFixture;

/// A resident grid for measuring retention discovery and retirement without worker timing.
pub struct RetentionFixture {
    stream: WorldStream,
}

impl RetentionFixture {
    /// Populates one air section in every retained column around the origin.
    pub fn new(radius: i32) -> Self {
        let mut stream = WorldStream::new(WorldBootstrap {
            local_player_unique_id: 1,
            dimension: 0,
            local_player_runtime_id: 1,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: 0,
            block_network_ids_are_hashes: false,
        });
        stream.retention.chunk_radius = Some(radius);
        stream.reevaluate_chunk_retention();
        let reach = radius + world::CHUNK_VIEW_SLACK;
        for x in -reach..=reach {
            for z in -reach..=reach {
                if chunk_in_view(radius, [x, z], [0, 0]) {
                    let column = ChunkKey::new(0, x, z);
                    stream.residency.loaded_columns.insert(column);
                    stream.record_known_air(SubChunkKey::from_chunk(column, 0));
                }
            }
        }
        Self { stream }
    }

    /// Uses non-air resident markers to exercise neighbour invalidation during retirement.
    pub fn with_connectivity(radius: i32) -> Self {
        let mut fixture = Self::new(radius);
        for column in fixture.stream.residency.loaded_columns.iter().copied() {
            let key = SubChunkKey::from_chunk(column, 0);
            fixture.stream.residency.known_air.remove(&key);
            fixture.stream.residency.resident.insert(key);
            fixture
                .stream
                .residency
                .connectivity
                .insert(key, FaceConnectivity::all());
        }
        fixture
    }

    /// Retires the trailing boundary after a one-column crossing.
    pub fn cross(&mut self) {
        self.stream.retention.local_player_chunk = Some(ChunkKey::new(0, 1, 0));
        assert!(self.stream.reevaluate_chunk_retention());
        std::hint::black_box(self.stream.loaded_column_count());
    }
}

/// A view filling nearest column first, without decoding, worker timing or terrain below the sky.
pub struct ViewFillFixture {
    stream: WorldStream,
    air: Vec<SubChunkKey>,
}

impl ViewFillFixture {
    /// Air sections above ordinary overworld terrain in each arriving column.
    const AIR_SECTIONS: usize = 15;

    /// Prepares every column the client retains for `radius` around the origin.
    pub fn new(radius: i32) -> Self {
        let mut stream = WorldStream::new(WorldBootstrap {
            local_player_unique_id: 1,
            dimension: 0,
            local_player_runtime_id: 1,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: 0,
            block_network_ids_are_hashes: false,
        });
        stream.retention.chunk_radius = Some(radius);
        stream.reserve_connectivity_for_view();
        let range = vanilla_dimension_range(0).unwrap();
        let top = range.base_sub_chunk_y + range.sub_chunk_count as i32;
        let air = columns_in_view(radius)
            .into_iter()
            .flat_map(|column| {
                (top - Self::AIR_SECTIONS as i32..top)
                    .map(move |y| SubChunkKey::from_chunk(column, y))
            })
            .collect();
        Self { stream, air }
    }

    /// Columns [`Self::fill`] admits.
    pub fn columns(&self) -> usize {
        self.air.len() / Self::AIR_SECTIONS
    }

    /// Admits every column's air in arrival order.
    #[inline(never)]
    pub fn fill(&mut self) {
        for key in &self.air {
            std::hint::black_box(self.stream.record_known_air(*key));
        }
    }
}

/// A loaded view whose air reaches the retained radius and whose terrain is meshed only within
/// full detail, without decoding or worker timing.
pub struct FarViewFixture {
    stream: WorldStream,
}

impl FarViewFixture {
    /// The section holding the ground surface; every section above it is air.
    pub const SURFACE_Y: i32 = 4;

    /// Loads every column retained for `radius` around the origin, nearest first.
    pub fn new(radius: i32, full_detail: i32) -> Self {
        let mut stream = WorldStream::new(WorldBootstrap {
            local_player_unique_id: 1,
            dimension: 0,
            local_player_runtime_id: 1,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: 0,
            block_network_ids_are_hashes: false,
        });
        stream.set_far_terrain_enabled(true);
        stream.retention.chunk_radius = Some(radius);
        stream.set_full_detail_radius(Some(full_detail));
        let range = vanilla_dimension_range(0).unwrap();
        let top = range.base_sub_chunk_y + range.sub_chunk_count as i32;
        for column in columns_in_view(radius) {
            stream.residency.loaded_columns.insert(column);
            for y in Self::SURFACE_Y + 1..top {
                stream.record_known_air(SubChunkKey::from_chunk(column, y));
            }
            // Open ground above rock; only meshed terrain has a matrix.
            for y in range.base_sub_chunk_y..=Self::SURFACE_Y {
                let matrix = if y == Self::SURFACE_Y {
                    FaceConnectivity::all()
                } else {
                    FaceConnectivity::none()
                };
                if stream.wants_mesh(column) {
                    stream.set_connectivity(SubChunkKey::from_chunk(column, y), Some(matrix));
                }
            }
        }
        Self { stream }
    }

    pub const fn stream(&self) -> &WorldStream {
        &self.stream
    }

    /// Sections the cave graph covers.
    pub fn graph_sections(&self) -> usize {
        self.stream.residency.connectivity.len()
    }
}

/// Every column the client retains for `radius` around the origin, nearest first.
fn columns_in_view(radius: i32) -> Vec<ChunkKey> {
    let reach = radius + world::CHUNK_VIEW_SLACK;
    let mut columns = (-reach..=reach)
        .flat_map(|x| (-reach..=reach).map(move |z| ChunkKey::new(0, x, z)))
        .filter(|column| chunk_in_view(radius, [column.x, column.z], [0, 0]))
        .collect::<Vec<_>>();
    columns.sort_by_key(|column| column.x.pow(2) + column.z.pow(2));
    columns
}

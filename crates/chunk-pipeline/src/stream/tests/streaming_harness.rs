//! Replays a Zeqa-like request-mode session (join, far teleport, same-area re-send) through the
//! real stream and reports presentation latency and transient-artifact frames.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use super::*;

const STONE: u32 = 1;
const AIR: u32 = protocol_ids::SEQUENTIAL_AIR_NETWORK_ID;
const RADIUS: i32 = 8;
const FRAME: Duration = Duration::from_millis(8);
const REPLY_LATENCY_FRAMES: u64 = 3;
const MESH_JOBS_PER_FRAME: usize = 64;
const COMPLETION_TIMEOUT: Duration = Duration::from_secs(60);
const BACKLOG_FRAME_LIMIT: Duration = Duration::from_millis(4);
const NEAR_CHUNKS: f32 = 4.0;

/// Floating island one sub-chunk thick with pillars, void everywhere else.
fn solid(key: SubChunkKey) -> bool {
    key.y == 4 || (key.y == 5 && (key.x + key.z).rem_euclid(5) == 0)
}

fn sub_chunk_payload(y: i32) -> Vec<u8> {
    let mut payload = vec![9, 1, y as i8 as u8, 1];
    payload.extend(zig_zag_i32(STONE as i32));
    payload
}

fn spiral(center: ChunkKey, radius: i32) -> Vec<ChunkKey> {
    let mut columns = Vec::new();
    for dx in -radius..=radius {
        for dz in -radius..=radius {
            if dx * dx + dz * dz <= radius * radius {
                columns.push(ChunkKey::new(0, center.x + dx, center.z + dz));
            }
        }
    }
    columns.sort_by_key(|key| (key.x - center.x).pow(2) + (key.z - center.z).pow(2));
    columns
}

#[derive(Default, Debug, Clone, Copy)]
struct Report {
    frames_to_90: Option<u64>,
    frames_to_100: Option<u64>,
    millis_to_90: Option<u128>,
    millis_to_100: Option<u128>,
    /// Time until every in-view sub-chunk within `NEAR_CHUNKS` presents its converged mesh.
    millis_to_near: Option<u128>,
    poll_p95_us: u128,
    poll_p99_us: u128,
    poll_max_us: u128,
    /// Per-frame worst mesh queue wait (queued to worker start), over frames that completed meshes.
    mesh_wait_p50_us: u128,
    mesh_wait_p99_us: u128,
    mesh_wait_max_us: u128,
    /// Pre-dispatch components of each frame's longest-waiting mesh.
    dependency_wait_p50_us: u128,
    dependency_wait_p99_us: u128,
    dependency_wait_max_us: u128,
    ready_queue_wait_p50_us: u128,
    ready_queue_wait_p99_us: u128,
    ready_queue_wait_max_us: u128,
    /// Per-frame worst worker-pool wait for a dispatched mesh job.
    dispatch_wait_p50_us: u128,
    dispatch_wait_p99_us: u128,
    dispatch_wait_max_us: u128,
    artifact_frames: u64,
    dark_meshes: u64,
    geometry_meshes: u64,
    min_presented_in_view: usize,
    in_view: usize,
}

struct Published {
    key: SubChunkKey,
    frame: u64,
    mesh: Option<ChunkMesh>,
}

struct Harness {
    stream: WorldStream,
    sequence: u64,
    frame: u64,
    wire: VecDeque<WorldEvent>,
    replies: VecDeque<(u64, WorldEvent)>,
    presented: HashMap<SubChunkKey, ChunkMesh>,
    log: Vec<Published>,
    camera: [f32; 3],
    /// Horizontal view direction in degrees from +X towards +Z; 90 faces +Z.
    yaw_degrees: f32,
    columns_per_frame: usize,
    frames_per_column: u64,
    frame_sleep: Duration,
    /// Columns whose sub-chunk replies are held until removed from this set.
    withheld: BTreeSet<ChunkKey>,
    held: Vec<(ChunkKey, WorldEvent)>,
    poll_times: Vec<Duration>,
    frame_work_times: Vec<Duration>,
    mesh_waits: Vec<Duration>,
    longest: Arc<Mutex<[Duration; 3]>>,
    dependency_waits: Vec<Duration>,
    ready_queue_waits: Vec<Duration>,
    dispatch_waits: Vec<Duration>,
    peak_light_jobs: usize,
    terrain: fn(SubChunkKey) -> bool,
    payloads: HashMap<SubChunkKey, Vec<u8>>, // An empty payload answers ChunkNotFound.
    highest: u16,
    /// Polls between frames, as the app does; the spare stands in while it holds the stream.
    service: Option<(WorldStreamService, Option<WorldStream>)>,
    service_work: WorldStreamPoll,
}

impl Harness {
    /// The simulated server sends `columns_per_frame` columns on every `frames_per_column`-th frame.
    fn new(columns_per_frame: usize, frames_per_column: u64) -> Self {
        Self {
            columns_per_frame,
            frames_per_column,
            frame_sleep: FRAME,
            ..Self::for_tests()
        }
    }

    /// Uses the diagnostic stream with short frames for convergence tests.
    fn for_tests() -> Self {
        Self::for_test_stream(WorldStream::new(WorldBootstrap {
            dimension: 0,
            local_player_runtime_id: 1,
            local_player_unique_id: 1,
            player_position: [8.0, 81.62, 8.0],
            world_spawn_position: [8, 80, 8],
            air_network_id: AIR,
            block_network_ids_are_hashes: false,
        }))
    }

    /// Tracks the longest mesh wait on the stream that the harness will poll.
    fn for_test_stream(mut stream: WorldStream) -> Self {
        let longest = Arc::new(Mutex::new([Duration::ZERO; 3]));
        let sample = Arc::clone(&longest);
        stream.observe_mesh_waits(move |dependency, ready, worker| {
            let mut worst = sample.lock().unwrap();
            let total = dependency + ready + worker;
            if total > worst[0] {
                *worst = [total, dependency, ready];
            }
        });
        Self {
            stream,
            sequence: 1,
            frame: 0,
            wire: VecDeque::new(),
            replies: VecDeque::new(),
            presented: HashMap::new(),
            log: Vec::new(),
            camera: [8.0, 81.62, 8.0],
            yaw_degrees: 90.0,
            columns_per_frame: 8,
            frames_per_column: 1,
            frame_sleep: Duration::from_millis(1),
            withheld: BTreeSet::new(),
            held: Vec::new(),
            poll_times: Vec::new(),
            frame_work_times: Vec::new(),
            mesh_waits: Vec::new(),
            longest,
            dependency_waits: Vec::new(),
            ready_queue_waits: Vec::new(),
            dispatch_waits: Vec::new(),
            peak_light_jobs: 0,
            terrain: solid,
            payloads: HashMap::new(),
            highest: 10,
            service: None,
            service_work: WorldStreamPoll::default(),
        }
    }

    /// Lends the stream to a between-frames service during every frame's sleep.
    fn with_service(mut self) -> Self {
        let spare = Self::new(0, 1).stream;
        self.service = Some((WorldStreamService::spawn().unwrap(), Some(spare)));
        self
    }

    fn push_column(&mut self, column: ChunkKey) {
        self.wire.push_back(WorldEvent::LevelChunk(LevelChunkEvent {
            dimension: 0,
            x: column.x,
            z: column.z,
            mode: LevelChunkMode::LimitedRequests {
                highest: self.highest,
            },
            payload: biome_payload(0, 1),
        }));
    }

    fn publications(&self, key: SubChunkKey) -> Vec<&ChunkMesh> {
        self.log
            .iter()
            .filter(|published| published.key == key)
            .filter_map(|published| published.mesh.as_ref())
            .collect()
    }

    /// Polls for completion without tying worker progress to the polling rate.
    fn step_until(&mut self, done: impl Fn(&Self) -> bool) {
        let started = Instant::now();
        while !done(self) {
            self.assert_completion_deadline(started);
            self.step();
        }
    }

    /// Bounds asynchronous waits and reports the network and worker state on timeout.
    fn assert_completion_deadline(&self, started: Instant) {
        assert!(
            started.elapsed() < COMPLETION_TIMEOUT,
            "condition not reached within {COMPLETION_TIMEOUT:?}: frame={} wire={} replies={} held={} mesh_changes={} staged_mesh={} stats={:?}",
            self.frame,
            self.wire.len(),
            self.replies.len(),
            self.held.len(),
            self.stream.mesh.mesh_changes.len(),
            self.stream.mesh.staged_mesh_completions.len(),
            self.stream.stats(),
        );
    }

    /// Queues the server's view announcement and every column around `center`, nearest first.
    fn send_view(&mut self, center: ChunkKey, teleport: bool) {
        let block = [center.x * 16 + 8, 80, center.z * 16 + 8];
        self.camera = [block[0] as f32, 81.62, block[2] as f32];
        if teleport {
            self.wire.push_back(WorldEvent::MovePlayer(MovePlayerEvent {
                runtime_id: 1,
                position: self.camera,
                pitch: 0.0,
                yaw: 0.0,
                head_yaw: 0.0,
                mode: MovePlayerMode::Teleport,
                on_ground: true,
                teleported: true,
                source_tick: 0,
                riding_runtime_id: 0,
                teleport_cause: None,
            }));
        }
        self.wire.push_back(WorldEvent::ChunkRadiusUpdated(RADIUS));
        self.wire
            .push_back(WorldEvent::PublisherUpdate(PublisherUpdateEvent {
                center: block,
                radius_blocks: (RADIUS * 16) as u32,
            }));
        for column in spiral(center, RADIUS) {
            self.push_column(column);
        }
    }

    fn deliver(&mut self) {
        let (released, held) = std::mem::take(&mut self.held)
            .into_iter()
            .partition::<Vec<_>, _>(|(column, _)| !self.withheld.contains(column));
        self.held = held;
        for (_, event) in released {
            self.replies.push_back((self.frame, event));
        }
        while self
            .replies
            .front()
            .is_some_and(|(due, _)| *due <= self.frame)
        {
            let (_, event) = self.replies.pop_front().unwrap();
            self.wire.push_front(event);
        }
        let mut columns = 0;
        while let Some(event) = self.wire.front() {
            let is_column = matches!(event, WorldEvent::LevelChunk(_));
            if is_column
                && (columns == self.columns_per_frame
                    || !self.frame.is_multiple_of(self.frames_per_column))
            {
                break;
            }
            let creates_request = is_column;
            if self.stream.remaining_admission_capacity() == 0
                || (creates_request
                    && self.stream.pending_request_work_count() >= OUTBOUND_REQUEST_CAPACITY)
            {
                break;
            }
            let event = self.wire.pop_front().unwrap();
            self.stream
                .submit(self.sequence, event)
                .expect("admission was checked");
            self.sequence += 1;
            columns += usize::from(is_column);
        }
    }

    fn answer_requests(&mut self) {
        for request in self.stream.take_requests() {
            // Intentional fixture withholding tests readiness, not retry expiry. Give held
            // replies the bounded worker-completion horizon so slow CI cannot exhaust them
            // before the test releases them; ordinary requests keep the real response clock.
            let sent_at = Instant::now()
                + if self.withheld.contains(&request.chunk) {
                    COMPLETION_TIMEOUT
                } else {
                    Duration::ZERO
                };
            acknowledge_request_sent(&mut self.stream, &request, sent_at);
            let entries = request
                .keys()
                .map(|key| SubChunkEntryEvent {
                    diagnostics: None,
                    position: [key.x, key.y, key.z],
                    result: if self.payloads.get(&key).is_some_and(Vec::is_empty) {
                        SubChunkResult::Unavailable(SubChunkUnavailable::ChunkNotFound)
                    } else if let Some(payload) = self.payloads.get(&key) {
                        SubChunkResult::Success {
                            payload: payload.clone(),
                        }
                    } else if (self.terrain)(key) {
                        SubChunkResult::Success {
                            payload: sub_chunk_payload(key.y),
                        }
                    } else {
                        SubChunkResult::AllAir
                    },
                })
                .collect();
            let reply = WorldEvent::SubChunks(SubChunkBatchEvent {
                dimension: 0,
                entries,
            });
            if self.withheld.contains(&request.chunk) {
                self.held.push((request.chunk, reply));
            } else {
                self.replies
                    .push_back((self.frame + REPLY_LATENCY_FRAMES, reply));
            }
        }
    }

    fn present(&mut self) {
        while let Some(change) = self.stream.pop_mesh_change() {
            match change {
                WorldMeshChange::Upsert {
                    key,
                    mesh,
                    generation,
                    dirty_since,
                    ..
                } => {
                    self.stream.acknowledge_mesh_upload(
                        key,
                        generation,
                        dirty_since,
                        Instant::now(),
                    );
                    self.log.push(Published {
                        key,
                        frame: self.frame,
                        mesh: Some(mesh.clone()),
                    });
                    self.presented.insert(key, mesh);
                }
                WorldMeshChange::Remove {
                    key,
                    generation,
                    dirty_since,
                    ..
                } => {
                    self.stream.acknowledge_mesh_upload(
                        key,
                        generation,
                        dirty_since,
                        Instant::now(),
                    );
                    self.log.push(Published {
                        key,
                        frame: self.frame,
                        mesh: None,
                    });
                    self.presented.remove(&key);
                }
            }
        }
    }

    fn idle(&self) -> bool {
        self.wire.is_empty()
            && self.replies.is_empty()
            && self.held.is_empty()
            && self.stream.decode.pending_decode.is_empty()
            && self.stream.decode.in_flight_decode_jobs == 0
            && self.stream.lighting.jobs.pending.is_empty()
            && self.stream.lighting.jobs.in_flight.is_empty()
            && self.stream.mesh.mesh_jobs.pending.is_empty()
            && self.stream.mesh.mesh_jobs.in_flight.is_empty()
            && self.stream.mesh.mesh_changes.is_empty()
            && self.stream.mesh.staged_mesh_completions.is_empty()
            && self.stream.requests.requested.is_empty()
    }

    /// Separates nearby publication delays from their data and lighting prerequisites.
    fn trace_near_waits(&self) {
        let center = ChunkKey::new(
            self.stream.current_dimension(),
            floor_to_i32(self.camera[0]).div_euclid(16),
            floor_to_i32(self.camera[2]).div_euclid(16),
        );
        let now = Instant::now();
        let mut counts = [0_usize; 7];
        let mut light_blockers = BTreeSet::new();
        let mut runnable = Vec::new();
        for column in spiral(center, NEAR_CHUNKS as i32) {
            for y in [4, 5] {
                let key = SubChunkKey::from_chunk(column, y);
                if !solid(key) || !in_frustum(key, self.camera, self.yaw_degrees) {
                    continue;
                }
                let halo_blockers = key
                    .mesh_neighbourhood_dependents()
                    .filter(|neighbour| {
                        self.stream.light_source_is_known(*neighbour)
                            && !self.stream.light_is_current(*neighbour)
                    })
                    .collect::<Vec<_>>();
                let bucket = if self.presented.contains_key(&key) {
                    0
                } else if !self.stream.residency.resident.contains(&key) {
                    1
                } else if key
                    .mesh_neighbourhood_dependents()
                    .filter(|neighbour| *neighbour != key)
                    .any(|neighbour| self.stream.sub_chunk_is_due(neighbour, now))
                {
                    2
                } else if !self.stream.light_is_current(key) {
                    3
                } else if !halo_blockers.is_empty() {
                    4
                } else if self.stream.mesh.mesh_jobs.in_flight.contains_key(&key) {
                    5
                } else {
                    runnable.push(key);
                    6
                };
                if bucket == 3 || bucket == 4 {
                    light_blockers.extend(halo_blockers);
                }
                counts[bucket] += 1;
            }
        }
        let pending_light = light_blockers
            .iter()
            .filter(|&key| self.stream.lighting.jobs.pending.contains_key(key))
            .count();
        let running_light = light_blockers
            .iter()
            .filter(|&key| self.stream.lighting.jobs.in_flight.contains_key(key))
            .count();
        println!(
            "near frame={} [shown,absent,due,center_light,halo_light,mesh_running,runnable]={counts:?} light_blockers_pending={pending_light} running={running_light} first_blockers={:?} first_runnable={:?}",
            self.frame,
            light_blockers.iter().take(5).collect::<Vec<_>>(),
            runnable.iter().take(5).collect::<Vec<_>>()
        );
    }

    fn step(&mut self) {
        let work_started = Instant::now();
        self.stream.begin_frame_work();
        self.deliver();
        let yaw = self.yaw_degrees.to_radians();
        self.stream.set_view_forward([yaw.cos(), 0.0, yaw.sin()]);
        let poll_started = Instant::now();
        let _ = self.stream.poll(self.camera, MESH_JOBS_PER_FRAME);
        self.poll_times.push(poll_started.elapsed());
        let mesh_wait = std::mem::take(&mut self.stream.stats.max_mesh_queue_wait);
        let dispatch_wait = std::mem::take(&mut self.stream.stats.max_mesh_dispatch_wait);
        if !mesh_wait.is_zero() {
            let [total, dependency, ready] = std::mem::take(&mut *self.longest.lock().unwrap());
            assert_eq!(total, mesh_wait);
            self.dependency_waits.push(dependency);
            self.ready_queue_waits.push(ready);
            self.mesh_waits.push(mesh_wait);
            self.dispatch_waits.push(dispatch_wait);
        }
        let work_time = work_started.elapsed();
        self.frame_work_times.push(work_time);
        if work_time > BACKLOG_FRAME_LIMIT && std::env::var_os("CINNABAR_HARNESS_TRACE").is_some() {
            eprintln!(
                "slow_frame frame={} ingress_us={} poll_us={}",
                self.frame,
                poll_started.duration_since(work_started).as_micros(),
                poll_started.elapsed().as_micros()
            );
        }
        self.peak_light_jobs = self
            .peak_light_jobs
            .max(self.stream.lighting.jobs.in_flight.len());
        let _ = self.stream.take_committed_controls();
        self.answer_requests();
        self.present();
        if std::env::var_os("CINNABAR_HARNESS_TRACE").is_some() && self.frame.is_multiple_of(20) {
            println!(
                "frame {} wire {} decode {}/{} heavy {} requests {} light {}/{} mesh {}/{} presented {}",
                self.frame,
                self.wire.len(),
                self.stream.decode.pending_decode.len(),
                self.stream.decode.in_flight_decode_jobs,
                self.stream.order.heavy_count(),
                self.stream.requests.queue.len(),
                self.stream.lighting.jobs.pending.len(),
                self.stream.lighting.jobs.in_flight.len(),
                self.stream.mesh.mesh_jobs.pending.len(),
                self.stream.mesh.mesh_jobs.in_flight.len(),
                self.presented.len(),
            );
            println!(
                "light_work frame={} workers={} channel={} dispatched={} accepted={} stale={}",
                self.frame,
                self.stream.lighting.running_jobs.load(Ordering::Acquire),
                self.stream.lighting.rx.len(),
                self.stream.stats.publication_stages.light_jobs_dispatched,
                self.stream.stats.accepted_light_jobs,
                self.stream.stats.stale_light_jobs,
            );
            self.trace_near_waits();
        }
        self.frame += 1;
        let Some((service, spare)) = self.service.as_mut() else {
            std::thread::sleep(self.frame_sleep);
            return;
        };
        let placeholder = spare.take().expect("the spare is home between frames");
        let stream = std::mem::replace(&mut self.stream, placeholder);
        service.launch(stream, self.camera, MESH_JOBS_PER_FRAME);
        std::thread::sleep(self.frame_sleep);
        let serviced = service.reclaim().expect("the service holds the stream");
        *spare = Some(std::mem::replace(&mut self.stream, serviced.stream));
        self.service_work.accumulate(serviced.report);
    }

    /// Runs until the stream is idle and reports against the converged meshes.
    fn run(&mut self) -> Report {
        let start_frame = self.frame;
        let started = Instant::now();
        let log_start = self.log.len();
        self.poll_times.clear();
        self.mesh_waits.clear();
        self.dependency_waits.clear();
        self.ready_queue_waits.clear();
        self.dispatch_waits.clear();
        let initial = self.presented.clone();
        let mut frame_times = Vec::new();
        let mut presented_per_frame = Vec::new();
        let mut idle_frames = 0;
        while idle_frames < 8 {
            self.assert_completion_deadline(started);
            self.step();
            frame_times.push(started.elapsed());
            presented_per_frame.push(self.presented.keys().copied().collect::<BTreeSet<_>>());
            idle_frames = if self.idle() { idle_frames + 1 } else { 0 };
        }
        let final_meshes = self.presented.clone();
        let in_view = final_meshes
            .iter()
            .filter(|(key, mesh)| {
                !mesh.cube_quads().is_empty() && in_frustum(**key, self.camera, self.yaw_degrees)
            })
            .map(|(key, _)| *key)
            .collect::<BTreeSet<_>>();
        self.poll_times.sort_unstable();
        self.mesh_waits.sort_unstable();
        self.dependency_waits.sort_unstable();
        self.ready_queue_waits.sort_unstable();
        self.dispatch_waits.sort_unstable();
        let percentile = |samples: &[Duration], percent: usize| {
            let index = (samples.len() * percent / 100).min(samples.len().saturating_sub(1));
            samples.get(index).map_or(0, Duration::as_micros)
        };
        let mut report = Report {
            mesh_wait_p50_us: percentile(&self.mesh_waits, 50),
            mesh_wait_p99_us: percentile(&self.mesh_waits, 99),
            mesh_wait_max_us: percentile(&self.mesh_waits, 100),
            dependency_wait_p50_us: percentile(&self.dependency_waits, 50),
            dependency_wait_p99_us: percentile(&self.dependency_waits, 99),
            dependency_wait_max_us: percentile(&self.dependency_waits, 100),
            ready_queue_wait_p50_us: percentile(&self.ready_queue_waits, 50),
            ready_queue_wait_p99_us: percentile(&self.ready_queue_waits, 99),
            ready_queue_wait_max_us: percentile(&self.ready_queue_waits, 100),
            dispatch_wait_p50_us: percentile(&self.dispatch_waits, 50),
            dispatch_wait_p99_us: percentile(&self.dispatch_waits, 99),
            dispatch_wait_max_us: percentile(&self.dispatch_waits, 100),
            poll_p95_us: self.poll_times[self.poll_times.len() * 95 / 100].as_micros(),
            poll_p99_us: self.poll_times[self.poll_times.len() * 99 / 100].as_micros(),
            poll_max_us: self.poll_times.last().unwrap().as_micros(),
            in_view: in_view.len(),
            min_presented_in_view: usize::MAX,
            ..Report::default()
        };
        assert!(report.mesh_wait_p50_us <= report.mesh_wait_p99_us);
        assert!(report.mesh_wait_p99_us <= report.mesh_wait_max_us);
        assert!(report.dependency_wait_p50_us <= report.dependency_wait_p99_us);
        assert!(report.dependency_wait_p99_us <= report.dependency_wait_max_us);
        assert!(report.dependency_wait_max_us <= report.mesh_wait_max_us);
        assert!(report.ready_queue_wait_p50_us <= report.ready_queue_wait_p99_us);
        assert!(report.ready_queue_wait_p99_us <= report.ready_queue_wait_max_us);
        assert!(report.ready_queue_wait_max_us <= report.mesh_wait_max_us);
        assert!(report.dispatch_wait_p50_us <= report.dispatch_wait_p99_us);
        assert!(report.dispatch_wait_p99_us <= report.dispatch_wait_max_us);
        // Per in-view key: frame since which it has shown its final mesh, and windows in which
        // it showed a different one.
        let mut converged_at = HashMap::new();
        let mut shown_since = HashMap::<SubChunkKey, (u64, bool)>::new();
        let mut artifact_windows = Vec::new();
        for key in &in_view {
            if let Some(mesh) = initial.get(key) {
                let converged = Some(mesh) == final_meshes.get(key);
                shown_since.insert(*key, (start_frame, converged));
                if converged {
                    converged_at.insert(*key, start_frame);
                }
            }
        }
        for published in &self.log[log_start..] {
            if !in_view.contains(&published.key) {
                continue;
            }
            let final_mesh = &final_meshes[&published.key];
            if let Some((since, false)) = shown_since.remove(&published.key) {
                artifact_windows.push((since, published.frame));
            }
            let Some(mesh) = &published.mesh else {
                converged_at.remove(&published.key);
                continue;
            };
            let converged = mesh == final_mesh;
            if !converged {
                if std::env::var_os("CINNABAR_HARNESS_TRACE").is_some() {
                    println!(
                        "artifact {:?} frame {} zero {}->{} quads {}->{}",
                        published.key,
                        published.frame,
                        zero_light_samples(mesh),
                        zero_light_samples(final_mesh),
                        mesh.cube_quads().len(),
                        final_mesh.cube_quads().len(),
                    );
                }
                if zero_light_samples(mesh) > zero_light_samples(final_mesh) {
                    report.dark_meshes += 1;
                }
                if mesh.cube_quads() != final_mesh.cube_quads() {
                    report.geometry_meshes += 1;
                }
            }
            shown_since.insert(published.key, (published.frame, converged));
            if converged {
                converged_at.entry(published.key).or_insert(published.frame);
            } else {
                converged_at.remove(&published.key);
            }
        }
        let camera = self.camera;
        let near = in_view
            .iter()
            .filter(|key| {
                (key.x as f32 * 16.0 + 8.0 - camera[0]).hypot(key.z as f32 * 16.0 + 8.0 - camera[2])
                    <= NEAR_CHUNKS * 16.0
            })
            .collect::<Vec<_>>();
        if std::env::var_os("CINNABAR_HARNESS_TRACE").is_some() {
            let mut last_near = near
                .iter()
                .filter_map(|key| {
                    converged_at
                        .get(*key)
                        .map(|frame| (*frame - start_frame, **key))
                })
                .collect::<Vec<_>>();
            last_near.sort_unstable();
            println!(
                "last_near_completion {:?}",
                last_near.iter().rev().take(5).collect::<Vec<_>>()
            );
        }
        for offset in 0..presented_per_frame.len() {
            let frame = start_frame + offset as u64;
            let converged_by = |key: &&SubChunkKey| {
                converged_at
                    .get(*key)
                    .is_some_and(|converged| *converged <= frame)
            };
            if artifact_windows
                .iter()
                .any(|(from, to)| (*from..*to).contains(&frame))
            {
                report.artifact_frames += 1;
            }
            let presented = in_view.iter().filter(converged_by).count();
            let shown = presented_per_frame[offset]
                .iter()
                .filter(|key| in_view.contains(key))
                .count();
            report.min_presented_in_view = report.min_presented_in_view.min(shown);
            let elapsed = frame_times[offset].as_millis();
            if report.frames_to_90.is_none() && presented * 10 >= in_view.len() * 9 {
                report.frames_to_90 = Some(offset as u64 + 1);
                report.millis_to_90 = Some(elapsed);
            }
            if report.millis_to_near.is_none() && near.iter().all(converged_by) {
                report.millis_to_near = Some(elapsed);
            }
            if report.frames_to_100.is_none() && presented == in_view.len() {
                report.frames_to_100 = Some(offset as u64 + 1);
                report.millis_to_100 = Some(elapsed);
            }
        }
        report
    }
}

fn in_frustum(key: SubChunkKey, camera: [f32; 3], yaw_degrees: f32) -> bool {
    let center = [
        key.x as f32 * 16.0 + 8.0 - camera[0],
        key.z as f32 * 16.0 + 8.0 - camera[2],
    ];
    let distance = center[0].hypot(center[1]);
    let yaw = yaw_degrees.to_radians();
    let along = center[0].mul_add(yaw.cos(), center[1] * yaw.sin());
    let side = center[0].mul_add(yaw.sin(), -center[1] * yaw.cos());
    // 90° horizontal field of view, padded by one sub-chunk radius.
    distance <= (RADIUS * 16) as f32 && (distance < 12.0 || along >= side.abs() - 12.0)
}

fn zero_light_samples(mesh: &ChunkMesh) -> usize {
    mesh.cube_lighting()
        .iter()
        .flat_map(|lighting| lighting.samples())
        .filter(|sample| sample & 0xff == 0)
        .count()
}

#[test]
#[ignore = "timing harness; run explicitly with --ignored --nocapture"]
fn streaming_harness_reports_teleport_and_resend() {
    println!("world pool: {:?}", workers::WORKERS.size());
    for (columns_per_frame, frames_per_column) in [(8, 1), (1, 4)] {
        let mut harness = Harness::new(columns_per_frame, frames_per_column);
        let columns_per_frame = format!("{columns_per_frame}/{frames_per_column}");
        harness.send_view(ChunkKey::new(0, 0, 0), false);
        let join = harness.run();
        println!("[{columns_per_frame} col per frames] join: {join:?}");
        assert_eq!((join.dark_meshes, join.geometry_meshes), (0, 0));

        harness.send_view(ChunkKey::new(0, 125, 137), true);
        let teleport = harness.run();
        println!("[{columns_per_frame} col per frames] far teleport: {teleport:?}");
        assert_eq!((teleport.dark_meshes, teleport.geometry_meshes), (0, 0));

        harness.send_view(ChunkKey::new(0, 127, 137), true);
        let resend = harness.run();
        println!("[{columns_per_frame} col per frames] near teleport with re-send: {resend:?}");
        assert_eq!((resend.dark_meshes, resend.geometry_meshes), (0, 0));
        assert!(
            resend.min_presented_in_view * 10 >= resend.in_view * 8,
            "a re-send of the same area must not drop presented meshes"
        );
    }
}

fn island(chunk: ChunkKey) -> SubChunkKey {
    SubChunkKey::from_chunk(chunk, 4)
}

/// Steps past the quiet-stream grace so unannounced neighbours stop being due.
fn step_past_quiet_grace(harness: &mut Harness) {
    let quiet_since = Instant::now();
    harness.step_until(|_| quiet_since.elapsed() > UNSENT_COLUMN_GRACE + FRAME);
}

#[test]
fn mesh_waits_for_a_requested_neighbour_and_publishes_once() {
    let (a, b) = (ChunkKey::new(0, 0, 0), ChunkKey::new(0, 1, 0));
    let mut harness = Harness::for_tests();
    harness.withheld.insert(b);
    harness.push_column(a);
    harness.push_column(b);
    harness.step_until(|harness| harness.stream.light_is_current(island(a)));
    step_past_quiet_grace(&mut harness);
    assert!(harness.publications(island(a)).is_empty());

    harness.withheld.clear();
    harness.step_until(|harness| harness.idle());
    assert_eq!(harness.publications(island(a)).len(), 1);
}

#[test]
fn late_neighbour_rebuilds_the_published_mesh() {
    let (a, b) = (ChunkKey::new(0, 0, 0), ChunkKey::new(0, 1, 0));
    let mut harness = Harness::for_tests();
    harness.push_column(a);
    harness.step_until(|harness| !harness.publications(island(a)).is_empty());
    let walled = harness.publications(island(a))[0].cube_quads().len();

    harness.push_column(b);
    harness.step_until(|harness| harness.publications(island(a)).len() == 2);
    assert!(harness.publications(island(a))[1].cube_quads().len() < walled);
}

#[test]
fn absent_neighbour_light_reads_the_dimension_default() {
    let key = SubChunkKey::new(0, 0, 4, 0);
    let overworld = super::MeshLightHalo {
        center: Some(key),
        ..Default::default()
    };
    assert_eq!(overworld.sample_channels([16, 0, 0]), [0, 15]);
    let nether = super::MeshLightHalo {
        center: Some(SubChunkKey::new(1, 0, 4, 0)),
        ..Default::default()
    };
    assert_eq!(nether.sample_channels([16, 0, 0]), [0, 0]);
}

#[test]
fn disjoint_teleport_keeps_columns_the_destination_view_covers() {
    let mut stream = WorldStream::new(WorldBootstrap {
        dimension: 0,
        local_player_runtime_id: 1,
        local_player_unique_id: 1,
        player_position: [0.5, 70.0, 0.5],
        world_spawn_position: [0, 70, 0],
        air_network_id: AIR,
        block_network_ids_are_hashes: false,
    });
    stream.retention.chunk_radius = Some(8);
    stream.publisher.radius_chunks = Some(8);
    let kept = SubChunkKey::new(0, 10, -4, 0);
    let dropped = SubChunkKey::new(0, -8, -4, 0);
    for key in [kept, dropped] {
        stream.residency.loaded_columns.insert(key.chunk());
        stream.residency.resident.insert(key);
    }

    stream
        .submit(
            1,
            WorldEvent::MovePlayer(MovePlayerEvent {
                runtime_id: 1,
                position: [224.5, 70.0, 0.5],
                mode: MovePlayerMode::Teleport,
                teleported: true,
                ..Default::default()
            }),
        )
        .unwrap();

    assert!(stream.publisher.provisional_rebase);
    assert!(stream.tracked_columns().contains(&kept.chunk()));
    assert!(!stream.tracked_columns().contains(&dropped.chunk()));
}

#[test]
fn scheduler_serves_sub_chunks_in_view_before_nearer_ones_behind() {
    let view = super::SchedulerView {
        position: [8.0, 72.0, 8.0],
        forward: Some([0.0, 0.0, 1.0]),
        startup_center: None,
    };
    let ahead = SubChunkKey::new(0, 0, 4, 3);
    let behind = SubChunkKey::new(0, 0, 4, -2);
    let mut candidates = BinaryHeap::from([
        PendingSchedulerCandidate::new(behind, 1, view, false),
        PendingSchedulerCandidate::new(ahead, 1, view, false),
    ]);

    assert_eq!(candidates.pop().map(|candidate| candidate.key), Some(ahead));
}

/// A section on the view axis builds before a nearer one far off to the side.
#[test]
fn scheduler_serves_the_view_cone_before_nearer_sub_chunks_beside_it() {
    let view = super::SchedulerView {
        position: [8.0, 72.0, 8.0],
        forward: Some([0.0, 0.0, 1.0]),
        startup_center: None,
    };
    let ahead = SubChunkKey::new(0, 0, 4, 4);
    let beside = SubChunkKey::new(0, 3, 4, 1);
    let mut candidates = BinaryHeap::from([
        PendingSchedulerCandidate::new(beside, 1, view, false),
        PendingSchedulerCandidate::new(ahead, 1, view, false),
    ]);

    assert_eq!(candidates.pop().map(|candidate| candidate.key), Some(ahead));
}

/// Measures the destination's visible ring, including admission and mesh convergence.
#[test]
#[ignore = "release teleport timing; run with --ignored --nocapture"]
fn teleport_visible_ring_timing() {
    let mut harness = Harness::new(8, 1);
    harness.send_view(ChunkKey::new(0, 0, 0), false);
    harness.run();
    harness.send_view(ChunkKey::new(0, 125, 137), true);
    let report = harness.run();
    println!("teleport_visible_ring {report:?}");
    assert!(report.in_view > 0);
    assert!(report.millis_to_near.is_some());
    assert!(report.millis_to_100.is_some());
    assert_eq!(report.dark_meshes, 0);
    assert_eq!(report.geometry_meshes, 0);
    assert!(report.poll_p95_us <= report.poll_p99_us);
    assert!(report.poll_p99_us <= report.poll_max_us);
}

/// Measures the ring a camera turns to while a teleport's terrain is still loading: the
/// yaw stays within one compass eighth, so only the view-direction refresh can re-rank.
#[test]
#[ignore = "release camera-turn timing; run with --ignored --nocapture"]
fn camera_turn_visible_ring_timing() {
    let mut harness = Harness::new(8, 1);
    harness.yaw_degrees = 92.0;
    harness.send_view(ChunkKey::new(0, 0, 0), false);
    harness.run();
    harness.send_view(ChunkKey::new(0, 125, 137), true);
    for _ in 0..6 {
        harness.step();
    }
    harness.yaw_degrees = 134.0;
    let report = harness.run();
    println!("camera_turn_visible_ring {report:?}");
    assert!(report.in_view > 0);
    assert!(report.millis_to_100.is_some());
    assert_eq!(report.dark_meshes, 0);
    assert_eq!(report.geometry_meshes, 0);
}

/// Measures logical removal of a full retained disk without network or GPU work.
#[test]
#[ignore = "release eviction timing; run with --ignored --nocapture"]
fn teleport_eviction_timing() {
    let mut times = Vec::new();
    for _ in 0..5 {
        let mut harness = Harness::new(8, 1);
        for column in spiral(ChunkKey::new(0, 0, 0), 16) {
            harness.stream.residency.loaded_columns.insert(column);
            for y in -4..20 {
                harness
                    .stream
                    .record_known_air(SubChunkKey::from_chunk(column, y));
            }
        }
        let before = Instant::now();
        harness.stream.evict_all_resident();
        times.push(before.elapsed().as_micros());
        assert!(harness.stream.residency.resident.is_empty());
        assert_eq!(harness.stream.residency.connectivity.len(), 0);
    }
    println!("teleport_eviction_us {times:?}");
}

/// Single-column retirement keeps other Z coordinates and dimensions at every stored height.
#[test]
fn single_column_retirement_keeps_other_z_and_dimension_at_custom_heights() {
    let mut harness = Harness::for_tests();
    let columns = [
        ChunkKey::new(0, 3, 4),
        ChunkKey::new(0, 3, 5),
        ChunkKey::new(1, 3, 4),
    ];
    for column in columns {
        for y in [-2_000, 2_000] {
            harness
                .stream
                .record_known_air(SubChunkKey::from_chunk(column, y));
        }
    }
    harness.stream.evict_column(columns[0]);
    for (index, column) in columns.into_iter().enumerate() {
        for y in [-2_000, 2_000] {
            let key = SubChunkKey::from_chunk(column, y);
            assert_eq!(harness.stream.residency.resident.contains(&key), index != 0);
            assert_eq!(
                harness.stream.residency.known_air.contains(&key),
                index != 0
            );
        }
    }
}

mod retirement_and_service;

#[path = "streaming_harness/bds.rs"]
mod bds;

#[path = "streaming_harness/hillside.rs"]
mod hillside;

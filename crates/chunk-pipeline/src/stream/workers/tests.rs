use super::*;

/// Retired allocations must be released by cooperative turns without any worker threads.
#[test]
fn cooperative_retirement_drops_allocations_without_worker_threads() {
    let pool = WorldPool {
        shared: Arc::default(),
        size: PoolSize {
            foreground: 0,
            background: 0,
        },
    };
    let now = Moment::default();
    let mut scratch = WorkerScratch::default();
    let retired = Arc::new(vec![0_u8; 4096]);
    let witness = Arc::downgrade(&retired);
    pool.retire(move || drop(retired));
    assert!(run_one(&pool.shared, now, &mut scratch));
    assert!(witness.upgrade().is_none());
    assert!(!run_one(&pool.shared, now, &mut scratch));
}

/// Far tiles wait on the summary lane, so near-terrain work always goes first.
#[test]
fn far_tiles_build_on_the_summary_lane() {
    use far_terrain::{ColumnPos, ColumnSummary, FarTiles, NearMask, SummaryStore, TileView};
    let pool = WorldPool {
        shared: Arc::default(),
        size: PoolSize {
            foreground: 0,
            background: 0,
        },
    };
    let (queue, builds) = crossbeam_channel::unbounded();
    let mut tiles = FarTiles::new(1, move |build| {
        let _ = queue.send(build);
    });
    // Inside its tile, so no neighbour's build needs it.
    let column = ColumnPos::new(6, 2);
    let mut store = SummaryStore::new(usize::MAX);
    store.admit(column, &ColumnSummary::default());
    let mask = NearMask::around([0, 0], 12, 2, []);
    tiles.set_view(TileView::around([0, 0], &mask, 2, 12));
    let started = std::time::Instant::now();
    let build = (0..1000)
        .find_map(|_| {
            tiles.update(&mut store, started);
            builds.try_recv().ok()
        })
        .expect("the column's tile is dispatched");
    super::super::far_summaries::spawn_tile_build(&pool, build);
    assert!(!pool.near_work_pending(), "summaries are far work");
    {
        let queues = pool.shared.lock();
        assert_eq!(queues.summary.len(), 1);
        assert!(queues.mesh.is_empty() && queues.decode.is_empty() && queues.light.is_empty());
    }
    tiles.update(&mut store, started);
    assert!(!tiles.ready(column), "only the lane's worker builds it");
    let mut scratch = WorkerScratch::default();
    assert!(run_one(&pool.shared, Moment::default(), &mut scratch));
    tiles.update(&mut store, started);
    assert!(tiles.ready(column));
}

/// The world pool leaves the frame its headroom at every size, without dropping below the
/// threads streaming needs to progress.
#[test]
fn thread_budget_reserves_frame_headroom_by_core_count() {
    for (cores, foreground, background) in [
        (1, 1, 2),
        (2, 1, 2),
        (4, 1, 2),
        (6, 1, 2),
        (8, 1, 3),
        (12, 2, 5),
        (16, 3, 8),
        (24, 6, 13),
        (32, 9, 18),
    ] {
        let size = PoolSize::for_cores(cores);
        let expected = PoolSize {
            foreground,
            background,
        };
        assert_eq!(size, expected, "{cores} cores");
        assert!(size.background >= super::super::MIN_EFFECTIVE_LIGHT_JOB_CAP);
    }
}

/// A larger machine never gets fewer world workers, including where the reserve steps up.
#[test]
fn thread_budget_never_shrinks_as_cores_grow() {
    let threads: Vec<_> = (1..=128).map(world_worker_threads).collect();
    assert!(threads.is_sorted(), "{threads:?}");
}

/// Efficiency cores run world work too, so a hybrid CPU with few performance cores keeps enough
/// workers to stream.
#[test]
fn thread_budget_counts_efficiency_cores_on_hybrid_cpus() {
    for (performance_threads, efficiency_threads, workers) in
        [(4, 4, 4), (4, 8, 7), (12, 4, 11), (12, 8, 15), (16, 16, 27)]
    {
        let cores = worker_core_budget(performance_threads + efficiency_threads, None, false);
        assert_eq!(
            world_worker_threads(cores),
            workers,
            "{performance_threads}P + {efficiency_threads}E threads"
        );
    }
}

/// The override sizes the pool as on the smaller machine, reserve included.
#[test]
fn thread_budget_override_applies_the_smaller_machines_reserve() {
    for (requested, workers) in [("2", 3), ("8", 4), ("12", 7), ("64", 27), ("0", 27)] {
        let cores = worker_core_budget(32, Some(requested), false);
        assert_eq!(world_worker_threads(cores), workers, "override {requested}");
    }
}

/// Saturating every light worker leaves both latency-sensitive lanes available.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn saturated_lighting_cannot_queue_ahead_of_mesh_or_decode() {
    let pool = WorldPool::new(PoolSize::for_cores(8));
    let (started_tx, started_rx) = crossbeam_channel::unbounded();
    let (release_tx, release_rx) = crossbeam_channel::unbounded();
    // More light jobs than threads: none may run on a foreground thread.
    for _ in 0..pool.size().threads() {
        let started = started_tx.clone();
        let release = release_rx.clone();
        // Surplus jobs may start after the test returns, so they must not panic.
        pool.spawn(Lane::Light, move || {
            let _ = started.send(());
            let _ = release.recv_timeout(Duration::from_secs(5));
        });
    }
    for _ in 0..pool.size().background {
        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    }
    assert!(started_rx.recv_timeout(Duration::from_millis(50)).is_err());
    let (done_tx, done_rx) = crossbeam_channel::unbounded();
    let mesh_done = done_tx.clone();
    pool.spawn(Lane::Mesh, move || mesh_done.send(()).unwrap());
    pool.spawn(Lane::Decode, move || done_tx.send(()).unwrap());
    let completed = (0..2).all(|_| done_rx.recv_timeout(Duration::from_secs(2)).is_ok());
    for _ in 0..pool.size().threads() {
        release_tx.send(()).unwrap();
    }
    assert!(completed, "lighting blocked another worker lane");
}

/// Light still runs below frame priority, but no lowered thread ever holds the queue lock the
/// frame thread dispatches through, where a starved holder would stall the frame for seconds.
#[cfg(windows)]
#[test]
fn lowered_workers_never_hold_the_queue_lock() {
    const JOBS: usize = 64;
    let pool = WorldPool::new(PoolSize {
        foreground: 1,
        background: 2,
    });
    let (done_tx, done_rx) = crossbeam_channel::unbounded();
    for _ in 0..JOBS {
        let done = done_tx.clone();
        pool.spawn(Lane::Light, move || {
            done.send(priority::is_lowered()).unwrap();
        });
    }
    let lowered: Vec<bool> = (0..JOBS)
        .map(|_| done_rx.recv_timeout(Duration::from_secs(5)).unwrap())
        .collect();
    assert!(lowered.iter().all(|lowered| *lowered), "{lowered:?}");
    assert_eq!(
        pool.shared
            .lowered_locks
            .load(std::sync::atomic::Ordering::Relaxed),
        0
    );
}

/// Light still solves below frame priority, but publishes its result at normal priority, so the
/// frame thread never waits in `try_recv` on a slot a starved lowered sender reserved.
#[cfg(windows)]
#[test]
fn lowered_workers_publish_results_at_normal_priority() {
    const JOBS: usize = 64;
    let pool = WorldPool::new(PoolSize {
        foreground: 1,
        background: 2,
    });
    let (result_tx, result_rx) = crossbeam_channel::bounded(JOBS);
    let (done_tx, done_rx) = crossbeam_channel::unbounded();
    for _ in 0..JOBS {
        let result = result_tx.clone();
        let done = done_tx.clone();
        pool.spawn(Lane::Light, move || {
            let solved_lowered = priority::is_lowered();
            send_result(&result, ());
            done.send((solved_lowered, priority::is_lowered())).unwrap();
        });
    }
    for _ in 0..JOBS {
        let (solved_lowered, published_lowered) =
            done_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(solved_lowered, "light solves below frame priority");
        assert!(!published_lowered, "results publish at normal priority");
        result_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    }
}

/// Only trailing light and summary work may run below frame priority; mesh, decode and urgent
/// work keep normal priority even on a background worker.
#[test]
fn only_light_and_summary_jobs_run_below_frame_priority() {
    let mut queues = Queues::default();
    let (order_tx, order_rx) = crossbeam_channel::unbounded();
    for lane in [Lane::Mesh, Lane::Decode, Lane::Light, Lane::Summary] {
        let order = order_tx.clone();
        queues.push(
            lane,
            Moment::default(),
            Box::new(move |_| order.send(Some(lane)).unwrap()),
        );
    }
    queues
        .urgent
        .push_back((Lane::Light, Box::new(move |_| order_tx.send(None).unwrap())));
    let mut taken = Vec::new();
    while let Some(Taken { job, below_frame }) = queues.take(Worker::Background, Moment::default())
    {
        job(&mut WorkerScratch::default());
        taken.push((order_rx.try_recv().unwrap(), below_frame));
    }
    assert_eq!(
        taken,
        [
            (None, false),
            (Some(Lane::Mesh), false),
            (Some(Lane::Decode), false),
            (Some(Lane::Light), true),
            (Some(Lane::Summary), true),
        ]
    );
}

/// A shared background worker must never carry a priority penalty into streaming jobs.
#[cfg(any(
    windows,
    target_os = "linux",
    target_os = "android",
    target_os = "macos"
))]
#[test]
fn background_workers_run_mesh_decode_and_urgent_work_at_normal_priority() {
    const JOBS: usize = 32;
    let pool = WorldPool::new(PoolSize {
        foreground: 0,
        background: 2,
    });
    let (done_tx, done_rx) = crossbeam_channel::unbounded();
    for _ in 0..JOBS {
        for lane in [Lane::Mesh, Lane::Decode] {
            let done = done_tx.clone();
            pool.spawn(lane, move || done.send(priority::is_lowered()).unwrap());
        }
        let done = done_tx.clone();
        pool.batch(Lane::Light)
            .spawn(true, move || done.send(priority::is_lowered()).unwrap());
    }
    let lowered: Vec<bool> = (0..JOBS * 3)
        .map(|_| done_rx.recv_timeout(Duration::from_secs(5)).unwrap())
        .collect();
    assert!(lowered.iter().all(|lowered| !*lowered), "{lowered:?}");
}

/// Pushes `queued` lanes at `queued_at` and drains them at `now` in worker order.
fn take_order(worker: Worker, queued: &[Lane], queued_at: Moment, now: Moment) -> Vec<Lane> {
    let mut queues = Queues::default();
    let (order_tx, order_rx) = crossbeam_channel::unbounded();
    for &lane in queued {
        let order = order_tx.clone();
        queues.push(
            lane,
            queued_at,
            Box::new(move |_| order.send(lane).unwrap()),
        );
    }
    while let Some(Taken { job, .. }) = queues.take(worker, now) {
        job(&mut WorkerScratch::default());
    }
    order_rx.try_iter().collect()
}

/// Only one worker prefers fresh light. The rest keep mesh and decode priority.
#[test]
fn fresh_work_follows_lane_priority() {
    let queued = [
        Lane::Summary,
        Lane::Light,
        Lane::Decode,
        Lane::Mesh,
        Lane::Mesh,
    ];
    let at = Moment::default();
    assert_eq!(
        take_order(Worker::LightFirst, &queued, at, at),
        [
            Lane::Light,
            Lane::Mesh,
            Lane::Mesh,
            Lane::Decode,
            Lane::Summary
        ]
    );
    assert_eq!(
        take_order(Worker::Background, &queued, at, at),
        [
            Lane::Mesh,
            Lane::Mesh,
            Lane::Decode,
            Lane::Light,
            Lane::Summary
        ]
    );
    assert_eq!(
        take_order(Worker::Foreground, &queued, at, at),
        [Lane::Mesh, Lane::Mesh, Lane::Decode]
    );
}

/// Overdue light and decode jump a mesh flood; overdue light still never runs foreground.
#[test]
fn overdue_lower_lanes_jump_a_mesh_flood() {
    let queued = [
        Lane::Summary,
        Lane::Light,
        Lane::Decode,
        Lane::Mesh,
        Lane::Mesh,
    ];
    let at = Moment::default();
    let decode_late = at.checked_add(DECODE_MAX_WAIT).unwrap();
    assert_eq!(
        take_order(Worker::Background, &queued, at, decode_late),
        [
            Lane::Decode,
            Lane::Mesh,
            Lane::Mesh,
            Lane::Light,
            Lane::Summary
        ]
    );
    let light_late = at.checked_add(LIGHT_MAX_WAIT).unwrap();
    assert_eq!(
        take_order(Worker::Background, &queued, at, light_late),
        [
            Lane::Light,
            Lane::Decode,
            Lane::Mesh,
            Lane::Mesh,
            Lane::Summary
        ]
    );
    assert_eq!(
        take_order(Worker::Foreground, &queued, at, light_late),
        [Lane::Decode, Lane::Mesh, Lane::Mesh]
    );
}

/// A mesh or decode batch signals near work from publication until the last job is taken.
#[test]
fn dispatch_batch_publishes_independent_jobs_together() {
    const JOBS: usize = 16;
    for lane in [Lane::Mesh, Lane::Decode] {
        let pool = WorldPool {
            shared: Arc::default(),
            size: PoolSize {
                foreground: 0,
                background: 0,
            },
        };
        let (done, completed) = crossbeam_channel::unbounded();
        let mut batch = pool.batch(lane);
        for index in 0..JOBS {
            let done = done.clone();
            batch.spawn(false, move || done.send(index).unwrap());
        }
        assert!(pool.shared.lock().queue(lane).is_empty());
        assert!(!pool.near_work_pending());
        drop(batch);
        assert_eq!(pool.shared.lock().queue(lane).len(), JOBS);
        let mut scratch = WorkerScratch::default();
        for _ in 0..JOBS {
            assert!(pool.near_work_pending(), "{lane:?} must pace far builds");
            let taken = pool
                .shared
                .lock()
                .take(Worker::Foreground, Moment::default())
                .unwrap();
            (taken.job)(&mut scratch);
        }
        assert!(!pool.near_work_pending());
        assert_eq!(
            completed.try_iter().collect::<Vec<_>>(),
            (0..JOBS).collect::<Vec<_>>()
        );
    }
}

/// Work on the borrowed world cores runs as wide as the world pool, below frame priority, so a
/// join's compile cannot crowd out the main and render threads.
#[cfg(any(
    windows,
    target_os = "linux",
    target_os = "android",
    target_os = "macos"
))]
#[test]
fn borrowed_world_cores_run_as_wide_as_the_world_pool_at_normal_priority() {
    let cores = logical_cores();
    let (threads, lowered) = on_idle_world_cores(|| {
        (
            rayon::current_num_threads(),
            rayon::broadcast(|_| priority::is_lowered()),
        )
    });
    assert_eq!(threads, PoolSize::for_cores(cores).threads());
    // A join compile must not wait behind unrelated background processes.
    assert!(lowered.iter().all(|lowered| !*lowered), "{lowered:?}");
}

/// Draining returns immediately on an empty queue and executes only one accepted job.
#[test]
fn local_driver_runs_one_job_and_reuses_the_native_queue_order() {
    let shared = Shared::default();
    let now = Moment::default();
    let mut scratch = WorkerScratch::default();
    assert!(!run_one(&shared, now, &mut scratch));
    let (sent, received) = crossbeam_channel::bounded(3);
    for lane in [Lane::Summary, Lane::Light, Lane::Decode, Lane::Mesh] {
        let sent = sent.clone();
        shared
            .lock()
            .push(lane, now, Box::new(move |_| sent.try_send(lane).unwrap()));
    }
    for expected in [Lane::Mesh, Lane::Decode, Lane::Light, Lane::Summary] {
        assert!(run_one(&shared, now, &mut scratch));
        assert_eq!(received.try_recv().unwrap(), expected);
        assert!(received.try_recv().is_err());
    }
    assert!(!run_one(&shared, now, &mut scratch));
}

/// Ready meshes retain a foreground turn while overdue lighting remains queued.
#[test]
fn local_driver_does_not_starve_meshes_behind_overdue_lighting() {
    let shared = Shared::default();
    let queued = Moment::default();
    let now = queued.checked_add(LIGHT_MAX_WAIT).unwrap();
    let (sent, received) = crossbeam_channel::unbounded();
    for lane in [Lane::Light, Lane::Light, Lane::Light, Lane::Mesh] {
        let sent = sent.clone();
        shared
            .lock()
            .push(lane, queued, Box::new(move |_| sent.send(lane).unwrap()));
    }
    let mut scratch = WorkerScratch::default();
    for _ in 0..2 {
        assert!(run_one(&shared, now, &mut scratch));
    }
    assert_eq!(
        received.try_iter().collect::<Vec<_>>(),
        [Lane::Light, Lane::Mesh]
    );
    for _ in 0..2 {
        assert!(run_one(&shared, now, &mut scratch));
        assert_eq!(received.try_recv().unwrap(), Lane::Light);
    }
    assert!(!run_one(&shared, now, &mut scratch));
}

/// Summary age never promotes it above urgent or near work; foreground leaves it queued.
#[test]
fn summaries_never_jump_urgent_or_near_work() {
    let mut queues = Queues::default();
    let (tx, rx) = crossbeam_channel::unbounded();
    let oldest = Moment::default();
    for lane in [Lane::Summary, Lane::Light, Lane::Decode, Lane::Mesh] {
        let tx = tx.clone();
        queues.push(lane, oldest, Box::new(move |_| tx.send(lane).unwrap()));
    }
    let urgent = tx.clone();
    queues.urgent.push_back((
        Lane::Mesh,
        Box::new(move |_| urgent.send(Lane::Mesh).unwrap()),
    ));
    let now = oldest.checked_add(Duration::from_secs(3600)).unwrap();
    let mut scratch = WorkerScratch::default();
    while let Some(Taken { job, .. }) = queues.take(Worker::Foreground, now) {
        job(&mut scratch);
    }
    assert_eq!(
        rx.try_iter().collect::<Vec<_>>(),
        [Lane::Mesh, Lane::Decode, Lane::Mesh]
    );
    assert_eq!(queues.summary.len(), 1);
    while let Some(Taken { job, .. }) = queues.take(Worker::Background, now) {
        job(&mut scratch);
    }
    assert_eq!(
        rx.try_iter().collect::<Vec<_>>(),
        [Lane::Light, Lane::Summary]
    );
}

/// A summary submission wakes the eligible background waiter even with a foreground waiter.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn summary_submission_wakes_background_waiters() {
    let pool = WorldPool {
        shared: Arc::default(),
        size: PoolSize {
            foreground: 0,
            background: 0,
        },
    };
    let (waiting, entered) = crossbeam_channel::unbounded();
    let (done, completed) = crossbeam_channel::unbounded();
    std::thread::scope(|scope| {
        for worker in [Worker::Foreground, Worker::Background] {
            let shared = &pool.shared;
            let waiting = waiting.clone();
            scope.spawn(move || {
                let mut queues = shared.lock();
                waiting.send(()).unwrap();
                loop {
                    if queues.shutdown {
                        break;
                    }
                    if let Some(Taken { job, .. }) = queues.take(worker, Moment::default()) {
                        drop(queues);
                        job(&mut WorkerScratch::default());
                        queues = shared.lock();
                    } else {
                        queues = shared.wait(queues, None);
                    }
                }
            });
        }
        entered.recv().unwrap();
        entered.recv().unwrap();
        pool.spawn(Lane::Summary, move || done.send(()).unwrap());
        completed.recv().unwrap();
        pool.shared.lock().shutdown = true;
        pool.shared.ready.notify_all();
    });
}

/// Idle release uses supplied observations and leaves previously returned geometry intact.
#[test]
fn cooperative_worker_reuses_mesh_scratch_until_the_idle_interval_expires() {
    let shared = Shared::default();
    let at = Moment::default();
    let mut scratch = WorkerScratch::default();
    let (sent, received) = crossbeam_channel::unbounded();
    for _ in 0..2 {
        let sent = sent.clone();
        shared.lock().push(
            Lane::Mesh,
            at,
            Box::new(move |scratch| {
                let section =
                    world::SubChunk::decode(&[8, 1, 1, 2], &world::RawBlockIds { air: 0 });
                let mesh = meshing::mesh_sub_chunk_in_neighbourhood_with_scratch(
                    &meshing::BlockClassifier::new(0),
                    &assets::RuntimeAssets::diagnostic(),
                    assets::NetworkIdMode::Sequential,
                    &world::MeshNeighbourhood::new(&section),
                    &meshing::FullBrightLightSampler,
                    meshing::MeshOptions::default(),
                    &mut scratch.mesh,
                );
                sent.send(mesh).unwrap();
            }),
        );
        assert!(run_one(&shared, at, &mut scratch));
        assert!(scratch.mesh.retained_bytes() > 0);
    }
    let retained = scratch.mesh.retained_bytes();
    assert!(!run_one(
        &shared,
        at.checked_add(scratch::SCRATCH_IDLE_RELEASE - Duration::from_nanos(1))
            .unwrap(),
        &mut scratch
    ));
    assert_eq!(scratch.mesh.retained_bytes(), retained);
    assert!(!run_one(
        &shared,
        at.checked_add(scratch::SCRATCH_IDLE_RELEASE).unwrap(),
        &mut scratch
    ));
    assert_eq!(scratch.mesh.retained_bytes(), 0);
    let first = received.recv().unwrap();
    assert_eq!(first, received.recv().unwrap());
    assert!(!first.is_empty());
}

#[test]
fn android_worker_budget_respects_the_platform_cap_and_smaller_limits() {
    assert_eq!(worker_core_budget(8, None, true), 4);
    assert_eq!(worker_core_budget(8, Some("1"), true), 1);
    assert_eq!(worker_core_budget(1, None, true), 1);
    assert_eq!(worker_core_budget(8, None, false), 8);
}

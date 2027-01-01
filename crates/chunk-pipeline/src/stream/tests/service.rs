use super::*;

#[test]
fn quiet_foreground_polls_keep_the_camera_and_resume_for_request_deadlines() {
    let mut stream = block_entity_visual_stream();
    let camera = [8.0, 64.0, 8.0];
    assert!(!stream.has_service_work());
    stream.begin_frame_work();
    assert_eq!(stream.poll(camera, 4), WorldStreamPoll::default());
    assert_eq!(stream.priority.last_camera_position, camera);
    assert!(stream.budget.frame_deadline.is_none());
    assert!(stream.budget.poll_deadline.is_none());
    assert!(!stream.budget.polling);
    stream.poll([f32::NAN; 3], 4);
    assert_eq!(stream.priority.last_camera_position, camera);

    let column = ChunkKey::new(0, 0, 0);
    stream.enqueue_request(column, 0, 1, None);
    let request = stream.pop_next_request().unwrap();
    let sent = Instant::now() - SUB_CHUNK_RESPONSE_TIMEOUT;
    acknowledge_request_sent(&mut stream, &request, sent);
    assert!(!stream.has_service_work());
    stream.poll(camera, 4);
    assert_eq!(stream.pop_next_request().unwrap().chunk, column);
}

/// Solves a current light job synchronously and queues it with its batch slot still charged.
fn queue_completed_light(stream: &mut WorldStream, key: SubChunkKey) {
    stream.record_known_air(key);
    stream.mark_light_changed_sources([key]);
    let job = stream.take_pending_light_job(key);
    let identity = job.identity;
    stream
        .lighting
        .in_flight_batches
        .insert(identity.batch_id, 1);
    stream
        .lighting
        .tx
        .send(LightCompletion {
            key,
            identity,
            result: solve_prepared_light_job(job),
            queue_wait: Duration::ZERO,
            duration: Duration::ZERO,
        })
        .unwrap();
}

/// Stages completed light and mesh work, with one more dispatchable job in each lane.
fn stream_with_ready_worker_service() -> WorldStream {
    let mut stream = light_scheduler::lit_stream(1);
    queue_completed_light(&mut stream, SubChunkKey::new(1, -4, 0, 0));
    let pending_light = SubChunkKey::new(1, -8, 0, 0);
    stream.record_known_air(pending_light);
    stream.mark_light_changed_sources([pending_light]);

    for x in [4, 8] {
        let key = SubChunkKey::new(1, x, 0, 0);
        stream
            .authority
            .commit_sub_chunk(key, SubChunk::decode(&[8, 1, 1, 2], &RAW_IDS))
            .unwrap();
        light_scheduler::install_current_light(&mut stream, key, 0, 0, false);
        let revision = stream.mark_dirty_exact(key, Instant::now());
        if x == 4 {
            stream.mesh.mesh_jobs.remove_pending(&key);
            stream
                .mesh
                .mesh_jobs
                .in_flight
                .insert(key, MeshJob::new(revision, false));
            stream
                .mesh
                .mesh_tx
                .send(MeshCompletion {
                    output_permit: None,
                    _job_permit: Some(super::super::meshing::admission::MeshJobPermit::new(
                        &stream.mesh.admitted_mesh_jobs,
                    )),
                    key,
                    revision,
                    source: stream.authority.terrain().sub_chunk(key).unwrap(),
                    biome_sources: stream.biome_neighbourhood(key),
                    biome: PackedBiomeRecord::fallback(),
                    tint_identity: stream.biome_tint_identity(),
                    mesh: ChunkMesh::default(),
                    dependency_mask: MeshDependencyMask::default(),
                    light_halo: stream.mesh_light_halo(key).unwrap(),
                    queue_wait: Duration::ZERO,
                    dispatch_wait: Duration::ZERO,
                    duration: Duration::ZERO,
                    urgent: false,
                })
                .unwrap();
        }
    }
    stream
}

/// Queues a completed air-column decode within a compact admitted-window-sized grid.
fn queue_decoded_air_column(stream: &mut WorldStream, sequence: u64) {
    let width = client_world::ingestion::MAX_ADMITTED_HEAVY_EVENTS
        .isqrt()
        .max(1);
    let index = sequence as usize - 1;
    let event = LevelChunkEvent {
        dimension: stream.current_dimension(),
        x: (index % width + 1) as i32,
        z: (index / width) as i32,
        mode: LevelChunkMode::Inline { count: 0 },
        payload: biome_payload(stream.current_dimension(), 0),
    };
    stream
        .submit(sequence, WorldEvent::LevelChunk(event))
        .unwrap();
    let queued = stream.decode.pending_decode.pop_front().unwrap();
    stream.decode.in_flight_decode_jobs += 1;
    stream
        .decode
        .decode_tx
        .send(queued.job.run(queued.queued_at))
        .unwrap();
}

/// Reclaim during each intake commit cannot strand completed results and replacement work.
#[test]
fn repeated_ingress_reclaims_keep_ready_workers_serviced() {
    thread_local! {
        static RECLAIM: std::cell::RefCell<Option<Arc<AtomicBool>>> = const {
            std::cell::RefCell::new(None)
        };
    }
    let mut stream = stream_with_ready_worker_service();
    let reclaim = Arc::new(AtomicBool::new(false));
    RECLAIM.set(Some(Arc::clone(&reclaim)));
    stream.observe_commits(|_| {
        RECLAIM.with_borrow(|flag| flag.as_ref().unwrap().store(true, Ordering::Release));
    });
    let mut work = WorldStreamPoll::default();
    for sequence in 1..=4 {
        stream.budget.service_yield = None;
        queue_decoded_air_column(&mut stream, sequence);
        reclaim.store(false, Ordering::Release);
        stream.budget.service_yield = Some(Arc::clone(&reclaim));
        // An injected spent allocation still owes each ready lane bounded progress.
        stream.budget.frame_deadline = Some(Instant::now() - Duration::from_secs(1));
        work.accumulate(stream.poll([0.0; 3], 1));
        assert_eq!(stream.committed_sequence(), sequence);
        assert_eq!(stream.loaded_column_count(), sequence as usize);
        assert_eq!(stream.stats.decode_errors, 0);
        assert!(reclaim.load(Ordering::Acquire));
        assert!(stream.mesh.mesh_changes.len() <= MAX_PENDING_MESH_CHANGES);
        assert!(
            stream.mesh.admitted_mesh_jobs.load(Ordering::Acquire)
                <= super::super::meshing::admission::mesh_worker_cap()
        );
    }
    RECLAIM.set(None);
    assert!(
        work.light_results > 0,
        "ready light must retire its batch slot"
    );
    assert!(
        work.mesh_results > 0,
        "ready mesh must release its job permit"
    );
    assert!(
        work.light_jobs_dispatched > 0,
        "light workers must be refilled"
    );
    assert!(
        work.mesh_jobs_dispatched > 0,
        "mesh workers must be refilled"
    );
    assert!(stream.stats.accepted_light_jobs > 0);
}

/// Ready downstream work cannot consume intake's bounded progress after the deadline.
#[test]
fn expired_worker_service_keeps_intake_progress_bounded() {
    let mut stream = stream_with_ready_worker_service();
    for sequence in 1..=4 {
        queue_decoded_air_column(&mut stream, sequence);
    }
    stream.budget.frame_deadline = Some(Instant::now() - Duration::from_secs(1));
    let report = stream.poll([0.0; 3], 1);
    assert_eq!(report.light_results, 1);
    assert_eq!(report.mesh_results, 1);
    assert_eq!(report.decoded_results, 1);
    assert_eq!(report.commit_steps, 1);
    assert_eq!(stream.committed_sequence(), 1);
    assert_eq!(stream.loaded_column_count(), 1);
    assert_eq!(stream.decode.decode_rx.len(), 3);
    assert!(stream.mesh.mesh_changes.len() <= MAX_PENDING_MESH_CHANGES);
}

/// A reclaim during downstream acceptance must leave a full ready intake window committed.
#[test]
fn downstream_reclaim_preserves_a_full_ready_intake_window() {
    let mut stream = stream_with_ready_worker_service();
    let window = client_world::ingestion::MAX_ADMITTED_HEAVY_EVENTS;
    for sequence in 1..=window as u64 {
        queue_decoded_air_column(&mut stream, sequence);
    }
    assert_eq!(stream.order.heavy_capacity(), 0);
    assert_eq!(stream.decode.decode_rx.len(), window);
    stream.budget.service_yield = Some(Arc::new(AtomicBool::new(false)));
    stream.budget.frame_deadline = Some(Instant::now() + Duration::from_secs(60));
    stream.budget.after_service_item = Some(|stream, kind| {
        if kind == "light_result" {
            stream
                .budget
                .service_yield
                .as_ref()
                .unwrap()
                .store(true, Ordering::Release);
        }
    });

    let report = stream.poll([0.0; 3], 1);
    assert_eq!(report.decoded_results, window);
    assert_eq!(report.commit_steps, window);
    assert_eq!(stream.committed_sequence(), window as u64);
    assert_eq!(stream.loaded_column_count(), window);
    assert!(stream.decode.decode_rx.is_empty());
    assert_eq!(stream.order.heavy_capacity(), window);
    assert_eq!(stream.stats.decode_errors, 0);
}

/// Interrupted worker service resumes within bounded work, retaining a full intake window.
#[test]
fn reclaimed_worker_service_does_not_take_the_next_intake_allocation() {
    let mut stream = stream_with_ready_worker_service();
    let other_light = SubChunkKey::new(1, -12, 0, 0);
    queue_completed_light(&mut stream, other_light);
    let window = client_world::ingestion::MAX_ADMITTED_HEAVY_EVENTS;
    for sequence in 1..=window as u64 {
        queue_decoded_air_column(&mut stream, sequence);
    }
    let reclaim = Arc::new(AtomicBool::new(false));
    stream.budget.service_yield = Some(Arc::clone(&reclaim));
    stream.budget.frame_deadline = Some(Instant::now() - Duration::from_secs(1));
    stream.budget.after_service_item = Some(|stream, kind| {
        if kind == "decode_result" {
            stream
                .budget
                .service_yield
                .as_ref()
                .unwrap()
                .store(true, Ordering::Release);
        }
    });
    let interrupted = stream.poll([0.0; 3], 1);
    assert_eq!(interrupted.decoded_results, 1);
    assert_eq!(stream.committed_sequence(), 0);

    reclaim.store(false, Ordering::Release);
    stream.budget.after_service_item = None;
    stream.budget.frame_deadline = Some(Instant::now() + Duration::from_secs(60));
    let resumed = stream.poll([0.0; 3], 1);
    assert_eq!(
        resumed.light_results, 1,
        "only bounded worker progress precedes intake"
    );
    assert!(stream.lighting.jobs.in_flight.contains_key(&other_light));
    assert_eq!(resumed.decoded_results, window - 1);
    assert_eq!(resumed.commit_steps, window);
    assert_eq!(stream.committed_sequence(), window as u64);
    assert!(stream.decode.decode_rx.is_empty());
    assert_eq!(stream.order.heavy_capacity(), window);
}

/// An already raised reclaim stops downstream acceptance and admission as well as intake.
#[test]
fn raised_reclaim_leaves_ready_worker_results_queued() {
    let mut stream = stream_with_ready_worker_service();
    stream.budget.service_yield = Some(Arc::new(AtomicBool::new(true)));
    let report = stream.poll([0.0; 3], 1);
    assert_eq!(report, WorldStreamPoll::default());
    assert_eq!(stream.lighting.rx.len(), 1);
    assert_eq!(stream.lighting.in_flight_batches.len(), 1);
    assert_eq!(stream.mesh.mesh_rx.len(), 1);
    assert_eq!(stream.mesh.admitted_mesh_jobs.load(Ordering::Acquire), 1);
}

/// Retained worker senders cannot keep a retired stream's queued mesh permits charged.
#[test]
fn dropping_stream_releases_queued_mesh_permits() {
    let stream = stream_with_ready_worker_service();
    let admitted = Arc::clone(&stream.mesh.admitted_mesh_jobs);
    let sender = stream.mesh.mesh_tx.clone();
    assert_eq!(admitted.load(Ordering::Acquire), 1);
    drop(stream);
    assert_eq!(admitted.load(Ordering::Acquire), 0);
    drop(sender);
}

/// Queues `count` inline air columns with their decodes already completed.
fn stream_with_decoded_columns(count: u64) -> WorldStream {
    let mut stream = block_entity_visual_stream();
    for sequence in 1..=count {
        stream
            .submit(sequence, inline_air_event(sequence as i32))
            .unwrap();
    }
    while let Some(queued) = stream.decode.pending_decode.pop_front() {
        stream.decode.in_flight_decode_jobs += 1;
        let completion = queued.job.run(queued.queued_at);
        stream.decode.decode_tx.send(completion).unwrap();
    }
    stream
}

/// A poll skips a result whose publication is still in progress instead of waiting on its
/// producer, and collects it on the next poll.
#[test]
fn poll_skips_a_result_still_being_published() {
    let mut stream = stream_with_decoded_columns(1);
    let completion = stream.decode.decode_rx.try_recv().unwrap();
    let sender = stream.decode.decode_tx.clone();
    let (holding, held) = crossbeam_channel::bounded(0);
    let (release, released) = crossbeam_channel::bounded::<()>(0);
    let producer = std::thread::spawn(move || {
        let publish = sender.reserve_publication();
        holding.send(()).unwrap();
        let _ = released.recv();
        publish(completion);
    });
    held.recv().unwrap();
    stream.budget.frame_deadline = Some(Instant::now() + Duration::from_secs(60));
    let frame = std::thread::spawn(move || {
        let report = stream.poll([0.0; 3], 0);
        (stream, report)
    });
    test_time::eventually("the poll finishes while publication is held", || {
        frame.is_finished()
    });
    drop(release);
    producer.join().unwrap();
    let (mut stream, report) = frame.join().unwrap();
    assert_eq!(report.decoded_results, 0);
    assert_eq!(stream.decode.decode_rx.len(), 1);

    stream.budget.frame_deadline = Some(Instant::now() + Duration::from_secs(60));
    let report = stream.poll([0.0; 3], 0);
    assert_eq!(report.decoded_results, 1);
    assert_eq!(stream.committed_sequence(), 1);
}

/// A reclaim request stops a poll before its next heavy commit even with a whole slice left.
#[test]
fn raised_service_yield_stops_before_the_next_heavy_commit() {
    let mut stream = stream_with_decoded_columns(8);
    while let Ok(completion) = stream.decode.decode_rx.try_recv() {
        stream.accept_decode_completion(completion);
    }
    stream.budget.service_yield = Some(Arc::new(AtomicBool::new(true)));
    stream.budget.frame_deadline = Some(Instant::now() + Duration::from_secs(60));
    stream.poll([0.0; 3], 0);
    assert_eq!(stream.committed_sequence(), 0);

    stream.budget.service_yield = Some(Arc::new(AtomicBool::new(false)));
    stream.budget.frame_deadline = Some(Instant::now() + Duration::from_secs(60));
    let report = stream.poll([0.0; 3], 0);
    assert_eq!(
        stream.committed_sequence(),
        8,
        "an unraised flag leaves the slice intact"
    );
    assert_eq!(report.commit_steps, 8, "the report counts the progress");
}

/// After a full allocation of service polling, the frame accepts decode results but leaves
/// chunk-data commits to the service. Less polling keeps the frame's usual guaranteed commit,
/// so a service starved of execution time never stalls terrain.
#[test]
fn frame_poll_leaves_chunk_data_after_a_full_service_poll_allocation() {
    let mut stream = stream_with_decoded_columns(4);
    stream.budget.between_frames_service = true;
    stream.budget.service_poll_time = stream.budget.poll_budget;
    stream.begin_frame_work();
    let report = stream.poll([0.0; 3], 0);
    assert!(report.decoded_results > 0);
    assert_eq!(stream.committed_sequence(), 0);

    stream.budget.service_poll_time = Duration::ZERO;
    stream.budget.frame_deadline = Some(Instant::now());
    stream.poll([0.0; 3], 0);
    assert_eq!(
        stream.committed_sequence(),
        1,
        "the frame's guaranteed heavy commit"
    );
}

/// With no frame-thread poll at all, the service commits decoded terrain between frames and
/// hands the stream back with that work recorded.
#[test]
fn service_commits_decoded_terrain_without_a_frame_poll() {
    let mut service = WorldStreamService::spawn().unwrap();
    let mut stream = stream_with_decoded_columns(4);
    let mut decoded = 0;
    let started = Instant::now();
    while stream.committed_sequence() < 4 {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "service made no progress"
        );
        service.launch(stream, [0.0; 3], 0);
        assert!(service.is_servicing());
        test_time::idle();
        let serviced = service.reclaim().expect("the service holds the stream");
        assert!(!service.is_servicing());
        assert!(serviced.held >= serviced.busy);
        decoded += serviced.report.decoded_results;
        stream = serviced.stream;
    }
    assert_eq!(decoded, 4);
    assert!(
        service.reclaim().is_none(),
        "nothing is held once reclaimed"
    );
}

/// Decoded terrain, and the light and mesh work its commit queues, keep a loan worth waking the
/// service for until frame polls finish it; the settled stream has nothing left for a slice.
#[test]
fn decoded_terrain_is_service_work_until_settled() {
    let mut stream = stream_with_decoded_columns(4);
    assert!(stream.has_service_work());
    test_time::eventually("frame polls settle the decoded terrain", || {
        stream.budget.frame_deadline = Some(Instant::now() + Duration::from_secs(60));
        stream.poll([0.0; 3], 64);
        !stream.has_service_work()
    });
    assert_eq!(stream.committed_sequence(), 4);
}

/// Dropping the service while it holds a stream drops that stream before returning, rather
/// than leaving it on a detached thread past application shutdown.
#[test]
fn dropping_a_servicing_service_drops_its_stream() {
    let mut service = WorldStreamService::spawn().unwrap();
    let stream = stream_with_decoded_columns(2);
    let witness = Arc::clone(&stream.mesh.admitted_mesh_jobs);
    service.launch(stream, [0.0; 3], 0);
    drop(service);
    assert_eq!(Arc::strong_count(&witness), 1);
}

/// Offloaded foreground polling reserves lighting and meshing time inside its smaller limit,
/// even when ingress already started the normal frame allocation.
#[test]
fn service_poll_clamps_the_commit_deadline_after_frame_work_started() {
    let mut stream = block_entity_visual_stream();
    stream.budget.between_frames_service = true;
    stream.budget.service_poll_time = stream.budget.poll_budget;
    stream.begin_frame_work();
    let now = stream.budget.frame_deadline.unwrap() - stream.budget.poll_budget;
    let frame_deadline = stream.begin_poll_work(now);
    let allocation = super::super::commit_budget::WORLD_POLL_BUDGET_FLOOR;
    assert_eq!(frame_deadline, now + allocation);
    assert_eq!(stream.budget.poll_deadline, Some(now + allocation / 2));
}

/// Starting the next poll never grants more time to an already exhausted commit lane.
#[test]
fn service_poll_preserves_an_earlier_commit_deadline() {
    let mut stream = block_entity_visual_stream();
    stream.budget.between_frames_service = true;
    stream.budget.service_poll_time = stream.budget.poll_budget;
    let now = Instant::now();
    let expired = now - Duration::from_millis(1);
    stream.budget.frame_deadline = Some(now + stream.budget.poll_budget);
    stream.budget.poll_deadline = Some(expired);
    stream.begin_poll_work(now);
    assert_eq!(stream.budget.poll_deadline, Some(expired));
}

/// A removal-only slice makes progress even without worker results or dispatched jobs; the
/// service must keep polling the remaining removals instead of treating that slice as idle.
#[test]
fn service_poll_reports_removal_progress_with_more_removals_ready() {
    let mut stream = block_entity_visual_stream();
    for x in 0..4 {
        stream.mark_dirty_exact(SubChunkKey::new(0, x, 0, 0), Instant::now());
    }
    stream.budget.frame_deadline = Some(Instant::now());
    let report = stream.poll([0.0; 3], 4);
    assert_eq!(stream.mesh.mesh_changes.len(), 1);
    assert_eq!(stream.mesh.mesh_jobs.pending.len(), 3);
    assert!(stream.mesh.mesh_jobs.in_flight.is_empty());
    assert_eq!(report.mesh_changes_queued, 1);
    assert_ne!(report, WorldStreamPoll::default());
}

/// Reclaim stops independent control commits as well as terrain commits.
#[test]
fn raised_service_yield_stops_light_commits() {
    let mut stream = block_entity_visual_stream();
    stream.budget.service_yield = Some(Arc::new(AtomicBool::new(true)));
    stream.commit(1).unwrap();
    assert_eq!(stream.committed_sequence(), 0);
    stream.budget.service_yield = None;
    stream.apply_ready();
    assert_eq!(stream.committed_sequence(), 1);
}

/// An expired poll cannot retire an entire teleported view before checking its budget.
#[test]
fn expired_poll_resumes_retention_before_later_commits() {
    let mut stream = block_entity_visual_stream();
    stream
        .submit(1, WorldEvent::ChunkRadiusUpdated(16))
        .unwrap();
    for x in -16..=16 {
        let column = ChunkKey::new(0, x, 0);
        stream.residency.loaded_columns.insert(column);
        stream.record_known_air(SubChunkKey::from_chunk(column, 0));
    }
    stream.budget.between_frames_service = true;
    stream.retain_local([3200.0, 0.0, 0.0]);
    stream.budget.frame_deadline = Some(Instant::now());
    stream.poll([3200.0, 0.0, 0.0], 0);
    assert!(
        stream.loaded_column_count() > 0,
        "retention yields between columns"
    );
    assert!(
        stream.loaded_column_count() < 33,
        "retention makes progress"
    );

    stream.budget.service_yield = Some(Arc::new(AtomicBool::new(true)));
    stream.commit(2).unwrap();
    assert_eq!(
        stream.committed_sequence(),
        1,
        "retention precedes the later commit"
    );
    let remaining = stream.loaded_column_count();
    stream.poll([3200.0, 0.0, 0.0], 0);
    assert_eq!(
        stream.loaded_column_count(),
        remaining,
        "reclaim performs no new item"
    );

    stream.budget.service_yield = None;
    test_time::eventually("retention and its following commit", || {
        stream.poll([3200.0, 0.0, 0.0], 0);
        stream.committed_sequence() == 2
    });
    assert_eq!(stream.loaded_column_count(), 0);
}

/// Repeated ingress calls share one maintenance guarantee and cannot drain a paused view.
#[test]
fn expired_frame_ingress_keeps_retention_bounded() {
    let mut stream = block_entity_visual_stream();
    stream
        .submit(1, WorldEvent::ChunkRadiusUpdated(16))
        .unwrap();
    for x in -16..=16 {
        let column = ChunkKey::new(0, x, 0);
        stream.residency.loaded_columns.insert(column);
        stream.record_known_air(SubChunkKey::from_chunk(column, 0));
    }
    stream.budget.between_frames_service = true;
    stream.retain_local([3200.0, 0.0, 0.0]);
    stream.begin_frame_work();
    stream.budget.poll_deadline = Some(Instant::now());
    stream.commit(2).unwrap();
    assert_eq!(stream.loaded_column_count(), 32);
    for _ in 0..16 {
        stream.apply_ready();
    }
    assert_eq!(stream.loaded_column_count(), 32, "one shared progress item");
    assert_eq!(
        stream.committed_sequence(),
        1,
        "later ingress remains fenced"
    );
}

/// A server teleport does not retire the whole source view inside its control commit.
#[test]
fn server_teleport_retirement_shares_the_frame_allocation() {
    for confirmed in [false, true] {
        let mut stream = block_entity_visual_stream();
        if confirmed {
            stream.retention.chunk_radius = Some(16);
            stream.reevaluate_chunk_retention();
        }
        for x in -16..=16 {
            let column = ChunkKey::new(0, x, 0);
            stream.residency.loaded_columns.insert(column);
            stream.record_known_air(SubChunkKey::from_chunk(column, 0));
        }
        stream.budget.between_frames_service = true;
        stream.begin_frame_work();
        stream.budget.poll_deadline = Some(Instant::now());
        stream
            .submit(
                1,
                WorldEvent::MovePlayer(MovePlayerEvent {
                    runtime_id: stream.authority.local_player_runtime_id(),
                    position: [3200.0, 0.0, 0.0],
                    mode: MovePlayerMode::Teleport,
                    ..Default::default()
                }),
            )
            .unwrap();
        assert_eq!(stream.loaded_column_count(), 32, "confirmed: {confirmed}");
        stream.commit(2).unwrap();
        assert_eq!(stream.committed_sequence(), 1);
        test_time::eventually("server teleport retirement", || {
            stream.poll([3200.0, 0.0, 0.0], 0);
            stream.committed_sequence() == 2
        });
        assert_eq!(stream.loaded_column_count(), 0);
    }
}

/// A spent slice retires one complete solve, leaving the next batch for another poll.
#[test]
fn expired_poll_retires_one_complete_light_column() {
    let mut stream = light_scheduler::lit_stream(1);
    let keys = (0..8)
        .map(|y| SubChunkKey::new(1, 0, y, 0))
        .collect::<Vec<_>>();
    for &key in &keys {
        stream.record_known_air(key);
    }
    stream.mark_light_changed_sources(keys.iter().copied());
    assert_eq!(stream.dispatch_light_jobs([8.0; 3], 1), keys.len());
    test_time::eventually("whole light column published", || {
        stream.lighting.rx.len() == keys.len()
    });
    let next = SubChunkKey::new(1, 4, 0, 0);
    queue_completed_light(&mut stream, next);
    stream.budget.frame_deadline = Some(Instant::now());
    let report = stream.poll([8.0; 3], 0);
    assert_eq!(report.light_results, keys.len());
    assert!(keys.iter().all(|&key| stream.light_is_current(key)));
    assert_eq!(stream.lighting.in_flight_batches.len(), 1);
    assert!(stream.lighting.jobs.in_flight.contains_key(&next));
}

/// A spent preparation slice starts one section and preserves the rest for later solves.
#[test]
fn expired_light_preparation_resumes_the_lower_sections() {
    let mut stream = light_scheduler::lit_stream(1);
    let keys = [0, 1, 2].map(|y| SubChunkKey::new(1, 0, y, 0));
    for key in keys {
        stream.record_known_air(key);
    }
    stream.mark_light_changed_sources(keys);
    stream.budget.poll_deadline = Some(Instant::now());
    assert_eq!(stream.dispatch_light_jobs([8.0; 3], 1), 1);
    assert!(stream.lighting.jobs.in_flight.contains_key(&keys[2]));
    assert!(stream.lighting.jobs.pending.contains_key(&keys[0]));
    assert!(stream.lighting.jobs.pending.contains_key(&keys[1]));
    stream.budget.poll_deadline = None;
    light_scheduler::settle_light(&mut stream, [8.0; 3]);
    assert!(keys.into_iter().all(|key| stream.light_is_current(key)));
}

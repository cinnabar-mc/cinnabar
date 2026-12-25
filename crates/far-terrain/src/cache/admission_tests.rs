use super::*;

/// A non-empty terrain probe that can match a persisted map.
pub(super) fn surface(height: i16) -> EncodedSummary {
    ColumnSummary::flat(height, crate::MaterialId::from_network_hash(1)).encode()
}

/// Starts a resolved visit above a persisted older column's version.
pub(super) fn resolved_cache(
    root: &std::path::Path,
    level: u64,
) -> (FarTerrainCache, NamespaceKey) {
    let mut cache = FarTerrainCache::new(FarTerrainConfig::default(), Some(root.into()), 100);
    cache.enter_world("remote:cache.example:1", level, 0);
    let namespace = cache.world.unwrap().namespace(0);
    cache.namespace = Some(namespace);
    assert!(cache.disk.as_ref().unwrap().write(
        namespace,
        RegionPos::of(ColumnPos::new(0, 0)),
        vec![(
            0,
            Versioned {
                version: 1,
                summary: surface(64)
            }
        )],
    ));
    cache.sync();
    cache.disk.as_ref().unwrap().events().for_each(drop);
    (cache, namespace)
}

/// Occupies every operation slot with unread results, without blocking the IO worker.
fn fill_admission(cache: &FarTerrainCache) {
    let disk = cache.disk.as_ref().unwrap();
    for _ in 0..crate::disk::MAX_PENDING_OPERATIONS {
        assert!(disk.resolve(
            cache.world.unwrap(),
            u64::MAX,
            ResolutionIntent::Probed,
            Vec::new()
        ));
    }
    cache.sync();
    assert!(!disk.resolve(
        cache.world.unwrap(),
        u64::MAX,
        ResolutionIntent::Probed,
        Vec::new()
    ));
}

/// Reads a stored column while delivering every other completion to its cache owner.
fn stored(
    cache: &mut FarTerrainCache,
    namespace: NamespaceKey,
    pos: ColumnPos,
) -> Option<Versioned> {
    assert!(
        cache
            .disk
            .as_ref()
            .unwrap()
            .load(namespace, RegionPos::of(pos))
    );
    cache.sync();
    let mut budget = SummaryBudget::new(usize::MAX, usize::MAX);
    if let Some(mut pending) = cache.pending_event.take() {
        assert!(cache.apply_event(&mut pending, &mut budget));
    }
    let mut found = None;
    loop {
        let Some(event) = cache.disk.as_ref().unwrap().events().next() else {
            break;
        };
        if let crate::DiskEvent::Loaded {
            namespace: loaded,
            region,
            columns,
            ..
        } = &event
            && *loaded == namespace
            && *region == RegionPos::of(pos)
        {
            found = columns
                .iter()
                .find(|(column_pos, _)| *column_pos == pos)
                .map(|(_, column)| column.clone());
        }
        cache.receive_event(event);
        if let Some(mut pending) = cache.pending_event.take() {
            assert!(cache.apply_event(&mut pending, &mut budget));
        }
    }
    found
}

/// A refused empty-probe reservation cannot later reuse the matching lobby's epoch.
#[test]
fn uncertain_visit_keeps_fresh_intent_after_admission_retry() {
    let root = tempfile::tempdir().unwrap();
    let now = Instant::now();
    let (mut cache, previous) = resolved_cache(root.path(), 0);
    fill_admission(&cache);
    cache.begin_uncertain_visit("remote:cache.example:1", 0);
    assert!(!cache.resolving);
    cache.admit(0, ColumnPos::new(0, 0), surface(64), now);
    cache.disk.as_ref().unwrap().events().for_each(drop);
    cache.poll(now + WORLD_PROBE_TIMEOUT);
    cache.sync();
    cache.poll(now + WORLD_PROBE_TIMEOUT);
    assert_ne!(cache.namespace().unwrap(), previous);
}

/// Retiring an uncertain visit preserves fresh identity for its final matching columns.
#[test]
fn uncertain_retirement_keeps_fresh_intent_after_admission_retry() {
    let root = tempfile::tempdir().unwrap();
    let now = Instant::now();
    let (mut cache, previous) = resolved_cache(root.path(), 0);
    let pos = ColumnPos::new(0, 0);
    let previous_version = stored(&mut cache, previous, pos).unwrap().version;
    fill_admission(&cache);
    cache.begin_uncertain_visit("remote:cache.example:1", 0);
    let session = cache.retire_session().unwrap();
    cache.leave_world();
    cache.disk.as_ref().unwrap().events().for_each(drop);
    let mut session = session;
    session.add_probe(pos, &surface(64));
    cache.persist(session, [(pos, surface(64))], now);
    cache.sync();
    assert_eq!(
        stored(&mut cache, previous, pos).unwrap().version,
        previous_version
    );
}

/// A deferred migration survives departure, even with no columns left to trigger a write.
#[test]
fn diverged_retirement_retries_migration_before_late_batches() {
    for reconnects in 0..=2 {
        let root = tempfile::tempdir().unwrap();
        let now = Instant::now();
        let (mut cache, previous) = resolved_cache(root.path(), 42);
        let pos = ColumnPos::new(300, 0);
        cache.admit(0, pos, surface(90), now);
        cache.flush_all();
        cache.sync();
        cache.poll(now);
        fill_admission(&cache);
        cache.diverge();
        assert!(!cache.resolving);
        let session = cache.retire_session().unwrap();
        cache.leave_world();
        for visit in 0..reconnects {
            cache.begin_uncertain_visit("remote:cache.example:1", visit);
        }
        if reconnects > 1 {
            cache.admit(0, pos, surface(20), now);
        }
        cache.disk.as_ref().unwrap().events().for_each(drop);
        cache.poll(now);
        cache.sync();
        assert!(stored(&mut cache, previous, pos).is_none());
        let disk = cache.disk.as_ref().unwrap();
        assert!(disk.resolve(session.world, session.entry, session.intent, Vec::new()));
        cache.sync();
        let migrated = disk
            .events()
            .find_map(|event| match event {
                crate::DiskEvent::Resolved { epoch, .. } => Some(session.world.namespace(epoch)),
                _ => None,
            })
            .unwrap();
        assert_ne!(migrated, previous);
        assert_eq!(
            stored(&mut cache, previous, ColumnPos::new(0, 0))
                .unwrap()
                .summary
                .hash,
            surface(64).hash
        );
        assert_eq!(
            stored(&mut cache, migrated, pos).unwrap().summary.hash,
            surface(90).hash
        );
        for x in [400, 500] {
            let late = ColumnPos::new(x, 0);
            cache.persist(session.clone(), [(late, surface(80))], now);
            cache.sync();
            assert_eq!(
                stored(&mut cache, migrated, late).unwrap().summary.hash,
                surface(80).hash
            );
            assert!(stored(&mut cache, previous, late).is_none());
        }
    }
}

/// Repeated edits coalesce and novel regions cannot grow retained maps without a consumer.
#[test]
fn pending_region_reservations_bound_dirty_and_in_flight_payloads() {
    let root = tempfile::tempdir().unwrap();
    let mut cache = FarTerrainCache::new(FarTerrainConfig::default(), Some(root.path().into()), 1);
    cache.enter_world("remote:cache.example:1", 1, 0);
    let namespace = cache.world.unwrap().namespace(0);
    cache.namespace = Some(namespace);
    let now = Instant::now();
    let summary = ColumnSummary::default().encode();
    for version in 1..=1000 {
        let pos = ColumnPos::new(version as i32 * REGION_SIDE, 0);
        cache.queue_write(
            namespace,
            pos,
            Versioned {
                version,
                summary: summary.clone(),
            },
            now,
        );
        cache.flush_all();
        assert!(cache.pending.len() <= MAX_PENDING_WRITE_REGIONS);
    }
    let pos = *cache
        .pending
        .values()
        .next()
        .unwrap()
        .columns
        .keys()
        .next()
        .unwrap();
    cache.queue_write(
        namespace,
        pos,
        Versioned {
            version: 2000,
            summary: summary.clone(),
        },
        now,
    );
    cache.queue_write(
        namespace,
        pos,
        Versioned {
            version: 2001,
            summary,
        },
        now,
    );
    // Free admission and let the pending newest version progress.
    cache.sync();
    for _ in 0..20 {
        cache.poll(now);
        cache.flush_all();
        cache.sync();
    }
    cache
        .disk
        .as_ref()
        .unwrap()
        .load(namespace, RegionPos::of(pos));
    cache.sync();
    let versions: Vec<_> = cache
        .disk
        .as_ref()
        .unwrap()
        .events()
        .flat_map(|event| match event {
            crate::DiskEvent::Loaded { columns, .. } => columns,
            _ => Vec::new(),
        })
        .collect();
    assert!(
        versions
            .iter()
            .any(|(loaded, column)| *loaded == pos && column.version == 2001)
    );
}

/// Dropping a pending write must not let disk or an older retirement restore its terrain.
#[test]
fn refused_writes_do_not_restore_older_terrain_after_eviction() {
    let root = tempfile::tempdir().unwrap();
    let now = Instant::now();
    let (mut cache, namespace) = resolved_cache(root.path(), 42);
    let pos = ColumnPos::new(0, 0);
    let retirement = cache.retire_session().unwrap();
    for region in 1..=MAX_PENDING_WRITE_REGIONS {
        cache.admit(
            0,
            ColumnPos::new(region as i32 * REGION_SIDE, 0),
            surface(64),
            now,
        );
    }
    cache.admit(0, pos, surface(90), now);
    assert!(cache.queued(namespace, pos).is_none());
    cache.set_memory_budget(0);
    cache.set_memory_budget(FarTerrainConfig::default().memory_budget_bytes);
    cache.pending_event = Some(PendingEvent::Loaded {
        namespace,
        region: RegionPos::of(pos),
        columns: vec![(
            pos,
            Versioned {
                version: 1,
                summary: surface(64),
            },
        )]
        .into_iter(),
        after: None,
    });
    cache.poll(now);
    assert!(
        cache.store.version(pos).is_none(),
        "an old disk read restored rejected terrain"
    );
    cache.pending.insert(
        (namespace, RegionPos::of(pos)),
        PendingRegion {
            age: Some(BatchAge::Since(now)),
            in_flight: false,
            columns: BTreeMap::from([(
                pos,
                Versioned {
                    version: 2,
                    summary: surface(64),
                },
            )]),
        },
    );
    cache.pending_event = Some(PendingEvent::Loaded {
        namespace,
        region: RegionPos::of(pos),
        columns: Vec::new().into_iter(),
        after: None,
    });
    cache.poll(now);
    assert!(
        cache.store.version(pos).is_none(),
        "an old pending write restored rejected terrain"
    );
    cache.persist(retirement, [(pos, surface(64))], now);
    assert!(
        cache.store.version(pos).is_none(),
        "an old retirement restored rejected terrain"
    );
    cache.admit(0, pos, surface(100), now);
    assert_eq!(cache.store.encoded(pos).unwrap().hash, surface(100).hash);
}

/// A column waiting with a retired visit hides older copies from the next visit to its world.
#[test]
fn columns_held_for_a_retired_visit_outrank_older_copies() {
    let root = tempfile::tempdir().unwrap();
    let now = Instant::now();
    let (mut cache, namespace) = resolved_cache(root.path(), 42);
    let pos = ColumnPos::new(0, 0);
    let retirement = cache.retire_session().unwrap();
    for region in 1..=MAX_PENDING_WRITE_REGIONS {
        cache.admit(
            0,
            ColumnPos::new(region as i32 * REGION_SIDE, 0),
            surface(64),
            now,
        );
    }
    cache.begin_visit("remote:cache.example:1", 42, 0);
    cache.persist(retirement, [(pos, surface(90))], now);
    assert_eq!(cache.retired.as_ref().unwrap().columns.len(), 1);
    cache.namespace = Some(namespace);
    cache.pending_event = Some(PendingEvent::Loaded {
        namespace,
        region: RegionPos::of(pos),
        columns: vec![(
            pos,
            Versioned {
                version: 1,
                summary: surface(64),
            },
        )]
        .into_iter(),
        after: None,
    });
    cache.poll(now);
    assert_eq!(cache.store.version(pos), None);
}

/// A write the disk could not take hides the older file once memory drops the newer column.
#[test]
fn failed_writes_do_not_restore_older_terrain() {
    let root = tempfile::tempdir().unwrap();
    let now = Instant::now();
    let (mut cache, namespace) = resolved_cache(root.path(), 42);
    let pos = ColumnPos::new(0, 0);
    let file = root
        .path()
        .join(namespace.server.to_string())
        .join(namespace.directory())
        .join(RegionPos::of(pos).file_name());
    // A directory in place of the temporary file fails the write and keeps the older region.
    std::fs::create_dir(file.with_extension("lod.tmp")).unwrap();
    cache.admit(0, pos, surface(90), now);
    cache.flush_all();
    cache.sync();
    cache.poll(now);
    assert!(cache.queued(namespace, pos).is_none());
    cache.set_memory_budget(0);
    cache.set_memory_budget(FarTerrainConfig::default().memory_budget_bytes);
    cache.set_focus(pos, 1);
    cache.sync();
    cache.poll(now);
    assert_eq!(cache.store.version(pos), None);
}

/// Takes every writeback region, then has the column's write refused.
fn refuse(cache: &mut FarTerrainCache, namespace: NamespaceKey, pos: ColumnPos, now: Instant) {
    for region in 1..=MAX_PENDING_WRITE_REGIONS {
        cache.admit(
            0,
            ColumnPos::new(region as i32 * REGION_SIDE, 0),
            surface(64),
            now,
        );
    }
    cache.admit(0, pos, surface(90), now);
    assert!(cache.queued(namespace, pos).is_none());
}

/// A refused write must not hide other cached terrain, and lands once a region frees up.
#[test]
fn refused_writes_keep_the_older_cache_and_are_retried() {
    let root = tempfile::tempdir().unwrap();
    let now = Instant::now();
    let (mut cache, namespace) = resolved_cache(root.path(), 42);
    let (cached, refused) = (ColumnPos::new(0, 0), ColumnPos::new(-1, 0));
    refuse(&mut cache, namespace, refused, now);
    cache.set_focus(cached, 1);
    cache.sync();
    cache.poll(now);
    assert_eq!(cache.store.version(cached), Some(1));
    assert!(cache.refused.has_retries(), "no region is free yet");
    cache.flush_all();
    cache.sync();
    cache.poll(now);
    assert!(!cache.refused.has_retries());
    assert_eq!(
        stored(&mut cache, namespace, refused).map(|column| column.summary.hash),
        Some(surface(90).hash)
    );
}

/// No refused region starves, however many wait behind the ones being written.
#[test]
fn every_refused_region_is_written() {
    let root = tempfile::tempdir().unwrap();
    let now = Instant::now();
    let (mut cache, namespace) = resolved_cache(root.path(), 42);
    let columns: Vec<_> = (1..=4 * MAX_PENDING_WRITE_REGIONS as i32)
        .map(|region| ColumnPos::new(region * REGION_SIDE, 0))
        .collect();
    for pos in &columns {
        cache.admit(0, *pos, surface(90), now);
    }
    for _ in 0..columns.len() {
        assert!(cache.pending.len() <= MAX_PENDING_WRITE_REGIONS);
        cache.flush_all();
        cache.sync();
        cache.poll(now);
    }
    assert!(!cache.refused.has_retries());
    for pos in columns {
        assert_eq!(
            stored(&mut cache, namespace, pos).map(|column| column.summary.hash),
            Some(surface(90).hash),
            "{pos:?}"
        );
    }
}

/// A world switch still writes what the last world was refused and hides none of the next
/// world's older cache.
#[test]
fn a_world_switch_carries_no_refusal_into_the_next_world() {
    let root = tempfile::tempdir().unwrap();
    let now = Instant::now();
    let (mut cache, namespace) = resolved_cache(root.path(), 42);
    let (cached, refused) = (ColumnPos::new(0, 0), ColumnPos::new(-1, 0));
    refuse(&mut cache, namespace, refused, now);
    cache.begin_visit("remote:cache.example:1", 43, 0);
    assert!(!cache.refused.has_retries());
    let next = cache.world.unwrap().namespace(0);
    cache.namespace = Some(next);
    cache.sync();
    cache.poll(now);
    assert!(cache.disk.as_ref().unwrap().write(
        next,
        RegionPos::of(cached),
        vec![(
            0,
            Versioned {
                version: 1,
                summary: surface(70)
            }
        )],
    ));
    cache.set_focus(cached, 1);
    for _ in 0..2 {
        cache.sync();
        cache.poll(now);
    }
    assert_eq!(cache.store.version(cached), Some(1));
    assert_eq!(
        stored(&mut cache, namespace, refused).map(|column| column.summary.hash),
        Some(surface(90).hash)
    );
}

/// A lost version outranks older copies only while late summaries of its world can arrive.
#[test]
fn refusals_end_once_their_world_is_no_longer_the_last_one() {
    let root = tempfile::tempdir().unwrap();
    let (mut cache, namespace) = resolved_cache(root.path(), 42);
    let (world, pos) = (namespace.world(), ColumnPos::new(0, 0));
    cache.refused.record(world, pos, 50, false);
    cache.begin_visit("remote:cache.example:1", 43, 0);
    assert!(cache.refused.outranks(world, pos, 49));
    assert!(!cache.refused.outranks(world, pos, 50));
    cache.begin_visit("remote:cache.example:1", 44, 0);
    assert!(!cache.refused.outranks(world, pos, 49));
}

/// Refusals stay bounded, forgetting regions that can no longer be written before those that can.
#[test]
fn refused_regions_are_bounded() {
    let world = WorldKey {
        server: ServerKey::from_destination("remote:cache.example:1"),
        dimension: 0,
        level: 42,
    };
    let column = |region: usize| ColumnPos::new(region as i32 * REGION_SIDE, 0);
    let regions = crate::config::MAX_REFUSED_REGIONS + 10;
    let mut refused = RefusedWrites::default();
    refused.record(world, column(0), 1, true);
    for region in 1..regions {
        refused.record(world, column(region), region as u64 + 1, false);
    }
    let kept: Vec<_> = (0..regions)
        .filter(|region| refused.outranks(world, column(*region), 0))
        .collect();
    assert_eq!(kept.len(), crate::config::MAX_REFUSED_REGIONS);
    assert_eq!(kept[..2], [0, 11]);
    assert!(refused.has_retries());
}

/// Replacing a visit that could not flush must not restore its older persisted terrain.
#[test]
fn saturated_retirements_do_not_restore_discarded_versions() {
    for preserve_migration in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let now = Instant::now();
        let (mut cache, namespace) = resolved_cache(root.path(), 42);
        fill_admission(&cache);
        if preserve_migration {
            cache.diverge();
        }
        cache.begin_visit("remote:cache.example:1", 42, 0);
        let pos = ColumnPos::new(0, 0);
        cache.admit(0, pos, surface(90), now);
        cache.begin_visit("remote:cache.example:1", 43, 0);
        cache.begin_visit("remote:cache.example:1", 42, 0);
        cache.disk.as_ref().unwrap().events().for_each(drop);
        cache.namespace = Some(namespace);
        cache.pending_event = Some(PendingEvent::Loaded {
            namespace,
            region: RegionPos::of(pos),
            columns: vec![(
                pos,
                Versioned {
                    version: 1,
                    summary: surface(64),
                },
            )]
            .into_iter(),
            after: None,
        });
        cache.poll(now);
        assert!(
            cache.store.version(pos).is_none(),
            "an abandoned retirement restored older terrain"
        );
    }
}

/// Clean shutdown drains retained writes even while unread events consume every IO slot.
#[test]
fn saturated_shutdown_persists_retained_regions() {
    let root = tempfile::tempdir().unwrap();
    let now = Instant::now();
    let (mut cache, namespace) = resolved_cache(root.path(), 42);
    for region in 1..=2 {
        cache.admit(0, ColumnPos::new(region * REGION_SIDE, 0), surface(90), now);
        cache.flush_all();
    }
    cache.sync();
    let disk = cache.disk.as_ref().unwrap();
    for _ in 0..crate::disk::MAX_PENDING_OPERATIONS {
        disk.resolve(
            cache.world.unwrap(),
            u64::MAX,
            ResolutionIntent::Probed,
            Vec::new(),
        );
    }
    cache.sync();
    let pos = ColumnPos::new(3 * REGION_SIDE, 0);
    cache.admit(0, pos, surface(100), now);
    cache.leave_world();
    cache.sync();
    drop(cache);
    let mut reader =
        FarTerrainCache::new(FarTerrainConfig::default(), Some(root.path().into()), 1000);
    reader.enter_world("remote:cache.example:1", 42, 0);
    assert_eq!(
        stored(&mut reader, namespace, pos).map(|column| column.summary.hash),
        Some(surface(100).hash)
    );
}

/// Shutdown drains retained unresolved columns across more regions than writeback can hold.
#[test]
fn shutdown_resolves_and_drains_more_than_one_writeback_batch() {
    let root = tempfile::tempdir().unwrap();
    let now = Instant::now();
    let mut cache =
        FarTerrainCache::new(FarTerrainConfig::default(), Some(root.path().into()), 100);
    cache.enter_world("remote:cache.example:1", 42, 0);
    for region in 0..MAX_PENDING_WRITE_REGIONS + 1 {
        cache.admit(
            0,
            ColumnPos::new(region as i32 * REGION_SIDE, 0),
            surface(90),
            now,
        );
    }
    cache.sync();
    cache.poll_budgeted(now, &mut SummaryBudget::new(0, 0));
    let namespace = cache.namespace().unwrap();
    cache.finish();
    drop(cache);
    let mut reader =
        FarTerrainCache::new(FarTerrainConfig::default(), Some(root.path().into()), 1000);
    reader.enter_world("remote:cache.example:1", 42, 0);
    for region in 0..MAX_PENDING_WRITE_REGIONS + 1 {
        let pos = ColumnPos::new(region as i32 * REGION_SIDE, 0);
        assert_eq!(
            stored(&mut reader, namespace, pos).map(|column| column.summary.hash),
            Some(surface(90).hash)
        );
    }
}

/// Edits after submission retain their own oldest batching age across acknowledgements.
#[test]
fn acknowledged_batches_do_not_age_newer_edits() {
    let root = tempfile::tempdir().unwrap();
    let now = Instant::now();
    let (mut cache, namespace) = resolved_cache(root.path(), 42);
    let pos = ColumnPos::new(0, 0);
    cache.admit(0, pos, surface(90), now);
    cache.flush_all();
    cache.sync();
    let first = now + REGION_FLUSH_AFTER;
    let second = first + REGION_FLUSH_AFTER / 2;
    cache.admit(0, pos, surface(100), first);
    cache.admit(0, pos, surface(110), second);
    cache.poll(second);
    cache.sync();
    assert_eq!(
        stored(&mut cache, namespace, pos).unwrap().summary.hash,
        surface(90).hash
    );
    cache.poll(first + REGION_FLUSH_AFTER);
    cache.sync();
    assert_eq!(
        stored(&mut cache, namespace, pos).unwrap().summary.hash,
        surface(110).hash
    );
    let next = first + REGION_FLUSH_AFTER * 2;
    cache.admit(0, pos, surface(120), next);
    cache.poll(next);
    cache.sync();
    assert_eq!(
        stored(&mut cache, namespace, pos).unwrap().summary.hash,
        surface(110).hash
    );
    cache.poll(next + REGION_FLUSH_AFTER);
    cache.sync();
    assert_eq!(
        stored(&mut cache, namespace, pos).unwrap().summary.hash,
        surface(120).hash
    );
}

/// Untimed retirement work stays immediately due when later timed edits join its batch.
#[test]
fn retirement_batches_keep_their_immediate_flush_age() {
    let root = tempfile::tempdir().unwrap();
    let now = Instant::now();
    let mut cache =
        FarTerrainCache::new(FarTerrainConfig::default(), Some(root.path().into()), 100);
    cache.enter_world("remote:cache.example:1", 42, 0);
    for x in 0..=WORLD_PROBE_COLUMNS {
        cache.admit(0, ColumnPos::new(x as i32, 0), surface(90), now);
    }
    cache.sync();
    cache.poll_budgeted(now, &mut SummaryBudget::new(1, usize::MAX));
    let namespace = cache.namespace().unwrap();
    let pos = ColumnPos::new(WORLD_PROBE_COLUMNS as i32, 0);
    cache.flush_all();
    cache.sync();
    cache.leave_world();
    let late = now + REGION_FLUSH_AFTER / 2;
    cache.admit(0, pos, surface(120), late);
    cache.poll(late);
    cache.sync();
    assert_eq!(
        stored(&mut cache, namespace, pos).unwrap().summary.hash,
        surface(120).hash
    );
}

/// Caller corruption and exhausted persisted clocks cannot wrap live ordering.
#[test]
fn exhausted_clocks_recover_before_admission_and_new_visits() {
    let now = Instant::now();
    for base in [u64::MAX, u64::MAX - 1, crate::region::MAX_VERSION - 1] {
        let mut cache = FarTerrainCache::new(FarTerrainConfig::default(), None, base);
        cache.enter_world("remote:cache.example:1", 1, 0);
        for _ in 0..3 {
            cache.admit(
                0,
                ColumnPos::new(0, 0),
                ColumnSummary::default().encode(),
                now,
            );
        }
        assert!(cache.store.version(ColumnPos::new(0, 0)).unwrap() < crate::region::MAX_VERSION);
        cache.begin_visit("remote:cache.example:1", 2, 0);
    }
}

/// A retirement captured before recovery cannot restore the abandoned high clock afterward.
#[test]
fn clock_recovery_invalidates_outstanding_retirement_handles() {
    let now = Instant::now();
    let mut cache = FarTerrainCache::new(
        FarTerrainConfig::default(),
        None,
        crate::region::MAX_VERSION - 1,
    );
    cache.enter_world("remote:cache.example:1", 1, 0);
    cache.start_resolving();
    let retired = cache.retire_session().unwrap();
    let pos = ColumnPos::new(0, 0);
    let live = ColumnSummary::default().encode();
    cache.admit(0, pos, live.clone(), now);
    let live_version = cache.store.version(pos).unwrap();
    cache.persist(retired, [(pos, live)], now);
    assert_eq!(cache.store.version(pos), Some(live_version));
}

/// A new retirement uses the recovered visit identity and can still publish its summaries.
#[test]
fn retirement_started_during_clock_recovery_remains_usable() {
    let now = Instant::now();
    let mut cache = FarTerrainCache::new(FarTerrainConfig::default(), None, 1);
    cache.enter_world("remote:cache.example:1", 1, 0);
    cache.start_resolving();
    cache.next_version = crate::region::MAX_VERSION;
    let session = cache.retire_session().unwrap();
    let pos = ColumnPos::new(0, 0);
    cache.persist(session, [(pos, ColumnSummary::default().encode())], now);
    assert_eq!(cache.store.version(pos), Some(1));
}

/// A probed visit whose resolution was refused under admission pressure retries on the next
/// poll instead of waiting for [`WORLD_PROBE_TIMEOUT`].
#[test]
fn probed_visit_retries_resolution_after_admission_refusal_without_waiting_for_timeout() {
    let root = tempfile::tempdir().unwrap();
    let now = Instant::now();
    let (mut cache, _) = resolved_cache(root.path(), 42);
    cache.begin_visit("remote:cache.example:1", 42, 2);
    fill_admission(&cache);
    for x in 0..WORLD_PROBE_COLUMNS as i32 {
        cache.admit(2, ColumnPos::new(x, 0), surface(96), now);
    }
    assert!(!cache.resolving, "saturated admission refused resolution");
    cache.disk.as_ref().unwrap().events().for_each(drop);
    cache.poll(now);
    assert!(cache.resolving, "poll retried refused probed resolution");
    cache.sync();
    cache.poll(now);
    assert_eq!(
        cache.namespace().map(|namespace| namespace.dimension),
        Some(2)
    );
}

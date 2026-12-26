use super::*;

/// A worker with a real index, without a background consumer.
fn worker(root: &Path, cap: u64) -> Worker {
    Worker {
        root: root.into(),
        bounds: DiskBounds {
            server_cap_bytes: cap,
            global_cap_bytes: cap,
        },
        index: None,
        early_reads: Default::default(),
        claimed: HashSet::new(),
        visits: HashMap::new(),
        observed_version: Arc::new(AtomicU64::new(0)),
        palette: Arc::default(),
    }
}

/// A failed oldest unlink stays accounted, later candidates are tried, and retry works.
#[test]
fn failed_eviction_keeps_physical_bytes_in_the_index() {
    let root = tempfile::tempdir().unwrap();
    let mut worker = worker(root.path(), 10);
    let server = ServerKey::from_destination("remote:cache.example:1");
    let paths = ["old", "next", "new"].map(|name| root.path().join(name));
    let mut index = FileIndex::default();
    for path in &paths {
        fs::write(path, [0; 10]).unwrap();
        index.record(path.clone(), server, 10);
    }
    worker.index = Some(index);
    worker.enforce_caps_with(|path| path != paths[0] && remove_cached_file(path));
    assert!(paths[0].exists());
    assert!(!paths[1].exists());
    assert!(!paths[2].exists());
    assert_eq!(worker.index().files.len(), 1);
    worker.bounds.server_cap_bytes = 0;
    worker.enforce_caps();
    assert!(!paths[0].exists());
    assert!(worker.index().files.is_empty());
}

/// A sparse oversized cache file is rejected before allocating its claimed length.
#[test]
fn oversized_region_is_a_cache_miss() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("oversized.lod");
    fs::File::create(&path)
        .unwrap()
        .set_len(crate::region::MAX_REGION_BYTES as u64 + 1)
        .unwrap();
    assert!(read_region(&path).is_none());
}

/// A failed rename cannot strand an unindexed payload beside the region files.
#[test]
fn failed_publication_does_not_leave_a_temporary_region() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join(RegionPos { x: 0, z: 0 }.file_name());
    fs::create_dir(&path).unwrap();
    assert!(write_atomic(&path, b"region payload").is_err());
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    assert!(path.is_dir());
}

/// Completed reads retain their operation slots, and no more, until the owner consumes them.
#[test]
fn unconsumed_results_bound_focus_requests_and_release_admission() {
    let root = tempfile::tempdir().unwrap();
    let disk = DiskCache::spawn(
        root.path().into(),
        DiskBounds {
            server_cap_bytes: u64::MAX,
            global_cap_bytes: u64::MAX,
        },
    )
    .unwrap();
    let namespace = WorldKey {
        server: ServerKey::from_destination("remote:cache.example:1"),
        dimension: 0,
        level: 1,
    }
    .namespace(0);
    let mut admitted = 0;
    for x in 0..1000 {
        admitted += usize::from(disk.load(namespace, RegionPos { x, z: 0 }));
        disk.sync();
    }
    assert_eq!(admitted, MAX_PENDING_OPERATIONS);
    assert!(!disk.load(namespace, RegionPos { x: 1001, z: 0 }));
    assert_eq!(disk.events().count(), admitted);
    assert!(disk.load(namespace, RegionPos { x: 1001, z: 0 }));
}

/// Overwrites and hits retain a single charge. Only the over-limit server needs a victim.
#[test]
fn cap_checks_use_running_charges_and_server_recency() {
    let root = tempfile::tempdir().unwrap();
    let mut worker = worker(root.path(), 10);
    worker.bounds.global_cap_bytes = u64::MAX;
    let a = ServerKey::from_destination("remote:a:1");
    let b = ServerKey::from_destination("remote:b:1");
    let [old, other, hot] = ["old", "other", "hot"].map(|name| root.path().join(name));
    let index = worker.index();
    index.record(other.clone(), b, 10);
    index.record(hot.clone(), a, 4);
    index.record(old.clone(), a, 6);
    index.touch(&hot);
    worker.enforce_caps_with(|_| panic!("the cache fits"));
    worker.index().record(hot.clone(), a, 7);
    assert_eq!(worker.index().total, 23);
    worker.enforce_caps_with(|path| {
        assert_eq!(path, old);
        true
    });
    let index = worker.index();
    assert_eq!(index.total, 17);
    assert_eq!(index.servers[&a].bytes, 7);
    assert_eq!(index.by_age.len(), 2);
    assert_eq!(index.by_age.first_key_value().unwrap().1, &other);
}

/// A hit before the first write participates in LRU without mutating file metadata.
#[test]
fn cold_read_preserves_mtime_and_updates_recency() {
    let root = tempfile::tempdir().unwrap();
    let mut worker = worker(root.path(), u64::MAX);
    let namespace = WorldKey {
        server: ServerKey::from_destination("remote:a:1"),
        dimension: 0,
        level: 1,
    }
    .namespace(0);
    let region = RegionPos { x: 0, z: 0 };
    let path = worker.region_path(namespace, region);
    let other = worker.region_path(namespace, RegionPos { x: 1, z: 0 });
    for file in [&path, &other] {
        write_atomic(file, &encode_region(&[])).unwrap();
    }
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(SystemTime::UNIX_EPOCH)
        .unwrap();
    let before = fs::metadata(&path).unwrap().modified().unwrap();
    worker.load(namespace, region);
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), before);
    assert!(worker.index.is_none());
    assert_eq!(worker.index().by_age.last_key_value().unwrap().1, &path);
}

use super::*;

/// Supplies a full column snapshot for tests that begin with individual keys.
fn retain_keys(source: &TerrainPublications, keys: impl IntoIterator<Item = SubChunkKey>) {
    let mut columns: HashMap<ChunkKey, Vec<SubChunkKey>> = HashMap::new();
    for key in keys {
        columns.entry(key.chunk()).or_default().push(key);
    }
    source.retain(true, columns);
}

/// Every current empty receipt, as a consumer without history reads them.
fn replay(source: &TerrainPublications) -> HashMap<SubChunkKey, u64> {
    match source.changed_empty(None) {
        Some((_, EmptyReceipts::All(receipts))) => receipts,
        read => panic!("a new consumer replays every receipt, not {read:?}"),
    }
}

#[test]
fn empty_receipts_follow_retention_generations_and_source_identity() {
    let key = SubChunkKey::new(0, 0, 0, 0);
    let source = TerrainPublications::default();
    retain_keys(&source, [key]);
    source.record(key, 2, true);
    let (revision, empty) = source.changed_empty(None).unwrap();
    assert_eq!(empty, EmptyReceipts::All(HashMap::from([(key, 2)])));
    source.record(key, 1, false);
    assert!(source.changed_empty(Some(revision)).is_none());
    source.record(key, 3, false);
    source.record(key, 2, true);
    source.record(key, 3, true);
    assert!(replay(&source).is_empty());
    source.record(key, 4, true);
    assert_eq!(replay(&source)[&key], 4);

    retain_keys(&source, []);
    source.record(key, 5, true);
    assert!(source.0.lock().unwrap().latest.is_empty());
    retain_keys(&source, [key]);
    assert!(replay(&source).is_empty());

    let next = TerrainPublications::default();
    retain_keys(&next, [key]);
    let late = source.clone();
    late.record(key, 100, true);
    assert!(!next.same_source(&late));
    assert!(replay(&next).is_empty());
    next.record(key, 1, true);
    assert_eq!(replay(&next)[&key], 1);
}

#[test]
fn unchanged_receipts_do_not_rebuild_the_snapshot() {
    let key = SubChunkKey::new(0, 0, 0, 0);
    let source = TerrainPublications::default();
    retain_keys(&source, [key]);
    source.record(key, 1, true);
    let (revision, _) = source.changed_empty(None).unwrap();
    let (_, allocations) = test_alloc::count(|| {
        source.record(key, 1, true);
        assert!(source.changed_empty(Some(revision)).is_none());
    });
    assert_eq!(allocations, 0);
}

#[test]
fn column_deltas_preserve_shared_receipts_and_reject_removed_heights() {
    let source = TerrainPublications::default();
    let extracted = source.clone();
    let first = SubChunkKey::new(0, 0, i32::MIN, 0);
    let kept = SubChunkKey { y: 0, ..first };
    let added = SubChunkKey {
        y: i32::MAX,
        ..first
    };
    let unrelated: Vec<_> = (1..2048).map(|x| SubChunkKey { x, ..kept }).collect();
    retain_keys(
        &source,
        [first, kept].into_iter().chain(unrelated.iter().copied()),
    );
    for key in [first, kept].into_iter().chain(unrelated.iter().copied()) {
        extracted.record(key, 7, true);
    }
    let (before, _) = source.changed_empty(None).unwrap();
    source.retain(false, [(first.chunk(), vec![kept, added, kept])]);
    extracted.record(first, 100, true);
    let (revision, changed) = source.changed_empty(Some(before)).unwrap();
    assert_eq!(changed, EmptyReceipts::Changed(vec![(first, None)]));
    let receipts = replay(&source);
    assert_eq!(receipts.len(), unrelated.len() + 1);
    assert_eq!(receipts[&kept], 7);
    assert!(unrelated.iter().all(|key| receipts.get(key) == Some(&7)));
    assert!(!receipts.contains_key(&first));
    assert!(!receipts.contains_key(&added));
    assert!(!source.0.lock().unwrap().latest.contains_key(&first));
    let (_, allocations) = test_alloc::count(|| source.retain(false, []));
    assert_eq!(allocations, 0);
    assert!(source.changed_empty(Some(revision)).is_none());

    extracted.record(added, 9, true);
    source.record(added, 9, false);
    extracted.record(added, 9, true);
    assert!(!replay(&source).contains_key(&added));
    source.retain(false, [(first.chunk(), vec![])]);
    extracted.record(kept, 100, true);
    assert_eq!(replay(&source).len(), unrelated.len());
    source.retain(false, [(first.chunk(), vec![kept])]);
    assert!(!replay(&source).contains_key(&kept));
    extracted.record(kept, 10, true);
    retain_keys(&source, [kept]);
    assert_eq!(replay(&source), HashMap::from([(kept, 10)]));
}

/// Coalesced column changes leave the same receipts and empty-proof
/// revisions as reconciling the complete section set after every step.
#[test]
fn applied_column_changes_match_full_reconciliation() {
    let keys: Vec<_> = (0..24).map(|y| SubChunkKey::new(0, y % 3, y, 0)).collect();
    let (full, incremental) = (
        TerrainPublications::default(),
        TerrainPublications::default(),
    );
    let mut members = HashSet::new();
    let mut seed = 0x2545_f491_u64;
    let mut next = |bound: usize| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 33) as usize % bound
    };
    for step in 0..2_000 {
        let mut changes = Vec::new();
        for _ in 0..next(5) {
            let key = keys[next(keys.len())];
            if next(2) == 0 {
                members.insert(key);
            } else {
                members.remove(&key);
            }
            changes.push(key);
        }
        // Repeated changes and restored membership coalesce into one column update.
        changes.extend(changes.clone());
        retain_keys(&full, members.iter().copied());
        let columns: HashSet<_> = changes.iter().map(|key| key.chunk()).collect();
        incremental.retain(
            false,
            columns.into_iter().map(|column| {
                (
                    column,
                    members
                        .iter()
                        .filter(|key| key.chunk() == column)
                        .copied()
                        .collect(),
                )
            }),
        );
        for _ in 0..next(4) {
            let (key, generation, empty) = (keys[next(keys.len())], next(6) as u64, next(2) == 0);
            full.record(key, generation + step, empty);
            incremental.record(key, generation + step, empty);
        }
        let (full, incremental) = (full.0.lock().unwrap(), incremental.0.lock().unwrap());
        assert_eq!(full.retained, incremental.retained, "step {step}");
        assert_eq!(full.latest, incremental.latest, "step {step}");
        assert_eq!(full.empty, incremental.empty, "step {step}");
        assert_eq!(full.revision, incremental.revision, "step {step}");
    }
}

/// A consumer applying only changes holds exactly the receipts a replay would, through missed
/// frames, resets and other readers.
#[test]
fn changed_receipts_match_a_replay_after_every_read() {
    let keys: Vec<_> = (0..48).map(|y| SubChunkKey::new(0, y % 6, y, 0)).collect();
    let source = TerrainPublications::default();
    let mut consumer = far_terrain::TerrainPublication::default();
    let mut held = HashMap::new();
    let mut revision = None;
    let mut seed = 0x2545_f491_u64;
    let mut next = |bound: usize| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 33) as usize % bound
    };
    let (mut changes, mut replays) = (0, 0);
    retain_keys(&source, keys.iter().copied());
    for step in 1..=4_000_u64 {
        let key = keys[next(keys.len())];
        match next(24) {
            0 => retain_keys(&source, keys.iter().copied().filter(|_| next(8) != 0)),
            1 | 2 => source.retain(false, [(key.chunk(), vec![key])]),
            3 | 4 => {
                let column = keys.iter().filter(|other| other.chunk() == key.chunk());
                source.retain(false, [(key.chunk(), column.copied().collect())]);
            }
            5 if next(8) == 0 => drop(replay(&source)),
            6 if next(8) == 0 => revision = None,
            _ => source.record(key, step - next(4).min(step as usize) as u64, next(4) != 0),
        }
        if next(3) == 0 {
            continue;
        }
        if let Some((read, receipts)) = source.changed_empty(revision) {
            match &receipts {
                EmptyReceipts::All(all) => {
                    held.clone_from(all);
                    replays += 1;
                }
                EmptyReceipts::Changed(changed) => {
                    for &(key, receipt) in changed {
                        match receipt {
                            Some(generation) => held.insert(key, generation),
                            None => held.remove(&key),
                        };
                    }
                    changes += 1;
                }
            }
            consumer.apply_empty(receipts);
            revision = Some(read);
        }
        let state = source.0.lock().unwrap();
        let current: HashMap<_, _> = state
            .empty
            .iter()
            .map(|key| (*key, state.latest[key]))
            .collect();
        assert_eq!(held, current, "step {step}");
        drop(state);
        let mut replayed = far_terrain::TerrainPublication::default();
        replayed.apply_empty(EmptyReceipts::All(current));
        assert!(consumer.same_drawers(&replayed), "step {step}");
    }
    assert!(changes > 500 && replays > 20, "{changes} and {replays}");
}

/// One changed section costs the same beside any number of receipts.
#[test]
fn one_changed_receipt_copies_nothing_else() {
    let work = [32, 4_096].map(|count| {
        let keys: Vec<_> = (0..count).map(|x| SubChunkKey::new(0, x, 0, 0)).collect();
        let source = TerrainPublications::default();
        retain_keys(&source, keys.iter().copied());
        for &key in &keys {
            source.record(key, 1, true);
        }
        assert!(source.0.lock().unwrap().unread.is_none(), "no reader yet");
        let (revision, _) = source.changed_empty(None).unwrap();
        let ((_, changed), work) = test_alloc::measure(|| {
            source.record(keys[7], 2, true);
            source.changed_empty(Some(revision)).unwrap()
        });
        assert_eq!(changed, EmptyReceipts::Changed(vec![(keys[7], Some(2))]));

        work
    });
    assert_eq!(work[0], work[1], "unrelated receipts grew the publication");
}

/// Bulk and final evictions publish withdrawals without visiting the surviving receipts.
#[test]
fn evictions_send_only_withdrawals_even_when_most_receipts_leave() {
    let source = TerrainPublications::default();
    let keys: Vec<_> = (0..64).map(|x| SubChunkKey::new(0, x, 0, 0)).collect();
    retain_keys(&source, keys.iter().copied());
    for &key in &keys {
        source.record(key, 1, true);
    }
    let (revision, _) = source.changed_empty(None).unwrap();
    source.retain(false, keys[1..].iter().map(|key| (key.chunk(), vec![])));
    let (revision, changed) = source.changed_empty(Some(revision)).unwrap();
    assert_eq!(
        changed,
        EmptyReceipts::Changed(keys[1..].iter().map(|&key| (key, None)).collect())
    );
    source.retain(false, [(keys[0].chunk(), vec![])]);
    assert_eq!(
        source.changed_empty(Some(revision)).unwrap().1,
        EmptyReceipts::Changed(vec![(keys[0], None)])
    );
    assert!(replay(&source).is_empty());
}

/// Unread churn keeps only the difference from the reader's last receipts.
#[test]
fn unread_evictions_discard_proofs_the_reader_never_saw() {
    let source = TerrainPublications::default();
    let key = SubChunkKey::new(0, 0, 0, 0);
    retain_keys(&source, [key]);
    source.record(key, 1, true);
    let (revision, _) = source.changed_empty(None).unwrap();
    for x in 1..4_096 {
        let transient = SubChunkKey { x, ..key };
        source.retain(false, [(transient.chunk(), vec![transient])]);
        source.record(transient, 1, true);
        source.retain(false, [(transient.chunk(), vec![])]);
    }
    assert_eq!(source.0.lock().unwrap().unread.as_ref().unwrap().1.len(), 0);
    for generation in 2..=5 {
        source.record(key, generation, true);
    }
    assert_eq!(
        source.changed_empty(Some(revision)).unwrap().1,
        EmptyReceipts::Changed(vec![(key, Some(5))])
    );
}

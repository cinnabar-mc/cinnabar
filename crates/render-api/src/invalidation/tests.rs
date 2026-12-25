use std::{cell::Cell, collections::HashSet, sync::Arc};

use super::*;

/// Doubles the key, counting each build.
fn double(key: &u32, builds: &Cell<u32>) -> u32 {
    builds.set(builds.get() + 1);
    key * 2
}

/// Shorthand for the three counts in declaration order.
fn counts<K, V>(memo: &Memo<K, V>) -> [u64; 3] {
    let stats = memo.stats();
    [stats.hits, stats.misses, stats.verify_mismatches]
}

/// A changed or replaced owner never repeats a stamp, and later stamps are greater.
#[test]
fn stamps_never_repeat() {
    let mut stamp = Stamp::fresh();
    let first = stamp;
    assert_eq!(stamp, first, "a copy stands for the same state");
    stamp.bump();
    assert!(stamp.0 > first.0);
    assert!(Stamp::fresh().0 > stamp.0);
    assert_ne!(Stamp::default(), Stamp::default());
}

/// Owners on different threads share one sequence.
#[test]
fn stamps_differ_across_threads() {
    const EACH: usize = 256;
    let stamps: Vec<Stamp> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..4)
            .map(|_| scope.spawn(|| (0..EACH).map(|_| Stamp::fresh()).collect::<Vec<_>>()))
            .collect();
        threads
            .into_iter()
            .flat_map(|thread| thread.join().unwrap())
            .collect()
    });
    let distinct: HashSet<_> = stamps.iter().collect();
    assert_eq!(distinct.len(), 4 * EACH);
}

/// Only the last key is kept, and each lookup counts once.
#[test]
fn a_value_is_rebuilt_only_when_its_key_changes() {
    let builds = Cell::new(0);
    let mut memo = Memo::default();
    for (key, value, built) in [(1, 2, 1), (1, 2, 1), (4, 8, 2), (4, 8, 2), (1, 2, 3)] {
        assert_eq!(*memo.get_with(key, &builds, double), value);
        assert_eq!(builds.get(), built);
    }
    assert_eq!(counts(&memo), [2, 3, 0]);
    memo.reset_stats();
    assert_eq!(memo.stats(), MemoStats::default());
    assert_eq!(memo.peek(), Some(&2), "resetting counts keeps the value");
}

/// A build without a context sees its key and nothing else.
#[test]
fn a_build_may_read_only_its_key() {
    let mut memo = Memo::default();
    assert_eq!(memo.get("ab", |key| key.len()), &2);
    assert_eq!(memo.get("ab", |key| key.len()), &2);
    assert_eq!(memo.get_verified("abc", |key| key.len()), &3);
    assert_eq!(counts(&memo), [1, 2, 0]);
}

/// Borrowed contents are read again only after their owner bumps the stamp in the key.
#[test]
fn a_bumped_stamp_reads_the_context_again() {
    let mut stamp = Stamp::fresh();
    let mut names = vec!["a"];
    let mut memo = Memo::default();
    assert_eq!(*memo.get_with(stamp, &names, |_, names| names.len()), 1);
    names.push("b");
    stamp.bump();
    assert_eq!(*memo.get_with(stamp, &names, |_, names| names.len()), 2);
    assert_eq!(*memo.get_with(stamp, &names, |_, names| names.len()), 2);
    assert_eq!(counts(&memo), [1, 2, 0]);
}

/// Dropping the value rebuilds it for an equal key.
#[test]
fn invalidating_rebuilds_an_equal_key() {
    let builds = Cell::new(0);
    let mut memo = Memo::default();
    assert_eq!(memo.peek(), None);
    memo.get_with(3, &builds, double);
    assert_eq!(memo.peek(), Some(&6));
    memo.invalidate();
    assert_eq!(memo.peek(), None);
    assert_eq!(*memo.get_with(3, &builds, double), 6);
    assert_eq!(builds.get(), 2);
    assert_eq!(counts(&memo), [0, 2, 0]);
}

/// A key that never equals itself costs a rebuild rather than returning a stale value.
#[test]
fn an_incomparable_key_always_rebuilds() {
    let mut memo = Memo::default();
    for _ in 0..2 {
        assert!(memo.get(f32::NAN, |key| *key).is_nan());
    }
    assert_eq!(counts(&memo), [0, 2, 0]);
}

/// Bypassing rebuilds on every lookup, and enabling again reuses the last value.
#[test]
fn bypass_always_rebuilds() {
    let builds = Cell::new(0);
    let mut memo = Memo::with_mode(MemoMode::Bypass);
    for _ in 0..2 {
        assert_eq!(*memo.get_with(5, &builds, double), 10);
        assert_eq!(*memo.get_with_verified(5, &builds, double), 10);
    }
    assert_eq!(builds.get(), 4);
    assert_eq!(counts(&memo), [0, 4, 0]);
    memo.set_mode(MemoMode::Enabled);
    assert_eq!(*memo.get_with(5, &builds, double), 10);
    assert_eq!(builds.get(), 4);
    assert_eq!(counts(&memo), [1, 4, 0]);
}

/// Verifying finds a build that reads an input its key leaves out, and returns the new value.
#[test]
fn verify_counts_and_replaces_a_stale_value() {
    let mut memo = Memo::default();
    let mut lookup = |mode, unkeyed: u32| {
        memo.set_mode(mode);
        let value = *memo.get_with_verified((), unkeyed, |(), unkeyed| unkeyed);
        (value, counts(&memo))
    };
    assert_eq!(lookup(MemoMode::Verify, 1), (1, [0, 1, 0]));
    assert_eq!(lookup(MemoMode::Verify, 1), (1, [1, 1, 0]));
    assert_eq!(
        lookup(MemoMode::Enabled, 2),
        (1, [2, 1, 0]),
        "an enabled memo cannot notice"
    );
    assert_eq!(lookup(MemoMode::Verify, 2), (2, [3, 1, 1]));
    assert_eq!(lookup(MemoMode::Verify, 2), (2, [4, 1, 1]));
}

/// A checked value keeps its allocation, so verifying does not look like a change downstream.
#[test]
fn verify_keeps_an_equal_value() {
    let mut memo = Memo::with_mode(MemoMode::Verify);
    let first: Arc<u32> = Arc::clone(memo.get_verified(7, |key| Arc::new(*key)));
    assert!(Arc::ptr_eq(
        &first,
        memo.get_verified(7, |key| Arc::new(*key))
    ));
    assert_eq!(counts(&memo), [1, 1, 0]);
}

/// Values that cannot be compared are rebuilt while verifying instead of passing unchecked.
#[test]
fn verify_rebuilds_values_it_cannot_compare() {
    struct Opaque(u32);
    let mut memo = Memo::with_mode(MemoMode::Verify);
    for unkeyed in [1, 2] {
        let value = memo.get_with((), unkeyed, |(), unkeyed| Opaque(unkeyed));
        assert_eq!(value.0, unkeyed);
    }
    assert_eq!(counts(&memo), [0, 2, 0]);
}

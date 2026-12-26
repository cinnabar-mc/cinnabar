use std::time::Duration;

use super::*;
use crate::renderer_startup::{Attempt, SENTINEL_FILE, Stage, StartupGuard};
use launcher::graphics_backend::{Backend, Platform, candidates};

const WRITTEN_MS: i64 = 1_797_601_574_592;

/// Classifies one Android record made `after_ms` after the sentinel was written.
fn exit(reason: i32, status: i32, after_ms: i64) -> Exit {
    classify(
        Some(Record {
            reason,
            status,
            timestamp_ms: WRITTEN_MS + after_ms,
        }),
        Some(UNIX_EPOCH + Duration::from_millis(WRITTEN_MS as u64)),
    )
}

#[test]
fn android_exit_records_separate_faults_from_closed_apps() {
    for (name, reason, status, expected) in [
        ("native crash", 5, 11, Exit::Crashed),
        ("driver abort", 5, 6, Exit::Crashed),
        ("fault seen only as a signal", 2, 11, Exit::Crashed),
        ("closed activity or old low-memory kill", 2, 9, Exit::Closed),
        ("terminated", 2, 15, Exit::Closed),
        ("low memory", 3, 0, Exit::Closed),
        ("Java crash", 4, 0, Exit::Closed),
        ("swiped away or force stopped", 10, 0, Exit::Closed),
        ("package updated", 16, 0, Exit::Closed),
        ("not responding", 6, 0, Exit::Unknown),
        ("process called exit", 1, 0, Exit::Unknown),
        ("unknown", 0, 0, Exit::Unknown),
    ] {
        assert_eq!(exit(reason, status, 0), expected, "{name}");
    }
}

#[test]
fn a_missing_or_older_record_explains_nothing() {
    assert_eq!(exit(5, 11, -1), Exit::Unknown);
    assert_eq!(classify(None, Some(UNIX_EPOCH)), Exit::Unknown);
    let record = Record {
        reason: 5,
        status: 11,
        timestamp_ms: WRITTEN_MS,
    };
    assert_eq!(classify(Some(record), None), Exit::Unknown);
}

/// Leaves an unfinished startup of `backend` in `root`, as a process that just vanished would.
fn vanish(root: &Path, previous: Exit, backend: Backend, explicit: bool) {
    let mut guard = open(root, previous);
    guard
        .begin(Attempt {
            backend,
            adapter: None,
            stage: Stage::FirstPresentation,
            explicit,
        })
        .unwrap();
}

/// Opens the guard as if the process that left the sentinel had ended with `previous`.
fn open(root: &Path, previous: Exit) -> StartupGuard {
    StartupGuard::open_after(root, "one", |sentinel, _| {
        assert!(sentinel.ends_with(SENTINEL_FILE) && sentinel.is_file());
        previous
    })
    .unwrap()
}

/// The APIs an Android Auto launch would try next.
fn next_auto(guard: &StartupGuard) -> Vec<Backend> {
    let automatic = Platform::Android.automatic_backends();
    candidates(
        automatic,
        automatic,
        None,
        None,
        guard.recovery.failed_backends(),
    )
}

#[test]
fn a_reported_crash_moves_auto_to_gles_and_a_closed_app_does_not() {
    let root = tempfile::tempdir().unwrap();
    for _ in 0..3 {
        vanish(root.path(), Exit::Closed, Backend::Vulkan, false);
    }
    let closed = open(root.path(), Exit::Closed);
    assert!(closed.interrupted.is_none());
    assert_eq!(next_auto(&closed), [Backend::Vulkan, Backend::Gl]);
    drop(closed);
    vanish(root.path(), Exit::Closed, Backend::Vulkan, false);
    let crashed = open(root.path(), Exit::Crashed);
    assert!(crashed.interrupted.is_some());
    assert_eq!(next_auto(&crashed), [Backend::Gl]);
}

#[test]
fn closing_the_app_does_not_reject_an_explicit_choice() {
    let root = tempfile::tempdir().unwrap();
    vanish(root.path(), Exit::Closed, Backend::Vulkan, true);
    let closed = open(root.path(), Exit::Closed);
    assert_eq!(closed.recovery.crashed_choice(), None);
}

#[test]
fn unexplained_exits_exclude_a_backend_only_when_repeated() {
    let root = tempfile::tempdir().unwrap();
    vanish(root.path(), Exit::Unknown, Backend::Vulkan, false);
    let mut once = open(root.path(), Exit::Unknown);
    assert_eq!(next_auto(&once), [Backend::Vulkan, Backend::Gl]);
    once.begin(Attempt {
        backend: Backend::Vulkan,
        adapter: None,
        stage: Stage::FirstPresentation,
        explicit: false,
    })
    .unwrap();
    once.presented().unwrap();
    drop(once);

    vanish(root.path(), Exit::Unknown, Backend::Vulkan, false);
    let after_success = open(root.path(), Exit::Unknown);
    assert_eq!(next_auto(&after_success), [Backend::Vulkan, Backend::Gl]);
    drop(after_success);

    vanish(root.path(), Exit::Unknown, Backend::Vulkan, false);
    let twice = open(root.path(), Exit::Unknown);
    assert_eq!(next_auto(&twice), [Backend::Gl]);
}

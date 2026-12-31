use super::*;

/// Models an interrupted API probe without requiring a native driver.
fn attempt(backend: Backend) -> Attempt {
    Attempt {
        backend,
        adapter: None,
        stage: Stage::EnumeratingAdapters,
        explicit: false,
    }
}

#[test]
fn version_change_clears_exclusions_and_does_not_recover_an_old_sentinel() {
    let root = tempfile::tempdir().unwrap();
    let mut first = StartupGuard::open_version(root.path(), "one").unwrap();
    first.begin(attempt(Backend::Vulkan)).unwrap();
    drop(first);
    let mut same = StartupGuard::open_version(root.path(), "one").unwrap();
    assert_eq!(same.recovery.failed_backends(), [Backend::Vulkan]);
    same.begin(attempt(Backend::Dx12)).unwrap();
    drop(same);
    let next = StartupGuard::open_version(root.path(), "two").unwrap();
    assert!(next.interrupted.is_none());
    assert!(next.recovery.failed_backends().is_empty());
    assert!(StartupGuard::pending(root.path()).unwrap().is_none());
    drop(next);
    let reopened = StartupGuard::open_version(root.path(), "two").unwrap();
    assert!(reopened.recovery.failed_backends().is_empty());
}

#[test]
fn graphics_api_selection_resets_exclusions_and_persists_the_revision() {
    let root = tempfile::tempdir().unwrap();
    let mut first = StartupGuard::open(root.path()).unwrap();
    first.refresh_settings(1, false).unwrap();
    first.begin(attempt(Backend::Vulkan)).unwrap();
    drop(first);
    let mut next = StartupGuard::open(root.path()).unwrap();
    next.refresh_settings(1, false).unwrap();
    assert_eq!(next.recovery.failed_backends(), [Backend::Vulkan]);
    next.refresh_settings(2, false).unwrap();
    assert!(next.interrupted.is_none());
    assert!(next.recovery.failed_backends().is_empty());
    next.begin(attempt(Backend::Dx12)).unwrap();
    drop(next);
    let mut reopened = StartupGuard::open(root.path()).unwrap();
    reopened.refresh_settings(2, false).unwrap();
    assert_eq!(reopened.recovery.failed_backends(), [Backend::Dx12]);
    reopened.refresh_settings(3, false).unwrap();
    assert!(reopened.recovery.failed_backends().is_empty());
}

#[test]
fn explicit_choice_keeps_automatic_crash_exclusions_for_its_auto_fallback() {
    let root = tempfile::tempdir().unwrap();
    let mut first = StartupGuard::open(root.path()).unwrap();
    first.begin(attempt(Backend::Vulkan)).unwrap();
    drop(first);
    let mut next = StartupGuard::open(root.path()).unwrap();
    next.refresh_settings(1, true).unwrap();
    assert_eq!(next.recovery.failed_backends(), [Backend::Vulkan]);
    next.refresh_settings(2, false).unwrap();
    assert!(next.recovery.failed_backends().is_empty());
}

#[test]
fn crashed_explicit_choice_is_remembered_until_the_setting_changes_or_succeeds() {
    let root = tempfile::tempdir().unwrap();
    let explicit = |backend| Attempt {
        explicit: true,
        ..attempt(backend)
    };
    let mut first = StartupGuard::open(root.path()).unwrap();
    first.refresh_settings(1, true).unwrap();
    first.begin(explicit(Backend::Dx12)).unwrap();
    drop(first);
    for _ in 0..2 {
        let mut next = StartupGuard::open(root.path()).unwrap();
        next.refresh_settings(1, true).unwrap();
        assert_eq!(next.recovery.crashed_choice(), Some(Backend::Dx12));
        assert!(next.recovery.failed_backends().is_empty());
    }
    let mut changed = StartupGuard::open(root.path()).unwrap();
    changed.refresh_settings(2, true).unwrap();
    assert_eq!(changed.recovery.crashed_choice(), None);
    changed.recovery.recover(&explicit(Backend::Dx12));
    changed.recovery.succeeded(explicit(Backend::Dx12), false);
    assert_eq!(changed.recovery.crashed_choice(), None);
}

#[test]
fn exhausted_candidates_can_clear_partial_exclusions_only_once() {
    let root = tempfile::tempdir().unwrap();
    let mut guard = StartupGuard::open(root.path()).unwrap();
    let allowed = [Backend::Vulkan, Backend::Dx12];
    guard.recovery.recover(&attempt(Backend::Vulkan));
    guard.recovery.recover(&attempt(Backend::Gl));
    assert!(guard.retry_exclusions(&allowed).unwrap());
    assert_eq!(guard.recovery.failed_backends(), [Backend::Gl]);
    assert_eq!(
        StartupGuard::saved(root.path()).unwrap().failed_backends(),
        [Backend::Gl]
    );
    for backend in allowed {
        guard.recovery.recover(&attempt(backend));
    }
    assert!(!guard.retry_exclusions(&allowed).unwrap());
    assert!(!guard.retry_exclusions(&[]).unwrap());
}

#[test]
fn lone_backend_exclusion_has_the_same_bounded_retry() {
    let root = tempfile::tempdir().unwrap();
    let mut guard = StartupGuard::open(root.path()).unwrap();
    guard.recovery.recover(&attempt(Backend::Metal));
    assert!(guard.retry_exclusions(&[Backend::Metal]).unwrap());
    guard.recovery.recover(&attempt(Backend::Metal));
    assert!(!guard.retry_exclusions(&[Backend::Metal]).unwrap());
}

#[test]
fn legacy_identity_fields_are_discarded_on_version_migration() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join(CHOICE_FILE),
        br#"{"working":null,"failed":["vulkan"],"direct_driver":"old","failed_adapters":[]}"#,
    )
    .unwrap();
    let guard = StartupGuard::open(root.path()).unwrap();
    assert!(guard.recovery.failed_backends().is_empty());
    assert_eq!(guard.recovery.version, launcher::PRODUCT_VERSION);
}

/// Starts an Android session in `root` that reached the world on `attempt`.
fn session(root: &Path, attempt: Attempt) -> StartupGuard {
    let mut session = StartupGuard::open(root).unwrap();
    session.watch_session = true;
    session.begin(attempt).unwrap();
    session.presented().unwrap();
    session
}

/// The launch after a session on `attempt` that ended with `exit`.
fn after_session(attempt: Attempt, exit: Exit) -> StartupGuard {
    let root = tempfile::tempdir().unwrap();
    drop(session(root.path(), attempt));
    let next = StartupGuard::open_after(root.path(), launcher::PRODUCT_VERSION, |file, owner| {
        assert!(file.exists() && owner.is_some());
        exit
    })
    .unwrap();
    assert!(!root.path().join(SESSION_FILE).exists());
    next
}

#[test]
fn a_crash_long_after_startup_leaves_vulkan_for_gles() {
    let next = after_session(attempt(Backend::Vulkan), Exit::Crashed);
    assert_eq!(next.recovery.failed_backends(), [Backend::Vulkan]);
    assert_eq!(next.crashed, Some(Backend::Vulkan));
    let saved = Attempt {
        explicit: true,
        ..attempt(Backend::Vulkan)
    };
    let next = after_session(saved, Exit::Crashed);
    assert_eq!(next.recovery.crashed_choice(), Some(Backend::Vulkan));
    assert_eq!(
        next.crashed, None,
        "a saved choice reports its own fallback"
    );
}

/// The player hears about a crash once, and not at all after asking to try the API again.
#[test]
fn only_the_launch_after_a_crash_reports_it() {
    let root = tempfile::tempdir().unwrap();
    let mut first = StartupGuard::open(root.path()).unwrap();
    first.begin(attempt(Backend::Vulkan)).unwrap();
    drop(first);
    let mut next = StartupGuard::open(root.path()).unwrap();
    assert_eq!(next.crashed, Some(Backend::Vulkan));
    next.refresh_settings(1, false).unwrap();
    assert_eq!(next.crashed, None);
    next.begin(attempt(Backend::Vulkan)).unwrap();
    drop(next);
    drop(StartupGuard::open(root.path()).unwrap());
    let later = StartupGuard::open(root.path()).unwrap();
    assert_eq!(later.recovery.failed_backends(), [Backend::Vulkan]);
    assert_eq!(later.crashed, None);
}

/// Drivers can fault in their own teardown after the client has already left cleanly.
#[test]
fn a_fault_after_an_orderly_exit_does_not_count_as_a_crash() {
    let root = tempfile::tempdir().unwrap();
    let mut session = session(root.path(), attempt(Backend::Vulkan));
    assert!(root.path().join(SESSION_FILE).exists());
    session.cancel().unwrap();
    drop(session);
    let next =
        StartupGuard::open_after(root.path(), launcher::PRODUCT_VERSION, |_, _| Exit::Crashed)
            .unwrap();
    assert!(next.recovery.failed_backends().is_empty());
}

#[test]
fn closing_a_session_or_crashing_on_gles_keeps_the_api() {
    for (backend, exit) in [
        (Backend::Vulkan, Exit::Closed),
        (Backend::Vulkan, Exit::Unknown),
        (Backend::Gl, Exit::Crashed),
    ] {
        let next = after_session(attempt(backend), exit);
        assert!(
            next.recovery.failed_backends().is_empty(),
            "{backend:?} {exit:?}"
        );
        assert_eq!(next.recovery.crashed_choice(), None);
        assert_eq!(next.crashed, None);
    }
}

#[test]
fn gles_stays_the_fallback_when_it_crashes_after_vulkan_did() {
    let root = tempfile::tempdir().unwrap();
    for (backend, stage) in [
        (Backend::Vulkan, Stage::FirstPresentation),
        (Backend::Gl, Stage::FirstPresentation),
    ] {
        let mut guard = StartupGuard::open(root.path()).unwrap();
        let attempt = Attempt {
            stage,
            ..attempt(backend)
        };
        guard.begin(attempt).unwrap();
    }
    let next = StartupGuard::open(root.path()).unwrap();
    assert_eq!(next.recovery.failed_backends(), [Backend::Vulkan]);
}

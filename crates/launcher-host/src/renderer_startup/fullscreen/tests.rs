use super::*;
use crate::video_settings::SavedVideoSettings;

/// Writes a healthy fullscreen preference with another setting that recovery must preserve.
fn saved(root: &Path) -> SavedVideoSettings {
    let settings = SavedVideoSettings {
        fullscreen: true,
        gui_scale: ui::GuiScaleModifier::LegacyOffset(2),
    };
    video_settings::save(root, settings).unwrap();
    settings
}

#[test]
fn interrupted_fullscreen_entry_recovers_windowed_without_excluding_the_backend() {
    let dir = tempfile::tempdir().unwrap();
    let settings = saved(dir.path());
    let mut startup = super::super::StartupGuard::open(dir.path()).unwrap();
    startup
        .begin(super::super::Attempt {
            backend: launcher::graphics_backend::Backend::Vulkan,
            adapter: None,
            explicit: false,
            stage: super::super::Stage::FirstPresentation,
        })
        .unwrap();
    startup.presented().unwrap();
    let mut guard = FullscreenGuard::open(dir.path()).unwrap();
    guard.begin().unwrap();
    drop(guard); // Release the lease as an unhandled process exit would.
    let next = FullscreenGuard::open(dir.path()).unwrap();
    assert!(next.recovered);
    assert_eq!(
        video_settings::load(dir.path()).unwrap(),
        SavedVideoSettings {
            fullscreen: false,
            ..settings
        }
    );
    let renderer = super::super::StartupGuard::open(dir.path()).unwrap();
    assert!(renderer.recovery.failed_backends().is_empty());
    assert!(renderer.recovery.working.is_some());
}

#[test]
fn successful_entry_controlled_exit_and_unrelated_crash_preserve_fullscreen() {
    for entered in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let settings = saved(dir.path());
        let mut guard = FullscreenGuard::open(dir.path()).unwrap();
        if entered {
            guard.begin().unwrap();
            guard.clear().unwrap();
        }
        drop(guard);
        assert!(!FullscreenGuard::open(dir.path()).unwrap().recovered);
        assert_eq!(video_settings::load(dir.path()).unwrap(), settings);
    }
}

#[test]
fn a_live_transition_cannot_be_consumed_by_another_client() {
    let dir = tempfile::tempdir().unwrap();
    let settings = saved(dir.path());
    let mut guard = FullscreenGuard::open(dir.path()).unwrap();
    guard.begin().unwrap();
    assert!(FullscreenGuard::open(dir.path()).is_err());
    assert_eq!(video_settings::load(dir.path()).unwrap(), settings);
    guard.clear().unwrap();
}

#[test]
fn idle_clients_release_the_lease_and_cannot_clear_another_transition() {
    let dir = tempfile::tempdir().unwrap();
    saved(dir.path());
    let mut first = FullscreenGuard::open(dir.path()).unwrap();
    let mut second = FullscreenGuard::open(dir.path()).unwrap();
    first.begin().unwrap();
    first.clear().unwrap();
    second.begin().unwrap();
    first.clear().unwrap();
    assert!(first.begin().is_err());
    drop(first);
    drop(second);
    assert!(FullscreenGuard::open(dir.path()).unwrap().recovered);
}

#[test]
fn a_waiting_open_follows_the_other_transitions_outcome() {
    for crashed in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let settings = saved(dir.path());
        let mut active = FullscreenGuard::open(dir.path()).unwrap();
        active.begin().unwrap();
        let root = dir.path().to_owned();
        let waiting = std::thread::spawn(move || {
            FullscreenGuard::open_waiting(&root).map(|guard| guard.recovered)
        });
        if crashed {
            drop(active);
        } else {
            active.clear().unwrap();
        }
        assert_eq!(waiting.join().unwrap().unwrap(), crashed);
        assert_eq!(
            video_settings::load(dir.path()).unwrap().fullscreen,
            !crashed && settings.fullscreen
        );
    }
}

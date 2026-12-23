//! Process lifecycle around the client: crash capture, first-run asset preparation, update checks.

use anyhow::{Context, Result};
use launcher_host::lifecycle::{crash, update};

mod client_logs;
pub(crate) mod heartbeat;

use launcher::{
    install_layout::InstallLayout,
    menu::settings_options::{SETTINGS_FILE, SettingsOptions},
};
use launcher_host::lifecycle::crash::protocol::Stage;
use std::{
    sync::{
        Once, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

static LAUNCHED_AT: OnceLock<Instant> = OnceLock::new();
/// Set once startup is acknowledged: a failure from then on happened while the game ran.
static STARTED: AtomicBool = AtomicBool::new(false);

/// When client startup began; the first call records it.
pub(crate) fn launched_at() -> Instant {
    *LAUNCHED_AT.get_or_init(Instant::now)
}

/// Anchors launch timing before argument parsing and logging setup.
pub fn record_launch() {
    render_scene::startup_timing::StartupTiming::start(launched_at());
}

/// Names the directory where wgpu's DX12 backend keeps compiled shaders across launches.
#[cfg(windows)]
const DX12_SHADER_CACHE_ENV: &str = "WGPU_DX12_SHADER_CACHE_DIR";

/// Points DX12 at this install's shader cache. Call it from `main` before anything starts a thread;
/// child processes inherit the choice.
#[cfg(windows)]
pub fn persist_dx12_shaders() {
    // An unresolved layout is reported by `before_run`.
    let Ok(layout) = InstallLayout::discover() else {
        return;
    };
    let configured = std::env::var_os(DX12_SHADER_CACHE_ENV);
    if let Some(dir) = dx12_shader_cache(configured.as_deref(), &layout) {
        // SAFETY: `main` calls this before logging, crash capture, task pools or wgpu start a
        // thread, so nothing reads the environment concurrently. Windows also serializes access.
        unsafe { std::env::set_var(DX12_SHADER_CACHE_ENV, dir) };
    }
}

/// Returns the shader cache directory to set, or `None` when `configured` already decides, where
/// empty turns the cache off, or when the directory is relative.
#[cfg(any(windows, test))]
fn dx12_shader_cache(
    configured: Option<&std::ffi::OsStr>,
    layout: &InstallLayout,
) -> Option<std::path::PathBuf> {
    let dir = layout.dx12_shader_cache_dir();
    (configured.is_none() && dir.is_absolute()).then_some(dir)
}

/// The `--first-run-setup` child process: logs as the client does, through the inherited
/// stderr the client captures, then runs the setup window and returns its exit code.
pub fn run_first_run_setup() -> i32 {
    crate::app::logging::install(crate::app::logging::Process::Setup);
    let code = first_run::run_setup_process();
    diagnostics::console::flush_before_exit();
    code
}

/// The `--crash-monitor` child process: logs to its own `crash-monitor.log`, then watches the
/// client until it exits and reports a crash; returns its exit code. iOS cannot start one.
#[cfg(not(target_os = "ios"))]
pub fn run_crash_monitor() -> i32 {
    crate::app::logging::install(crate::app::logging::Process::Monitor);
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(2).collect();
    let Some(args) = crash_monitor::Args::parse(&args) else {
        diagnostics::log_stderr!(
            "usage: cinnabar {} <socket> <parent pid> <crash dir>",
            crash::MONITOR_FLAG
        );
        return 2;
    };
    let layout = InstallLayout::discover().ok();
    let code = match crash_monitor::run(&args, layout.as_ref()) {
        Ok(_) => 0,
        Err(error) => {
            bevy::log::error!("{error}");
            1
        }
    };
    diagnostics::console::flush_before_exit();
    code
}

/// Runs pre-window duties for a packaged install; a no-op for development checkouts.
/// `assets_overridden` skips asset preparation when the caller supplied its own carrier path.
/// `replay` names the offline viewer, which may run beside the client that opened it.
/// Returns `false` when the user quit first-time setup, so the client should exit quietly.
pub fn before_run(assets_overridden: bool, replay: bool) -> Result<bool> {
    record_launch();
    let layout = start_session(replay)?;
    if !layout.is_installed() {
        return Ok(true);
    }
    update::on_next_release(first_run::prepare_next_release);
    update::check_in_background(&layout);

    // An update helper waiting on this start must not mistake a long asset download, or a
    // player answering the ownership gate, for a hang. Supplied carriers skip only preparation.
    let outcome = update::while_preparing(
        &layout,
        &first_run::progress_file(&layout),
        first_run::awaiting_user,
        || {
            if assets_overridden {
                first_run::ensure_owned(&layout)
            } else {
                first_run::ensure_prepared(&layout)
            }
        },
    )?;
    match outcome {
        first_run::Outcome::Quit => return Ok(false),
        // Preparation rewrote carriers that a preload may already hold.
        first_run::Outcome::Prepared => crate::app::startup::discard_preloaded(),
        first_run::Outcome::NotNeeded => {}
    }
    Ok(true)
}

/// Starts the client session and loads the default startup carriers on the calling thread for
/// the next [`crate::run`]. Android's setup activity calls this before it starts the game
/// activity, whose UI thread waits on the game thread until the event loop starts; Android
/// reports the app as not responding when that wait reaches 5 s. Failures are left for
/// [`before_run`] and [`crate::run`] to report. A retried setup reuses an earlier preload unless
/// `rewritten` says setup has rewritten the carriers since.
pub fn preload(rewritten: bool) {
    record_launch();
    let Ok(layout) = start_session(false) else {
        return;
    };
    crate::thread_budget::ThreadBudget::configure_global_rayon();
    crate::app::startup::preload(&layout, rewritten);
}

/// Starts client logging and this session's log files, so Android's setup activity records its
/// ownership check even when the player quits before [`preload`].
pub fn start_logging() {
    let _ = start_session(false);
}

/// Starts client logging, crash capture and this session's log files on the first call in the
/// process, then resolves the install layout on every call. The offline viewer logs to its own
/// directory, as a second session in the client's would archive the running client's files.
fn start_session(replay: bool) -> Result<InstallLayout> {
    static LOGGING: Once = Once::new();
    static SESSION_FILES: Once = Once::new();
    LOGGING.call_once(|| crate::app::logging::install(crate::app::logging::Process::Client));
    let layout = InstallLayout::discover().context("resolve install layout")?;
    SESSION_FILES.call_once(|| {
        seed_settings(&layout);
        crate::app::logging::apply_saved_verbose_setting(&layout);
        crash::prune_reports(&layout);
        // The monitor starts first, so it can report even a failure of the rest of startup. Android
        // and iOS start none, and report crashes in-process.
        let monitor = if cfg!(any(target_os = "android", target_os = "ios")) {
            None
        } else {
            crash::monitor::MonitorCommand::current_exe().ok()
        };
        let mut log_dir = layout.log_dir();
        if replay {
            log_dir.push("replay");
        }
        client_logs::install_crash_capture(&layout, &log_dir, monitor.as_ref());
        client_logs::capture(&log_dir);
        client_logs::capture_core(&log_dir);
        crash::logs_ready();
    });
    Ok(layout)
}

/// Writes a missing settings file before the renderer or a join leaves the files that mark an
/// existing install, so a new player is not mistaken for one on the next launch.
fn seed_settings(layout: &InstallLayout) {
    let root = &layout.user_data_root;
    let existing_install = launcher_host::renderer_startup::has_started(root)
        || launcher_host::client_random_id::is_saved(root);
    let path = layout.user_config_root.join(SETTINGS_FILE);
    if let Err(error) = SettingsOptions::create_missing(&path, existing_install) {
        bevy::log::warn!("could not create the settings file: {error}");
    }
}

/// Shows why `main` failed when this build has no console for it: the crash monitor shows it
/// in the crash window once this process exits, else a native alert does. Before startup is
/// acknowledged that says the game couldn't start, afterwards that it stopped.
pub fn show_failure(error: &anyhow::Error) {
    if !launcher_host::desktop::gui_subsystem() {
        return;
    }
    let stage = if STARTED.load(Ordering::Acquire) {
        Stage::Runtime
    } else {
        Stage::Startup
    };
    let text = format!("{error:#}");
    if !crash::report_failure(stage, &text) {
        alert_failure(stage, &text);
    }
}

/// Shows `text` in a native alert titled for `stage` as the crash window would be.
#[cfg(not(target_os = "ios"))]
fn alert_failure(stage: Stage, text: &str) {
    use launcher_host::native_dialog::{NativePrompter, Prompter};
    NativePrompter.alert(&crash_monitor::window::failure_title(stage), text);
}

/// Shows nothing: iOS has no dialog tool here, so the logged failure is its only record.
#[cfg(target_os = "ios")]
fn alert_failure(_stage: Stage, _text: &str) {}

/// Acknowledges startup once the renderer confirms several completed primary-window frames.
pub fn acknowledge_startup(
    presented: bevy::prelude::Res<render_scene::startup_presentation::StartupPresentation>,
    mut sent: bevy::prelude::Local<bool>,
) {
    acknowledge_if_presented(&presented, &mut sent, || {
        STARTED.store(true, Ordering::Release);
        update::acknowledge_startup();
    });
}

/// Main-world progress cannot confirm startup without render-completion feedback.
fn acknowledge_if_presented(
    presented: &render_scene::startup_presentation::StartupPresentation,
    sent: &mut bool,
    acknowledge: impl FnOnce(),
) {
    if !*sent && presented.is_complete() {
        *sent = true;
        acknowledge();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::prelude::*;
    use render_scene::startup_presentation::StartupPresentation;

    #[derive(Default, Resource)]
    struct Acknowledgements(u8);

    /// Records the lifecycle gate's side effect without touching a real install or global state.
    fn probe(
        presented: Res<StartupPresentation>,
        mut sent: Local<bool>,
        mut acknowledgements: ResMut<Acknowledgements>,
    ) {
        acknowledge_if_presented(&presented, &mut sent, || acknowledgements.0 += 1);
    }

    #[test]
    fn dx12_shaders_persist_beside_the_pipeline_cache_by_default() {
        let layout = launcher::test_support::scratch("dx12-shader-cache");
        let dir = dx12_shader_cache(None, &layout).unwrap();
        assert!(dir.is_absolute());
        assert_eq!(dir, layout.user_data_root.join("cache/dx12-shader-cache"));
        assert_eq!(dir.parent(), layout.pipeline_cache_dir().parent());
    }

    /// Players and benchmarks redirect the cache with a path and turn it off with an empty value.
    #[test]
    fn a_configured_dx12_shader_cache_is_left_alone() {
        let layout = launcher::test_support::scratch("dx12-shader-cache-set");
        for configured in ["custom-cache", ""] {
            assert_eq!(dx12_shader_cache(Some(configured.as_ref()), &layout), None);
        }
    }

    /// A relative directory would let the working directory choose the bytecode.
    #[test]
    fn a_relative_dx12_shader_cache_is_never_set() {
        let mut layout = launcher::test_support::scratch("dx12-shader-cache-relative");
        layout.user_data_root = "relative".into();
        assert_eq!(dx12_shader_cache(None, &layout), None);
    }

    /// Either file an earlier launch leaves behind keeps the old world resolution.
    #[test]
    fn only_a_new_install_starts_without_a_saved_world_resolution() {
        use launcher::menu::settings_options::SettingId;
        use launcher_host::{client_random_id, renderer_startup::StartupGuard};
        let index = SettingId::RenderResolution.index();
        let saved = |leave_files: fn(&std::path::Path)| {
            let layout = launcher::test_support::scratch("seed-settings");
            leave_files(&layout.user_data_root);
            seed_settings(&layout);
            SettingsOptions::load(&layout.user_config_root.join(SETTINGS_FILE))
                .option_preference(index)
        };
        let unset = SettingsOptions::default().option_preference(index);
        assert_eq!(saved(|_| {}), unset);
        assert_ne!(saved(|root| drop(StartupGuard::open(root).unwrap())), unset);
        assert_ne!(
            saved(|root| {
                client_random_id::load(root).unwrap();
            }),
            unset
        );
    }

    #[test]
    fn main_updates_cannot_acknowledge_startup_until_presentations_complete() {
        let mut app = App::new();
        app.init_resource::<StartupPresentation>()
            .init_resource::<Acknowledgements>()
            .add_systems(First, probe);
        for _ in 0..10 {
            app.update();
        }
        assert_eq!(app.world().resource::<Acknowledgements>().0, 0);
        let renderer = app.world().resource::<StartupPresentation>().clone();
        for _ in 1..StartupPresentation::REQUIRED_FRAMES {
            renderer.record_completed_frame();
            for _ in 0..10 {
                app.update();
            }
            assert_eq!(app.world().resource::<Acknowledgements>().0, 0);
        }
        renderer.record_completed_frame();
        app.update();
        assert_eq!(app.world().resource::<Acknowledgements>().0, 1);
        for _ in 0..10 {
            app.update();
        }
        assert_eq!(app.world().resource::<Acknowledgements>().0, 1);
    }
}

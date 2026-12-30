//! One background signed-release check and the launcher's explicit update decisions.

mod announcements;
#[cfg(test)]
mod channel_tests;
mod handoff;
#[cfg(target_os = "linux")]
mod manual;
mod releases;
#[cfg(test)]
mod tests;
mod worker;

use announcements::Announcement;

use launcher::{
    install_layout::InstallLayout,
    menu::{
        settings_options::{SETTINGS_FILE, SettingsOptions},
        updates::{Action, DownloadProgress, Preferences, Ready as Notice, Status, View},
    },
};
use std::{
    path::PathBuf,
    sync::{Mutex, OnceLock},
    time::Duration,
};
use time::OffsetDateTime;
use update_installer::startup;
use update_manifest::channel::Channel;

/// Fallback poll between launch checks and release notices.
const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
const CHECK_POLL_INTERVAL: Duration = Duration::from_secs(60);
const MANUAL_POLL_INTERVAL: Duration = Duration::from_secs(1);
const FETCH_TIMEOUT: Duration = Duration::from_secs(15);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const FLATPAK_APP_ID: &str = "io.github.cinnabar_mc.cinnabar";
static LAYOUT: OnceLock<InstallLayout> = OnceLock::new();
static STATE: Mutex<State> = Mutex::new(State::new());
/// Held while the exit handoff runs and true once it has run; see [`apply_after_exit`].
static EXIT_HANDOFF: Mutex<bool> = Mutex::new(false);
/// Held while the worker unpacks an offer, which the exit handoff lets finish.
static PREPARING: Mutex<()> = Mutex::new(());
/// Longest the exit handoff waits for an unpacking the helper would otherwise repeat.
const PREPARE_EXIT_WAIT: Duration = Duration::from_secs(60);
/// Longest a relaunch waits for a renderer startup write a stuck client is still making.
const STARTUP_RELEASE_WAIT: Duration = Duration::from_secs(1);
#[cfg(target_os = "linux")]
static MANUAL: OnceLock<manual::Running> = OnceLock::new();
#[cfg(unix)]
static STARTUP: OnceLock<update_installer::recovery::Startup> = OnceLock::new();
static NEXT_RELEASE: OnceLock<NextRelease> = OnceLock::new();

/// Receives each offered release's unpacked prep kit, or `None` once no release is staged;
/// called on the update worker, so it must hand long work to its own thread.
pub type NextRelease = fn(&InstallLayout, Option<&std::path::Path>);

/// Lets carrier preparation start on an offered release while this client runs.
pub fn on_next_release(hook: NextRelease) {
    let _ = NEXT_RELEASE.set(hook);
}

#[derive(Clone)]
struct Ready {
    expires: OffsetDateTime,
    stage: PathBuf,
    notice: Notice,
    /// Explicit older-build consent is valid only for this installed version and build.
    switch_from: Option<update_manifest::build::Build>,
    /// The installed destination when this process runs from a downloaded manual package.
    target: Option<PathBuf>,
    /// Keeps the offered stage alive while a later download replaces the cache.
    lease: Option<std::sync::Arc<std::fs::File>>,
}

impl Ready {
    /// The verified offer always has a known publishing channel for its offline handoff.
    fn channel(&self) -> Channel {
        self.notice
            .release
            .channel
            .expect("verified release channel")
    }

    /// Presents the verified selection's version and expiry while retaining its own stage reader.
    fn new(
        stage: PathBuf,
        reader: std::fs::File,
        selected: update_installer::stage::Selection,
        switch_from: Option<update_manifest::build::Build>,
        writable: bool,
    ) -> Self {
        let switching = switch_from.is_some();
        Self {
            expires: selected.manifest.expires,
            stage,
            switch_from,
            target: None,
            lease: Some(std::sync::Arc::new(reader)),
            notice: Notice {
                release: update_manifest::build::Build::from(&selected.manifest),
                switching,
                writable,
                protocol_required: false,
            },
        }
    }
}

struct State {
    manual_download: bool,
    updater: Option<update_installer::lease::Updater>,
    last_poll: Option<u64>,
    preferences: Preferences,
    ready: Option<Ready>,
    dismissed: bool,
    requested: bool,
    /// A setting needs a fresh client; an accepted update's helper already starts one.
    relaunch: bool,
    switch_now: bool,
    switch_available: bool,
    stable_available: bool,
    protocol_required: bool,
    message: Option<String>,
    generation: u64,
    running: bool,
    /// A launch or release notice wants a fresh check regardless of the completion stamp.
    check_now: bool,
    manual_check: bool,
    status: Status,
    target: Option<update_manifest::build::Build>,
    download: Option<DownloadProgress>,
    waiting_for_channel: bool,
    announcement: Option<Announcement>,
    startup: StartupPhase,
}

/// The process a finished client leaves behind.
enum ExitStep {
    Update(Box<Ready>),
    Relaunch,
    Exit,
}

/// Good frames authorize confirmation; update checks begin once recovery has finished.
#[derive(Eq, PartialEq)]
enum StartupPhase {
    Preparing,
    Confirming,
    Complete,
}

impl State {
    /// Polls the persisted completion stamp; skipped polls never move the next deadline.
    fn tick(&mut self, root: &std::path::Path, now: u64) -> bool {
        if self.running
            || self.requested
            || self.last_poll.is_some_and(|last| {
                now >= last
                    && now - last
                        < if self.manual_download && self.updater.is_none() {
                            MANUAL_POLL_INTERVAL
                        } else {
                            CHECK_POLL_INTERVAL
                        }
                        .as_secs()
            })
        {
            return false;
        }
        self.last_poll = Some(now);
        if self.updater.is_none() {
            self.updater = std::fs::create_dir_all(root)
                .and_then(|()| update_installer::lease::Updater::try_acquire(root))
                .ok();
            if self.updater.is_some() {
                // Restore downloaded offers even when the next network check is not due.
                return true;
            }
        }
        self.updater.is_some()
            && self.preferences.checks
            && due(worker::last_check(root, self.preferences.channel), now)
    }

    /// Clears old channel consent and requests an immediate check when the selection changes.
    fn configure(&mut self, preferences: Preferences) -> Option<bool> {
        if self.requested || self.preferences == preferences {
            return None;
        }
        if self.preferences.channel == preferences.channel
            && self.preferences.checks == preferences.checks
        {
            // Quit-time installation does not change an active download's channel or permission.
            self.preferences = preferences;
            return None;
        }
        let channel_changed = self.preferences.channel != preferences.channel;
        if channel_changed {
            self.announcement = None;
            self.ready = None;
            self.dismissed = false;
            self.switch_now = false;
            self.switch_available = false;
            self.message = None;
            self.target = None;
            self.waiting_for_channel = false;
        }
        if !preferences.checks {
            self.announcement = None;
        }
        self.status = if self.running {
            Status::Checking
        } else {
            Status::Idle
        };
        // Restoring saved preferences during startup is not a user-requested network check.
        self.manual_check = channel_changed && self.startup == StartupPhase::Complete;
        self.check_now |= self.manual_check;
        self.download = None;
        self.preferences = preferences;
        self.generation += 1;
        Some(channel_changed)
    }

    /// Requests a fresh network check without changing the automatic-check preference.
    fn request_check(&mut self) -> bool {
        if self.running || self.requested || self.startup != StartupPhase::Complete {
            return false;
        }
        self.manual_check = true;
        self.check_now = true;
        true
    }

    /// Requests one manual channel switch and replaces the switch offer with download progress.
    fn request_switch(&mut self) -> bool {
        if !self.switch_available || self.requested {
            return false;
        }
        self.switch_now = true;
        self.waiting_for_channel = false;
        self.switch_available = false;
        self.message = Some("Downloading this channel's update…".into());
        self.dismissed = false;
        self.generation += 1;
        true
    }

    /// Keeps the selected subscription without authorizing its older release to install.
    fn wait_for_channel(&mut self) {
        if self.switch_available && !self.switch_now {
            self.waiting_for_channel = true;
        }
    }

    /// Accepts transfer measurements only from the current channel's worker.
    fn download_progress(&mut self, generation: u64, received_bytes: u64, total_bytes: u64) {
        if self.accepts_worker(generation) {
            self.status = Status::Downloading;
            self.download = Some(DownloadProgress {
                received_bytes,
                total_bytes,
            });
        }
    }

    /// Ends a worker's progress on every outcome without clearing a newer action's message.
    fn finish_check(&mut self, generation: u64, switch_now: bool, failed: bool) -> bool {
        self.running = false;
        if self.generation != generation {
            return true;
        }
        self.download = None;
        self.status = if failed {
            Status::Failed
        } else if self.status.is_busy() {
            Status::Idle
        } else {
            self.status
        };
        if switch_now {
            self.switch_now = false;
            self.switch_available = failed;
            self.message =
                failed.then(|| "Could not download this channel's update. Try again.".into());
        }
        false
    }

    /// Replaces an offer only for the active worker and clears its completed progress message.
    fn offer(&mut self, ready: Ready, generation: u64) {
        if self.accepts_worker(generation) {
            if ready.channel() == Channel::Stable {
                self.stable_available = true;
            }
            self.ready = Some(ready);
            self.switch_available = false;
            self.message = None;
        }
    }

    /// Holds one session's preferences and consent, without a persisted transaction state.
    const fn new() -> Self {
        Self {
            manual_download: false,
            updater: None,
            last_poll: None,
            preferences: Preferences::DEFAULT,
            ready: None,
            dismissed: false,
            requested: false,
            relaunch: false,
            switch_now: false,
            switch_available: false,
            stable_available: false,
            protocol_required: false,
            message: None,
            generation: 0,
            running: false,
            check_now: false,
            manual_check: false,
            status: Status::Idle,
            target: None,
            download: None,
            waiting_for_channel: false,
            announcement: None,
            startup: StartupPhase::Preparing,
        }
    }

    /// An explicit Later choice suppresses the optional quit-time install for this session too.
    fn applies_on_exit(&self, now: OffsetDateTime) -> bool {
        self.ready.as_ref().is_some_and(|ready| {
            ready.notice.writable
                && ready.expires > now
                && (self.requested
                    || (ready.target.is_none()
                        && ready.switch_from.is_none()
                        && self.preferences.install_on_quit
                        && !self.dismissed))
        })
    }

    /// Freezes the offered stage and cancels background work before accepting shutdown.
    fn request_restart(&mut self, now: OffsetDateTime) -> bool {
        if !self
            .ready
            .as_ref()
            .is_some_and(|ready| ready.notice.writable && ready.expires > now)
        {
            return false;
        }
        self.requested = true;
        self.generation += 1;
        true
    }

    /// Coalesces newer release hints on the selected channel without trusting their payloads.
    fn release_published(
        &mut self,
        release: &bridge::CinnabarRelease,
        current: (&str, u64),
        now: u64,
        jitter: u64,
    ) -> bool {
        if !self.preferences.checks || release.channel != self.preferences.channel.name() {
            return false;
        }
        let hint = Announcement::new(&release.version, release.build, now, jitter);
        // Older v1 notices omit the build; their same-version pushes still request a fresh check.
        let legacy = release.build == 0 && release.version == current.0;
        if (!legacy && !hint.ahead_of(current.0, current.1))
            || self
                .announcement
                .as_ref()
                .is_some_and(|pending| !hint.ahead_of(&pending.version, pending.build))
        {
            return false;
        }
        self.announcement = Some(hint);
        true
    }

    /// Retains a bounded retry only for the hint this worker actually checked.
    fn finish_announcement(
        &mut self,
        checked: Option<&Announcement>,
        behind: bool,
        now: u64,
        jitter: u64,
    ) {
        if checked.is_some()
            && self.announcement.as_ref() == checked
            && (!behind
                || !self
                    .announcement
                    .as_mut()
                    .is_some_and(|hint| hint.retry(now, jitter)))
        {
            self.announcement = None;
        }
    }

    /// Only the current worker may change stages, and accepted shutdown freezes its choice.
    fn accepts_worker(&self, generation: u64) -> bool {
        self.generation == generation && !self.requested
    }

    /// What the finished client starts, at most once: the update helper relaunches it itself.
    fn exit_step(&mut self, now: OffsetDateTime) -> ExitStep {
        let update = if self.updater.is_some() {
            self.handoff_after_exit(now)
        } else {
            None
        };
        match update {
            Some(ready) => ExitStep::Update(Box::new(ready)),
            None if self.relaunch => {
                // The next client takes the updater role at startup, or waits a poll for it.
                self.updater = None;
                ExitStep::Relaunch
            }
            None => ExitStep::Exit,
        }
    }

    /// Hands an accepted Restart to the helper even if expiry changes during shutdown.
    fn handoff_after_exit(&mut self, now: OffsetDateTime) -> Option<Ready> {
        if self.requested {
            self.ready
                .as_ref()
                .filter(|ready| ready.notice.writable)
                .cloned()
        } else if self.applies_on_exit(now) && self.request_restart(now) {
            self.ready.clone()
        } else {
            None
        }
    }
}

/// Configures installed clients; stage and network checks begin after startup acknowledgement.
/// iOS apps update only by sideloading a newer IPA.
pub fn check_in_background(layout: &InstallLayout) {
    if managed_install() || !layout.is_installed() || cfg!(target_os = "ios") {
        return;
    }
    let _ = LAYOUT.set(layout.clone());
    #[cfg(target_os = "linux")]
    if let Some(running) = manual::Running::detect(layout) {
        let _ = MANUAL.set(running);
        if let Ok(mut state) = STATE.lock() {
            state.manual_download = true;
        }
    }
    tick(OffsetDateTime::now_utc());
    #[cfg(unix)]
    if let Ok(startup) =
        handoff::installed_target().and_then(update_installer::recovery::Startup::observe)
    {
        let _ = STARTUP.set(startup);
    }
    configure(
        SettingsOptions::load(&layout.user_config_root.join(SETTINGS_FILE)).update_preferences(),
    );
    worker::start(false);
}

/// Shares live preferences with the worker; channel changes always clear earlier consent.
pub fn configure(mut preferences: Preferences) {
    // The launch environment is read once; the menu configures every frame.
    static CHECKS_DISABLED: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        std::env::var("CINNABAR_UPDATE_CHECK").is_ok_and(|value| value == "0")
    });
    if *CHECKS_DISABLED {
        preferences.checks = false;
    }
    let force = STATE
        .lock()
        .ok()
        .and_then(|mut state| state.configure(preferences));
    if let Some(force) = force {
        worker::start(force);
    }
}

/// Presents a verified ready stage and channel availability through the launcher data contract.
pub fn view() -> View {
    if managed_install() {
        return View {
            managed: true,
            active: false,
            ..View::default()
        };
    }
    let now = OffsetDateTime::now_utc();
    tick(now);
    let Ok(state) = STATE.lock() else {
        return View {
            active: false,
            ..View::default()
        };
    };
    if state.updater.is_none() {
        return View {
            active: false,
            manual_pending: state.manual_download,
            ..View::default()
        };
    }
    View {
        ready: state
            .ready
            .as_ref()
            .filter(|ready| !state.dismissed && ready.expires > now)
            .map(|ready| {
                let mut notice = ready.notice.clone();
                notice.protocol_required = state.protocol_required;
                notice
            }),
        status: state.status,
        stable_available: state.stable_available,
        switch_available: state.switch_available,
        message: state.message.clone(),
        target: state.target.clone(),
        download: state.download,
        waiting_for_channel: state.waiting_for_channel,
        ..View::default()
    }
}

/// Only this application's Flatpak installation delegates updates to the package manager.
fn managed_install() -> bool {
    static MANAGED: OnceLock<bool> = OnceLock::new();
    *MANAGED.get_or_init(|| {
        cfg!(target_os = "linux") && owns_flatpak_sandbox(std::path::Path::new("/.flatpak-info"))
    })
}

/// Matches the marker's application identity, ignoring runtime and context entries.
fn owns_flatpak_sandbox(marker: &std::path::Path) -> bool {
    let Ok(info) = std::fs::read_to_string(marker) else {
        return false;
    };
    let mut application = false;
    info.lines().any(|line| {
        let line = line.trim();
        if line.starts_with('[') {
            application = line == "[Application]";
            return false;
        }
        application
            && line
                .split_once('=')
                .is_some_and(|(key, value)| key.trim() == "name" && value.trim() == FLATPAK_APP_ID)
    })
}

/// Raises the wording after a protocol refusal; it never changes update consent.
pub fn protocol_required() {
    if let Ok(mut state) = STATE.lock() {
        state.protocol_required = true;
    }
}

/// Returns true only when a verified, writable stage should trigger normal client shutdown.
pub fn act(action: Action) -> bool {
    let now = OffsetDateTime::now_utc();
    let mut download = None;
    let mut switch = false;
    let mut check = false;
    let quit = if let Ok(mut state) = STATE.lock() {
        if state.updater.is_none() {
            return false;
        }
        if state.requested {
            return true;
        }
        match action {
            Action::CheckNow => {
                check = state.request_check();
                false
            }
            Action::Restart => state.request_restart(now),
            Action::Later => {
                state.dismissed = true;
                state.requested = false;
                false
            }
            Action::Download => {
                download = state.ready.clone();
                false
            }
            Action::SwitchNow => {
                switch = state.request_switch();
                false
            }
            Action::WaitForChannel => {
                state.wait_for_channel();
                false
            }
        }
    } else {
        false
    };
    if let Some(ready) = download {
        handoff::open_download(ready);
    }
    if switch {
        worker::start(true);
    } else if check {
        worker::start(false);
    }
    quit
}

/// Starts the client again once this one has exited, unless an update does so first.
pub fn relaunch_after_exit() {
    STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .relaunch = true;
}

/// Starts the offline helper only for a click or the separately saved quit-time opt-in, or
/// relaunches the client for [`relaunch_after_exit`].
/// Both `main` and the shutdown watchdog call this; only the first call starts a helper, and a
/// later caller returns only after that handoff finishes, so neither exits under the other.
pub fn apply_after_exit() {
    once_at_exit(&EXIT_HANDOFF, start_exit_handoff);
}

/// Runs `handoff` at most once under `done`, blocking concurrent callers until it returns.
fn once_at_exit(done: &Mutex<bool>, handoff: impl FnOnce()) {
    let mut done = done
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !std::mem::replace(&mut *done, true) {
        handoff();
    }
}

/// Copies and starts the helper for the accepted stage, reopening this client if that fails, or
/// relaunches the client when only a setting asked for it.
fn start_exit_handoff() {
    let step = STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .exit_step(OffsetDateTime::now_utc());
    let ready = match step {
        ExitStep::Update(ready) => ready,
        ExitStep::Relaunch => return relaunch(),
        ExitStep::Exit => return,
    };
    // The window is already hidden, so finishing here is cheaper than the helper starting over.
    let deadline = std::time::Instant::now() + PREPARE_EXIT_WAIT;
    while matches!(
        PREPARING.try_lock(),
        Err(std::sync::TryLockError::WouldBlock)
    ) && std::time::Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(50));
    }
    if let Some(layout) = LAYOUT.get()
        && let Err(error) = handoff::spawn_or_restart(
            || handoff::spawn(layout, &ready),
            || {
                handoff::apply_target(&ready).and_then(|target| {
                    startup::Tree::spawn(&mut startup::client_command(&target))
                        .map(drop)
                        .map_err(Into::into)
                })
            },
        )
    {
        tracing::warn!("could not start updater: {error:#}");
    }
}

/// Starts the next client once this one holds nothing that would stop it: its workers are gone and
/// its renderer startup is released, even when the shutdown watchdog cut off a stuck main thread.
fn relaunch() {
    use super::{children, crash};
    if !crate::renderer_startup::termination::cancel_within(STARTUP_RELEASE_WAIT) {
        tracing::error!("could not restart the client: its renderer is still starting");
        return;
    }
    if let Err(error) = children::handoff_after_stopping(|| crash::relaunch(&crash::restart())) {
        tracing::error!("could not restart the client: {error}");
    }
}

/// Signals a complete first frame to the waiting helper.
pub fn acknowledge_startup() {
    let Some(layout) = LAYOUT.get() else {
        return;
    };
    let marker = startup_marker(layout);
    if let Ok(mut state) = STATE.lock() {
        state.startup = StartupPhase::Confirming;
    }
    #[cfg(unix)]
    let update_dir = layout.update_dir();
    std::thread::spawn(move || {
        if let Some(marker) = marker {
            let _ = std::fs::File::options()
                .write(true)
                .create_new(true)
                .open(marker);
        }
        #[cfg(unix)]
        if let Some(startup) = STARTUP.get()
            && let Err(error) = startup.confirm(&update_dir)
        {
            tracing::debug!("update recovery: {error:#}");
        }
        if let Ok(mut state) = STATE.lock() {
            state.startup = StartupPhase::Complete;
            state.check_now = true;
        }
        worker::start(false);
    });
}

/// Lets a copied helper restore an orphaned replacement only after this failed client has exited.
pub fn recover_after_failed_start() {
    #[cfg(unix)]
    if STATE
        .lock()
        .is_ok_and(|state| state.updater.is_some() && state.startup == StartupPhase::Preparing)
        && let Some(layout) = LAYOUT.get()
        && let Ok(target) = handoff::installed_target()
        && update_installer::recovery::needs_rollback(&target, &layout.update_dir())
        && let Err(error) = handoff::spawn_recovery(layout, target)
    {
        tracing::warn!("could not start update recovery: {error:#}");
    }
}

/// Runs `prepare`, relaying each change to its `progress` report to a waiting update helper;
/// `awaiting_user` marks reports during which the helper must not time out.
pub fn while_preparing<T>(
    layout: &InstallLayout,
    progress: &std::path::Path,
    awaiting_user: fn(&[u8]) -> bool,
    prepare: impl FnOnce() -> T,
) -> T {
    let Some(marker) = startup_marker(layout) else {
        return prepare();
    };
    let mut relay = startup::Relay::start(marker, progress.to_owned(), awaiting_user);
    let (stop, stopped) = std::sync::mpsc::channel::<()>();
    let watcher = std::thread::spawn(move || {
        while stopped.recv_timeout(startup::PROGRESS_POLL)
            == Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        {
            relay.poll();
        }
        relay
    });
    let result = prepare();
    drop(stop);
    if let Ok(relay) = watcher.join() {
        relay.finish();
    }
    result
}

/// Whether this process, or the client that started it, was launched by the update helper.
pub fn launched_by_updater() -> bool {
    std::env::var_os(startup::STARTUP_ENV).is_some()
}

/// The helper's marker, accepted only inside this install's update directory.
fn startup_marker(layout: &InstallLayout) -> Option<PathBuf> {
    let marker = PathBuf::from(std::env::var_os(startup::STARTUP_ENV)?);
    (marker.starts_with(layout.update_dir())
        && marker
            .file_name()
            .is_some_and(|name| name == startup::STARTED))
    .then_some(marker)
}

/// Starts a fresh signed-manifest check for a release the Cinnabar API announced.
pub fn release_published(release: &bridge::CinnabarRelease) {
    let wanted = STATE.lock().is_ok_and(|mut state| {
        state.release_published(
            release,
            (env!("CARGO_PKG_VERSION"), update_manifest::build_number()),
            worker::now_secs(),
            announcements::jitter(),
        )
    });
    if wanted {
        worker::start(false);
    }
}

/// A corrected clock cannot suppress the next periodic check.
fn due(last: Option<u64>, now: u64) -> bool {
    last.is_none_or(|last| now < last || now - last >= CHECK_INTERVAL.as_secs())
}

/// Retries the lifetime updater role and starts a check only when this process's poll is due.
fn tick(now: OffsetDateTime) {
    let Some(layout) = LAYOUT.get() else {
        return;
    };
    let now = now.unix_timestamp().max(0) as u64;
    let run = if let Ok(mut state) = STATE.lock() {
        state.tick(&layout.update_dir(), now)
    } else {
        false
    };
    if run {
        worker::start(false);
    }
}

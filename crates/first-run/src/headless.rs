//! Consent and ordered preparation for setup without a window or native dialogs.

use std::{
    cell::{Cell, RefCell},
    fs::{self, OpenOptions},
    io::Write,
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};

use anyhow::Result;
use launcher::install_layout::InstallLayout;
use launcher_host::local_worlds::WorldError;

use crate::{
    CONSENT_BODY, GateHost, Outcome, Progress, Prompt, consent_recorded, prepare, record_consent,
    reporter, runner,
    screen::Meter,
    setup_title,
    status::{Phase, Status},
    updating,
};

const LOCAL_WORLDS_LABEL: &str = "Preparing local worlds";
const LOCAL_WORLDS_UNAVAILABLE: &str = "The local BDS server could not be prepared. Continuing \
     without it; setup tries again on the next launch.";

/// Independent setup requirements, so server preparation never forces a carrier rebuild.
#[derive(Clone, Copy, Default)]
pub(super) struct Pending {
    assets: bool,
    local_worlds: bool,
}

impl Pending {
    /// Checks the install's carriers and, on Android, its local-world runtime.
    pub(super) fn for_install(layout: &InstallLayout) -> Self {
        Self {
            assets: assets_needed(layout),
            local_worlds: layout.is_installed() && local_worlds_needed(layout),
        }
    }

    /// Whether setup has any work to perform.
    pub(super) fn any(self) -> bool {
        self.assets || self.local_worlds
    }
}

/// Whether a packaged install lacks current carriers or kept vanilla textures.
/// Local worlds are optional, so remote servers stay playable when their preparation fails.
pub(super) fn assets_needed(layout: &InstallLayout) -> bool {
    layout.is_installed()
        && (!prepare::selection(layout).is_ok_and(|selection| selection.is_current())
            || !prepare::vanilla_textures_kept(layout)
            || launcher_host::vanilla_music::needs_preparation(layout))
}

/// Desktop setup never downloads a server, even when the host can run local worlds.
fn local_worlds_needed(layout: &InstallLayout) -> bool {
    #[cfg(target_os = "android")]
    {
        launcher_host::local_worlds::android_server_needs_preparation(layout)
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = layout;
        false
    }
}

/// Setup operations whose ordering and cancellation can be exercised without downloads.
trait Preparer {
    /// Reports only missing or stale stages.
    fn pending(&self, layout: &InstallLayout) -> Pending;

    /// Publishes carriers without reporting overall setup completion.
    fn assets(
        &mut self,
        layout: &InstallLayout,
        cancel: &AtomicBool,
        report: &mut dyn FnMut(Status),
    ) -> Result<()>;

    /// Prepares local worlds after the caller has resolved Minecraft EULA consent.
    fn local_worlds(
        &mut self,
        layout: &InstallLayout,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(&str),
    ) -> Result<(), WorldError>;
}

struct Installed;

impl Preparer for Installed {
    fn pending(&self, layout: &InstallLayout) -> Pending {
        Pending::for_install(layout)
    }

    fn assets(
        &mut self,
        layout: &InstallLayout,
        cancel: &AtomicBool,
        report: &mut dyn FnMut(Status),
    ) -> Result<()> {
        prepare::prepare_assets(layout, cancel, report)
    }

    fn local_worlds(
        &mut self,
        layout: &InstallLayout,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(&str),
    ) -> Result<(), WorldError> {
        #[cfg(target_os = "android")]
        {
            launcher_host::local_worlds::prepare_android_server(layout, cancel, progress)
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = (layout, cancel, progress);
            Ok(())
        }
    }
}

/// Prepares without a window or dialogs, as Android's setup activity does. `consent` asks with a
/// title and body only when none is recorded, and `progress` receives each update to display;
/// failures arrive as the returned error instead. Android prepares local worlds after assets and before reporting readiness. Asset failures fail setup;
/// a BDS preparation failure is logged and reported, and setup still finishes so the game can
/// join remote servers and other local worlds. Setting `cancel` quits setup without reporting readiness.
pub fn prepare_headless(
    layout: &InstallLayout,
    cancel: &AtomicBool,
    consent: impl FnOnce(&str, &str) -> bool,
    mut progress: impl FnMut(&Progress),
) -> Result<Outcome> {
    let updating = updating(layout);
    let mut meter = Meter::default();
    prepare_with(
        layout,
        cancel,
        consent,
        |status: &Status| {
            if let Some(update) = Progress::new(status, &mut meter, Instant::now(), updating) {
                progress(&update);
            }
        },
        &mut Installed,
    )
}

/// Prepares through `host`, for an app that shows setup itself and cannot close when setup stops:
/// a failure offers to retry, and a run stopped by setting `cancel` returns to the consent screen,
/// which starts it again. Returns whether the game can start; `false` means the host closed.
pub fn prepare_with_host(
    layout: &InstallLayout,
    cancel: &AtomicBool,
    host: &mut dyn GateHost,
) -> bool {
    let host = RefCell::new(host);
    let open = Cell::new(true);
    let ask = |prompt: &Prompt| {
        open.set(host.borrow_mut().choose(prompt).is_some());
        open.get()
    };
    loop {
        cancel.store(false, Ordering::Relaxed);
        let updating = updating(layout);
        let outcome = prepare_headless(
            layout,
            cancel,
            |_, _| ask(&Prompt::consent(updating)),
            |update| host.borrow_mut().progress(update),
        );
        let prompt = match outcome {
            Ok(Outcome::Prepared | Outcome::NotNeeded) => return true,
            Ok(Outcome::Quit) => Prompt::consent(updating),
            Err(error) => Prompt::failure(updating, format!("{error:#}")),
        };
        if !open.get() || !ask(&prompt) {
            return false;
        }
    }
}

/// Runs the same setup flow with explicit preparation operations.
fn prepare_with(
    layout: &InstallLayout,
    cancel: &AtomicBool,
    consent: impl FnOnce(&str, &str) -> bool,
    progress: impl FnMut(&Status),
    preparer: &mut impl Preparer,
) -> Result<Outcome> {
    if cancel.load(Ordering::Relaxed) {
        return Ok(Outcome::Quit);
    }
    let pending = preparer.pending(layout);
    if cancel.load(Ordering::Relaxed) {
        return Ok(Outcome::Quit);
    }
    if !pending.any() {
        return Ok(Outcome::NotNeeded);
    }
    let mut report = reporter(layout, progress);
    let needs_consent = !consent_recorded(layout);
    if needs_consent {
        report(Status::awaiting_consent());
        if !consent(&setup_title(None), CONSENT_BODY) {
            report(Status::failed("Declined", "setup declined"));
            return Ok(Outcome::Quit);
        }
    }
    let result = (|| {
        ensure_active(cancel)?;
        if needs_consent {
            record_consent(layout)?;
        }
        report(Status::starting());
        ensure_active(cancel)?;
        if pending.assets {
            preparer.assets(layout, cancel, &mut report)?;
            ensure_active(cancel)?;
        }
        if pending.local_worlds {
            report(Status::new(Phase::LocalWorlds, 1, 1, LOCAL_WORLDS_LABEL));
            ensure_active(cancel)?;
            let mut previous = LOCAL_WORLDS_LABEL.to_owned();
            let prepared = preparer.local_worlds(layout, cancel, &mut |line| {
                if line != previous {
                    report(Status::new(Phase::LocalWorlds, 1, 1, line));
                    previous = line.to_owned();
                }
            });
            match prepared {
                Ok(()) => {}
                Err(WorldError::Cancelled) => return Err(runner::Cancelled.into()),
                Err(error) => {
                    ensure_active(cancel)?;
                    log_local_worlds_failure(layout, &error);
                    report(Status::new(
                        Phase::LocalWorlds,
                        1,
                        1,
                        LOCAL_WORLDS_UNAVAILABLE,
                    ));
                }
            }
        }
        ensure_active(cancel)
    })();
    match result {
        Ok(()) => {
            report(Status::ready());
            Ok(Outcome::Prepared)
        }
        // Also covers a failure that raced the cancellation, which nobody is waiting to retry.
        Err(error) if error.is::<runner::Cancelled>() || cancel.load(Ordering::Relaxed) => {
            Ok(Outcome::Quit)
        }
        Err(error) => {
            report(Status::failed("Failed", &format!("{error:#}")));
            Err(error)
        }
    }
}

/// Stops between stages and before readiness, including when a stage finishes after cancellation.
fn ensure_active(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        return Err(runner::Cancelled.into());
    }
    Ok(())
}

/// Keeps detailed server failures in the setup log while the activity receives a short message.
fn log_local_worlds_failure(layout: &InstallLayout, error: &WorldError) {
    if fs::create_dir_all(layout.log_dir()).is_err() {
        return;
    }
    let path = prepare::log_path(layout);
    if let Ok(mut log) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(log, "local-world preparation failed: {error}");
    }
}

#[cfg(test)]
mod tests;

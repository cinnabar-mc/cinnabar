//! First-run preparation of the game resources, which installers never ship.
//!
//! Runs before the game window: the ownership gate on every launch, then, when needed, consent,
//! the pinned sample pack and the optional Java font. Android also prepares local worlds.
//! A setup window in a child process shows desktop setup;
//! without one, native dialogs do. Android's setup activity draws setup, gate included, on its
//! startup screen. The iOS app draws setup with UIKit and links the compiler.
//! Progress is mirrored to `logs/first-run-status.json`.

mod download;
mod fs_retry;
mod headless;
mod next;
mod ownership;
mod prepare;
mod progress;
mod runner;
mod screen;
mod status;
#[cfg(test)]
mod test_support;
mod window;

use std::{fs, path::PathBuf, sync::atomic::AtomicBool};

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

pub use download::reclaim_abandoned_extractions;
pub use headless::{prepare_headless, prepare_with_host};
pub use next::prepare_next_release;
pub use ownership::{Button, GateHost, Prompt, verify_with_host};
use prepare::prepare;
pub use progress::Progress;
pub use runner::linked::{LinkedCompiler, link_compiler};
use status::Status;
pub use window::{SETUP_FLAG, run_setup_process};
use {
    launcher::install_layout::InstallLayout,
    launcher_host::native_dialog::{Consent, NativePrompter, Prompter},
};

const CONSENT_ENV: &str = "CINNABAR_ACCEPT_MOJANG_EULA";
#[cfg(not(target_os = "android"))]
const CONSENT_BODY: &str = "Cinnabar is for people who own Minecraft. Setup downloads the official sample resource pack and the Java Edition client from Mojang. It keeps only the Java font files. Local worlds may download the dedicated server separately. Cinnabar never redistributes these downloads.\n\nContinuing confirms you accept the Minecraft EULA (https://www.minecraft.net/eula). Setup takes a few minutes.";
#[cfg(target_os = "android")]
const CONSENT_BODY: &str = "Cinnabar is for people who own Minecraft. Setup downloads the official sample resource pack, Java Edition client and dedicated server from Mojang. It keeps only the font files from the Java client. Cinnabar prepares these resources on this device and never redistributes them. Local worlds may need preparation again after an app update.\n\nContinuing confirms you accept the Minecraft EULA (https://www.minecraft.net/eula). Setup takes a few minutes.";
const EULA_URL: &str = "https://www.minecraft.net/eula";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    NotNeeded,
    Prepared,
    /// The user declined or cancelled; the client should exit quietly.
    Quit,
}

/// Runs the ownership gate, then prepares a packaged install's resources when they are missing or
/// stale; a no-op for development checkouts. Carriers the previous version built in the
/// background are promoted without setup. Android's setup activity also tries to prepare local
/// worlds before starting the game.
pub fn ensure_prepared(layout: &InstallLayout) -> Result<Outcome> {
    ensure(layout, true)
}

/// Runs only the ownership gate, for launches that bring their own carriers.
pub fn ensure_owned(layout: &InstallLayout) -> Result<Outcome> {
    ensure(layout, false)
}

fn ensure(layout: &InstallLayout, prepare: bool) -> Result<Outcome> {
    // This launch's one probe of the device decides whether to ask.
    let local = launcher_host::ownership::probe_local();
    let verify = layout.is_installed() && !ownership::open_without_asking(layout, local);
    let promoted = prepare && next::promote(layout);
    let plan = window::Plan {
        verify,
        prepare: prepare && needs_preparation(layout),
    };
    if !plan.verify && !plan.prepare {
        return Ok(if promoted {
            Outcome::Prepared
        } else {
            Outcome::NotNeeded
        });
    }
    if cfg!(any(target_os = "android", target_os = "ios")) {
        // Both hosts run the gate and preparation before the game starts; a game that Android
        // restored after the process ended can only point back to them.
        if plan.verify {
            bail!(
                "{}",
                ownership::restored_refusal(ownership::local_refusal(local), local.sources())
            );
        }
        bail!("setup is incomplete; close and reopen the app to finish setup");
    }
    // An earlier run's report must not describe this one.
    let _ = fs::remove_file(progress_file(layout));
    after_window(
        layout,
        window::run_in_child(plan),
        &NativePrompter,
        env_consent(),
        plan,
    )
}

/// Finishes setup once the setup window process has ended with `child`. A window that could not
/// open, or whose process crashed (often inside a graphics driver), leaves the rest of `plan` to
/// `prompter`.
fn after_window(
    layout: &InstallLayout,
    child: window::ChildOutcome,
    prompter: &dyn Prompter,
    env_consent: bool,
    plan: window::Plan,
) -> Result<Outcome> {
    match child {
        window::ChildOutcome::Prepared => return Ok(Outcome::Prepared),
        window::ChildOutcome::Verified => return Ok(Outcome::NotNeeded),
        window::ChildOutcome::Quit => return Ok(Outcome::Quit),
        window::ChildOutcome::Crashed(code) => tracing::warn!(
            exit_code = ?code,
            "first-time setup window crashed; continuing setup with system dialogs"
        ),
        window::ChildOutcome::Unavailable => {}
    }
    if plan.verify {
        let title = setup_title(
            std::env::var(bootstrap_ui::window::TITLE_ENV)
                .ok()
                .as_deref(),
        );
        // The prompts wait on the player, which an update helper must not take for a hang.
        reporter(layout, |_| {})(Status::awaiting_ownership());
        let owned = ownership::with_dialogs(prompter, &title, &mut |sign_in, on_code| {
            ownership::verify(layout, sign_in, &AtomicBool::new(false), on_code)
        });
        if !owned {
            return Ok(Outcome::Quit);
        }
    }
    if !plan.prepare {
        return Ok(Outcome::NotNeeded);
    }
    ensure_with(layout, prompter, env_consent)
}

/// Whether required assets need setup. Local worlds are optional, so an unprepared server
/// never blocks remote play. An unreadable kit is reported during setup.
pub fn needs_preparation(layout: &InstallLayout) -> bool {
    headless::assets_needed(layout)
}

/// The first of `supplied`, such as carriers added to an IPA, that needs no setup because it was
/// built for the kit `layout` ships; otherwise `layout`, whose carriers setup prepares.
pub fn prefer_supplied(
    layout: InstallLayout,
    supplied: impl IntoIterator<Item = InstallLayout>,
) -> InstallLayout {
    let current = |supplied: &InstallLayout| {
        let carriers = &supplied.compiled_assets;
        supplied.vanilla_pack_dir().is_dir()
            && assets::carriers::required_present(carriers)
            && prepare::check(&layout, carriers).is_ok_and(|selection| selection.is_current())
    };
    supplied.into_iter().find(current).unwrap_or(layout)
}

/// An earlier set exists, so this run updates rather than sets up.
fn updating(layout: &InstallLayout) -> bool {
    layout.prepared_assets_dir().is_dir()
}

fn env_consent() -> bool {
    std::env::var_os(CONSENT_ENV).is_some_and(|v| v == "1")
}

fn consent_marker(layout: &InstallLayout) -> PathBuf {
    layout.prepare_workspace().join("eula-accepted")
}

/// What the user agreed to; new consent text or a new EULA link asks again.
fn consent_identity() -> String {
    format!(
        "{:x}\n",
        Sha256::digest(format!("{CONSENT_BODY}\n{EULA_URL}"))
    )
}

fn consent_recorded(layout: &InstallLayout) -> bool {
    fs::read_to_string(consent_marker(layout)).is_ok_and(|marker| marker == consent_identity())
}

fn record_consent(layout: &InstallLayout) -> Result<()> {
    let marker = consent_marker(layout);
    if let Some(parent) = marker.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&marker, consent_identity()).context("record consent")
}

/// The status file setup rewrites on every progress report, from either setup process.
pub fn progress_file(layout: &InstallLayout) -> PathBuf {
    layout.log_dir().join("first-run-status.json")
}

/// Whether `report`, read from [`progress_file`], says setup is waiting on the user.
pub fn awaiting_user(report: &[u8]) -> bool {
    status::awaiting_user(report)
}

/// Mirrors each report to the status file, then hands it to `forward`.
fn reporter<'a>(
    layout: &InstallLayout,
    mut forward: impl FnMut(&Status) + 'a,
) -> impl FnMut(Status) + 'a {
    let path = progress_file(layout);
    move |status| {
        let _ = status::write(&path, &status);
        forward(&status);
    }
}

fn setup_title(override_title: Option<&str>) -> String {
    format!(
        "{} first-time setup",
        launcher::window_title(override_title)
    )
}

/// The native-dialog flow, used when no setup window can open.
fn ensure_with(
    layout: &InstallLayout,
    prompter: &dyn Prompter,
    env_consent: bool,
) -> Result<Outcome> {
    if !needs_preparation(layout) {
        return Ok(Outcome::NotNeeded);
    }
    let title = setup_title(
        std::env::var(bootstrap_ui::window::TITLE_ENV)
            .ok()
            .as_deref(),
    );
    let mut report = reporter(layout, |_| {});
    if !env_consent && !consent_recorded(layout) {
        report(Status::awaiting_consent());
        match prompter.confirm(&title, CONSENT_BODY) {
            Consent::Accepted => {}
            Consent::Declined => {
                report(Status::failed("Declined", "setup declined"));
                return Ok(Outcome::Quit);
            }
            Consent::Unavailable => {
                let message = format!(
                    "Setup needs your consent, but no setup window, dialog or terminal could \
                     ask for it. Install zenity or kdialog, or start Cinnabar with \
                     {CONSENT_ENV}=1 to accept the Minecraft EULA ({EULA_URL})."
                );
                report(Status::failed("No consent prompt", &message));
                prompter.alert(&title, &message);
                bail!("{message}");
            }
        }
    }
    report(Status::starting());
    let is_update = updating(layout);
    record_consent(layout)?;
    prompter.info(
        &title,
        if is_update {
            "Updating game assets for this version of Cinnabar. This takes a few minutes."
        } else {
            "Preparing game assets. This happens once and takes a few minutes."
        },
    );
    match prepare(layout, &AtomicBool::new(false), &mut report) {
        Ok(()) => {
            prompter.info(&title, "Setup finished. Starting Cinnabar.");
            Ok(Outcome::Prepared)
        }
        Err(error) => {
            let message = format!("{error:#}");
            prompter.alert(
                &title,
                &format!(
                    "Setup failed: {message}\n\nDetails: {}",
                    prepare::log_path(layout).display()
                ),
            );
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests;

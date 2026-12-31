//! Durable renderer attempts and bounded recovery after startup or device loss.

use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::lifecycle::crash::state as crash_state;
use launcher::graphics_backend::{Adapter, Backend};

mod exit;
pub mod fullscreen;
mod owner;
mod recovery;
mod runtime;
pub(crate) mod termination;

use exit::Exit;
use owner::Owner;

#[derive(Serialize, Deserialize)]
struct Sentinel {
    #[serde(default)]
    owner: Option<Owner>,
    #[serde(default)]
    environment_override: bool,
    #[serde(flatten)]
    attempt: Attempt,
}

/// The last operation that must finish before startup is considered successful.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    EnumeratingAdapters,
    CreatingDevice,
    FirstPresentation,
    Ready,
}

/// A pending attempt remains on disk until the caller reports it [`StartupGuard::presented`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Attempt {
    pub backend: Backend,
    pub adapter: Option<Adapter>,
    pub stage: Stage,
    pub explicit: bool,
}

/// Successful choices and failed backends survive separate process launches.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Recovery {
    pub working: Option<Attempt>,
    failed: Vec<Backend>,
    #[serde(default)]
    version: String,
    #[serde(default)]
    graphics_api_revision: u64,
    /// An explicit API that failed; a saved Video choice of it falls back until changed.
    #[serde(default)]
    crashed_choice: Option<Backend>,
    /// The API whose latest startup ended without a known cause; a second such end excludes it.
    #[serde(default)]
    unexplained: Option<Backend>,
}

/// Owns the two local files used to diagnose an interrupted renderer startup.
pub struct StartupGuard {
    root: PathBuf,
    lock: Option<Arc<termination::Lease>>,
    owner: Owner,
    pub recovery: Recovery,
    pub interrupted: Option<Attempt>,
    /// The API that Auto avoids from this launch on, because it crashed in the previous one.
    pub crashed: Option<Backend>,
    pending: Option<Attempt>,
    completed: Option<Attempt>,
    retried: bool,
    environment_override: bool,
    /// Keeps a record of the working renderer, so a crash long after startup counts too.
    watch_session: bool,
}

/// Whether a client has started its renderer with this data root before.
pub fn has_started(root: &Path) -> bool {
    root.join(CHOICE_FILE).exists()
}

impl StartupGuard {
    /// Leases recovery state before consuming a sentinel left by an exited startup.
    pub fn open(root: &Path) -> Result<Self> {
        Self::open_version(root, launcher::PRODUCT_VERSION)
    }

    /// Starts a recovery cycle for this client version, discarding older crash exclusions.
    fn open_version(root: &Path, version: &str) -> Result<Self> {
        Self::open_after(root, version, exit::previous)
    }

    /// Opens the guard, asking `previous` how the process that left a sentinel ended.
    fn open_after(
        root: &Path,
        version: &str,
        previous: impl Fn(&Path, Option<&Owner>) -> Exit,
    ) -> Result<Self> {
        let mut active = termination::active()?;
        fs::create_dir_all(root)?;
        let lock = lease(root)?;
        let owner = Owner::current()?;
        let mut interrupted = load::<Sentinel>(&root.join(SENTINEL_FILE))?;
        let mut session = load::<Sentinel>(&root.join(SESSION_FILE))?;
        let mut recovery = Self::saved(root)?;
        if recovery.version != version {
            recovery.reset();
            recovery.version = version.to_owned();
            interrupted = None;
            session = None;
        }
        let avoided = recovery.failed.clone();
        if let Some(session) = &session {
            let exit = previous(&root.join(SESSION_FILE), session.owner.as_ref());
            recovery.session_ended(&session.attempt, session.environment_override, exit);
        }
        if let Some(sentinel) = &interrupted {
            let exit = previous(&root.join(SENTINEL_FILE), sentinel.owner.as_ref());
            recovery.interrupted(&sentinel.attempt, sentinel.environment_override, exit);
            if exit == Exit::Closed {
                interrupted = None;
            }
        }
        let crashed = recovery
            .failed
            .iter()
            .copied()
            .find(|backend| !avoided.contains(backend));
        save(&root.join(CHOICE_FILE), &recovery)?;
        remove(&root.join(SENTINEL_FILE))?;
        remove(&root.join(SESSION_FILE))?;
        active.register(&root.join(SENTINEL_FILE), &lock);
        Ok(Self {
            root: root.to_owned(),
            lock: Some(lock),
            owner,
            recovery,
            interrupted: interrupted.map(|sentinel| sentinel.attempt),
            crashed,
            pending: None,
            completed: None,
            retried: false,
            environment_override: false,
            watch_session: cfg!(target_os = "android"),
        })
    }

    /// Reads the pending operation for a local crash report without changing recovery state.
    pub fn pending(root: &Path) -> Result<Option<Attempt>> {
        let owner = Owner::current()?;
        Ok(load::<Sentinel>(&root.join(SENTINEL_FILE))?
            .filter(|sentinel| sentinel.owner.as_ref() == Some(&owner))
            .map(|sentinel| sentinel.attempt))
    }

    /// Reads the last successful choice and the bounded failure history.
    pub fn saved(root: &Path) -> Result<Recovery> {
        Ok(load(&root.join(CHOICE_FILE))?.unwrap_or_default())
    }

    /// Starts a fresh recovery cycle after a saved Graphics API choice, including choosing Auto
    /// again; an explicit choice keeps automatic exclusions for the Auto fallback it may need.
    pub fn refresh_settings(&mut self, revision: u64, explicit: bool) -> Result<()> {
        let _active = termination::active()?;
        self.require_lease()?;
        if self.recovery.graphics_api_revision != revision {
            if explicit {
                self.recovery.crashed_choice = None;
            } else {
                self.recovery.reset();
                self.interrupted = None;
                self.crashed = None;
            }
            self.recovery.graphics_api_revision = revision;
            save(&self.root.join(CHOICE_FILE), &self.recovery)?;
        }
        Ok(())
    }

    /// Keeps failures of this launch's forced backend out of saved Video and Auto exclusions.
    pub fn use_environment_override(&mut self) {
        self.environment_override = true;
    }

    /// Flushes the next operation to disk before the caller enters a native driver.
    pub fn begin(&mut self, attempt: Attempt) -> Result<()> {
        let _active = termination::active()?;
        self.require_lease()?;
        save(
            &self.root.join(SENTINEL_FILE),
            &Sentinel {
                owner: Some(self.owner.clone()),
                environment_override: self.environment_override,
                attempt: attempt.clone(),
            },
        )?;
        crash_state::set_renderer(&self.root, Some(&attempt));
        self.pending = Some(attempt);
        Ok(())
    }

    /// Clears a completed probe or returned error without classifying it as a native crash.
    pub fn failed(&mut self) -> Result<()> {
        let _active = termination::active()?;
        self.require_lease()?;
        if self.pending.is_some() {
            fs::remove_file(self.root.join(SENTINEL_FILE))
                .context("clear returned renderer startup error")?;
            self.pending = None;
        }
        crash_state::set_renderer(&self.root, None);
        Ok(())
    }

    /// Cancels a controlled exit without marking an unfinished backend as working or failed. The
    /// session ends here too, so a driver that faults while the process shuts down is not a crash.
    pub fn cancel(&mut self) -> Result<()> {
        if self.lock.is_some() {
            self.failed()?;
            self.lock = None;
        }
        if self.completed.take().is_some() && self.watch_session {
            let _active = termination::active()?;
            remove(&self.root.join(SESSION_FILE)).context("clear finished renderer session")?;
        }
        Ok(())
    }

    /// Saves the successful choice before removing the startup sentinel.
    pub fn presented(&mut self) -> Result<()> {
        let _active = termination::active()?;
        let Some(attempt) = self.pending.clone() else {
            return Ok(());
        };
        self.require_lease()?;
        self.recovery
            .succeeded(attempt.clone(), self.environment_override);
        save(&self.root.join(CHOICE_FILE), &self.recovery)?;
        if self.watch_session {
            save(
                &self.root.join(SESSION_FILE),
                &Sentinel {
                    owner: Some(self.owner.clone()),
                    environment_override: self.environment_override,
                    attempt: attempt.clone(),
                },
            )?;
        }
        fs::remove_file(self.root.join(SENTINEL_FILE))
            .context("clear renderer startup sentinel")?;
        crash_state::set_renderer(&self.root, self.recovery.working.as_ref());
        self.completed = self.recovery.working.clone();
        self.pending = None;
        self.lock = None;
        Ok(())
    }

    /// Prevents a completed guard from mutating files leased by a later startup.
    fn require_lease(&self) -> Result<()> {
        if self.lock.is_none() {
            bail!("renderer startup already completed");
        }
        Ok(())
    }
}

const SENTINEL_FILE: &str = "renderer-startup.json";
/// The renderer of the last session on Android, whose exit record tells whether it crashed.
const SESSION_FILE: &str = "renderer-session.json";
const LOCK_FILE: &str = "renderer-startup.lock";
const CHOICE_FILE: &str = "renderer-choice.json";
const MAX_FILE_BYTES: u64 = 64 * 1024;

/// Acquires mutation rights without waiting on another client's native graphics calls.
fn lease(root: &Path) -> Result<Arc<termination::Lease>> {
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join(LOCK_FILE))?;
    lock.try_lock().map_err(|error| match error {
        fs::TryLockError::WouldBlock => std::io::Error::new(
            std::io::ErrorKind::WouldBlock,
            "another client is starting its renderer; retry once it has started",
        ),
        fs::TryLockError::Error(error) => error,
    })?;
    Ok(Arc::new(termination::Lease(lock)))
}

/// Deletes a local state file that may not exist.
fn remove(path: &Path) -> std::io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Reads a bounded local state file, treating an absent file as a fresh install.
fn load<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("open {}", path.display())),
    };
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        bail!("renderer state exceeds size limit: {}", path.display());
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .with_context(|| format!("decode {}", path.display()))
}

/// Atomically replaces a state file after its bytes have reached local storage.
fn save(path: &Path, value: &impl Serialize) -> Result<()> {
    let root = path.parent().context("renderer state parent directory")?;
    fs::create_dir_all(root)?;
    let mut file = tempfile::NamedTempFile::new_in(root)?;
    file.write_all(&serde_json::to_vec(value)?)?;
    file.as_file().sync_all()?;
    file.persist(path)
        .with_context(|| format!("save {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests;

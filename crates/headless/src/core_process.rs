//! The one `bedrock-core` process every session of this client shares.

use crate::local_address;
use anyhow::{Context, Result, ensure};
use std::{
    env, io,
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

const POLL: Duration = Duration::from_millis(5);
/// How long a core may take to retire the last session and accept the next target.
const SELECT_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a closing core may take to leave its server before it is killed.
const STOP_TIMEOUT: Duration = Duration::from_secs(2);
/// How often a joining core is asked for its trust question, and how long it may take to reply.
const TRUST_POLL: Duration = Duration::from_millis(250);

/// Files under the user root that every core of this client shares.
pub struct UserFiles {
    pack_cache: PathBuf,
    /// Server keys the core trusts, in the graphical client's place and format.
    server_trust: PathBuf,
}

impl UserFiles {
    fn new(root: &Path) -> Self {
        let data = root.join("data");
        Self {
            pack_cache: data.join("resource-packs/v1/objects"),
            server_trust: data.join(bridge::SERVER_TRUST_FILE),
        }
    }
}

/// Builds the command that serves `socket_dir` with `files`.
pub type CoreCommand = fn(socket_dir: &Path, files: &UserFiles) -> Result<Command>;

/// Runs the `bedrock-core` beside this executable, which joins whatever [`Core::select`] names.
/// `GOMAXPROCS` and `GOMEMLIMIT` reach it from this process's environment.
pub fn sibling(socket_dir: &Path, files: &UserFiles) -> Result<Command> {
    let name = format!("bedrock-core{}", env::consts::EXE_SUFFIX);
    let mut command = Command::new(env::current_exe()?.with_file_name(name));
    command
        .arg("-control-status")
        .arg("-socket-dir")
        .arg(socket_dir)
        .arg("-resource-pack-cache-dir")
        .arg(&files.pack_cache)
        .arg("-server-trust-file")
        .arg(&files.server_trust);
    Ok(command)
}

/// A child killed if it outlives [`STOP_TIMEOUT`] after its stdin closes.
struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = stop(&mut self.0, STOP_TIMEOUT);
    }
}

/// Closes `child`'s stdin, kills it after `grace`, and reaps it either way.
fn stop(child: &mut Child, grace: Duration) -> io::Result<ExitStatus> {
    drop(child.stdin.take());
    let deadline = Instant::now() + grace;
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        thread::sleep(POLL);
    }
    child.kill()?;
    child.wait()
}

pub struct Core {
    // Dropped before the directory holding its sockets.
    process: Process,
    dir: tempfile::TempDir,
    files: UserFiles,
    control: tokio::runtime::Runtime,
    /// When to look for a trust question next.
    trust_due: Instant,
}

impl Core {
    /// Starts a core and waits until it accepts sessions.
    fn launch(root: &Path, command: CoreCommand) -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let files = UserFiles::new(root);
        std::fs::create_dir_all(&files.pack_cache)?;
        let child = command(dir.path(), &files)?
            .stdin(Stdio::piped())
            .spawn()
            .context("start bedrock-core")?;
        let mut core = Self {
            process: Process(child),
            dir,
            files,
            control: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?,
            trust_due: Instant::now(),
        };
        let deadline = Instant::now() + bridge::CORE_START_TIMEOUT;
        while !bridge::bridge_endpoint_exists(core.socket_dir()) {
            ensure!(
                core.process.0.try_wait()?.is_none(),
                "core exited before startup"
            );
            ensure!(Instant::now() < deadline, "core startup timed out");
            thread::sleep(POLL);
        }
        Ok(core)
    }

    /// Makes `address` the next session's server once the last session has left its own and
    /// withdrawn its trust question, so a rejoin meets neither.
    fn select(&self, address: &str) -> Result<()> {
        let dir = self.socket_dir();
        let target = bridge::ConnectTarget::Server(address.to_owned());
        self.control.block_on(async {
            tokio::time::timeout(SELECT_TIMEOUT, async {
                while bridge::read_status(dir).await?.network.is_some()
                    || bridge::poll_events(dir).await?.server_trust.is_some()
                {
                    tokio::time::sleep(POLL).await;
                }
                bridge::connect_target(dir, &target).await
            })
            .await
        })??;
        Ok(())
    }

    /// Answers the core's question whether to trust a server it does not know: yes on this
    /// machine, no elsewhere, where a redirect during login can lead. A refusal is an error.
    fn answer_trust(&mut self) -> Result<()> {
        let now = Instant::now();
        if now < self.trust_due {
            return Ok(());
        }
        self.trust_due = now + TRUST_POLL;
        let dir = self.dir.path();
        let events = self
            .control
            .block_on(async { tokio::time::timeout(TRUST_POLL, bridge::poll_events(dir)).await });
        let Some(prompt) = events
            .ok()
            .and_then(Result::ok)
            .and_then(|e| e.server_trust)
        else {
            return Ok(());
        };
        let trusted = local_address::from_url(&prompt.url)
            .with_context(|| format!("server at {} is not trusted", prompt.url));
        let answer = bridge::answer_server_trust(dir, prompt.id, trusted.is_ok());
        // An undelivered answer leaves the question pending for the next poll.
        let answered = self
            .control
            .block_on(async { tokio::time::timeout(TRUST_POLL, answer).await });
        // A question already withdrawn belonged to a session that has left.
        if matches!(answered, Ok(Ok(false))) {
            return Ok(());
        }
        trusted.map(drop)
    }

    pub fn socket_dir(&self) -> &Path {
        self.dir.path()
    }

    pub fn pack_cache(&self) -> &Path {
        &self.files.pack_cache
    }
}

/// Keeps one core alive across sessions and replaces it only once it stops answering.
pub struct CoreSlot {
    command: CoreCommand,
    core: Option<Core>,
}

impl CoreSlot {
    pub const fn new(command: CoreCommand) -> Self {
        Self {
            command,
            core: None,
        }
    }

    /// Returns a core whose next session joins `address`.
    pub fn select(&mut self, root: &Path, address: &str) -> Result<&Core> {
        // A core that died or hung between sessions is stopped here and replaced once.
        let live = self.core.take().filter(|core| core.select(address).is_ok());
        let core = match live {
            Some(core) => core,
            None => {
                let core = Core::launch(root, self.command)?;
                core.select(address)?;
                core
            }
        };
        Ok(self.core.insert(core))
    }

    /// Settles a joining core's trust question; an error means the server was refused.
    pub fn answer_trust(&mut self) -> Result<()> {
        self.core.as_mut().map_or(Ok(()), Core::answer_trust)
    }

    #[cfg(all(test, unix))]
    pub fn id(&self) -> Option<u32> {
        self.core.as_ref().map(|core| core.process.0.id())
    }

    #[cfg(all(test, unix))]
    pub fn core_mut(&mut self) -> &mut Core {
        self.core.as_mut().expect("a running core")
    }
}

#[cfg(all(test, unix))]
pub(crate) mod tests;

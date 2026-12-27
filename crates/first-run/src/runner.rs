//! Runs the bundled `assetc prepare` and publishes the finished carriers.

use std::{
    ffi::OsString,
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use anyhow::{Context, Result, anyhow, ensure};
use assets::carriers;
use diagnostics::session_log::SharedLog;
use serde::Deserialize;

use super::fs_retry;

mod process;
use process::CompilerChild;

const CANCEL_POLL: Duration = Duration::from_millis(100);

/// The user stopped setup; the compiler is killed and nothing is published.
#[derive(Debug)]
pub(super) struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("setup was cancelled")
    }
}

impl std::error::Error for Cancelled {}

/// What `assetc prepare --check` found stale.
#[derive(Debug, Deserialize)]
pub(super) struct Selection {
    pub stale: Vec<String>,
    pub needs_pack: bool,
    /// A retry opportunity during foreground setup, never a reason to block launch.
    #[serde(default)]
    pub needs_java_font: bool,
}

impl Selection {
    pub(super) fn is_current(&self) -> bool {
        self.stale.is_empty()
    }
}

/// One progress line from `assetc prepare --json`.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(tag = "event", rename_all = "snake_case")]
pub(super) enum Event {
    Plan {
        stale: Vec<String>,
    },
    Start {
        name: String,
        label: String,
    },
    Done {
        name: String,
    },
    Failed {
        name: String,
        label: String,
        required: bool,
        error: String,
    },
}

/// The bundled compiler, run against the kit's inputs with the pack below `workspace`.
pub(super) struct Compiler<'a> {
    pub kit: PathBuf,
    pub workspace: PathBuf,
    /// Receives both output streams; `None` discards them.
    pub log: Option<SharedLog>,
    /// Set to stop the running compiler and the run.
    pub cancel: &'a AtomicBool,
    /// On Unix, leads its own process group so cancellation reaches its descendants. Under the update
    /// helper it stays in the helper's group instead, so a rollback stops it too.
    #[cfg(unix)]
    pub own_group: bool,
    /// Runs at the lowest CPU and I/O priority, beside a game that must keep its frame rate.
    pub background: bool,
}

impl Compiler<'_> {
    fn prepare_args(&self, out: &Path) -> Vec<OsString> {
        vec![
            "prepare".into(),
            "--kit".into(),
            self.kit.clone().into(),
            "--workspace".into(),
            self.workspace.clone().into(),
            "--out".into(),
            out.into(),
        ]
    }

    /// The carriers in `out` that the kit's pins make stale.
    pub(super) fn check(&self, out: &Path) -> Result<Selection> {
        let mut args = self.prepare_args(out);
        args.push("--check".into());
        let mut selection = None;
        self.run(&args, |line| {
            if let Ok(found) = serde_json::from_str(line) {
                selection = Some(found);
            }
        })?;
        selection.context("the asset compiler reported no preparation plan")
    }

    /// Rebuilds the stale carriers in `out`, handing each progress event to `progress`.
    pub(super) fn prepare(
        &self,
        out: &Path,
        fetch_font: bool,
        progress: impl FnMut(&Event),
    ) -> Result<()> {
        let mut args = self.prepare_args(out);
        args.push("--json".into());
        if fetch_font {
            args.push("--accept-eula".into());
        }
        self.prepare_with(&args, progress)
    }

    /// A required carrier's failure surfaces as its label and error, which the dialog shows.
    fn prepare_with(&self, args: &[OsString], mut progress: impl FnMut(&Event)) -> Result<()> {
        let mut required_failure = None;
        let result = self.run(args, |line| {
            let Ok(event) = serde_json::from_str::<Event>(line) else {
                return;
            };
            if let Event::Failed {
                label,
                required: true,
                error,
                ..
            } = &event
            {
                required_failure.get_or_insert_with(|| anyhow!("{label}: {error}"));
            }
            progress(&event);
        });
        match (result, required_failure) {
            (Err(error), _) if error.is::<Cancelled>() => Err(error),
            (Err(_), Some(failure)) => Err(failure),
            (result, _) => result,
        }
    }

    /// Rebuilds the stale carriers in `out` on at most `jobs` workers as a tracked child, which
    /// every client exit path stops; both output streams go to `log`.
    pub(super) fn prepare_in_background(&self, out: &Path, jobs: usize, log: File) -> Result<()> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(Cancelled.into());
        }
        let mut command = self.command();
        command
            .args(self.prepare_args(out))
            .args(["--jobs".into(), jobs.to_string(), "--lifeline".into()])
            // Recipes that parallelise internally stay within the same bound.
            .env("RAYON_NUM_THREADS", jobs.to_string())
            .current_dir(&self.workspace)
            .stdin(Stdio::piped())
            .stdout(log.try_clone()?)
            .stderr(log);
        fs::create_dir_all(&self.workspace)?;
        let child = launcher_host::lifecycle::children::spawn(&mut command)
            .context("start the asset compiler")?;
        let status = loop {
            if self.cancel.load(Ordering::Relaxed) {
                child.stop(Duration::ZERO);
                return Err(Cancelled.into());
            }
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => std::thread::park_timeout(CANCEL_POLL),
                Err(error) => {
                    child.stop(Duration::ZERO);
                    return Err(error).context("wait for the asset compiler");
                }
            }
        };
        ensure!(status.success(), "the asset compiler exited with {status}");
        Ok(())
    }

    /// The compiler program; a background run starts at the lowest priority.
    fn command(&self) -> Command {
        let compiler = carriers::kit_compiler(&self.kit);
        if self.background {
            background_command(&compiler)
        } else {
            Command::new(compiler)
        }
    }

    fn log_writer(&self) -> Box<dyn Write + Send> {
        match &self.log {
            Some(log) => Box::new(log.clone()),
            None => Box::new(std::io::sink()),
        }
    }

    /// Runs the compiler, passing each stdout line to `line` and keeping both streams in the log;
    /// a failure carries the last stderr line.
    fn run(&self, args: &[OsString], line: impl FnMut(&str)) -> Result<()> {
        self.run_with_wait(args, line, Child::try_wait)
    }

    /// Runs with an explicit status poller; a polling error still stops and reaps the compiler.
    fn run_with_wait(
        &self,
        args: &[OsString],
        mut line: impl FnMut(&str),
        mut wait: impl FnMut(&mut Child) -> io::Result<Option<ExitStatus>>,
    ) -> Result<()> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(Cancelled.into());
        }
        let mut command = self.command();
        command.args(args);
        #[cfg(all(windows, not(debug_assertions)))]
        launcher_host::desktop::windows::hide_console(&mut command);
        #[cfg(unix)]
        if self.own_group {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        command
            .current_dir(&self.workspace)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        fs::create_dir_all(&self.workspace)?;
        let out_log = self.log_writer();
        let err_log = self.log_writer();
        let (mut child, received) = CompilerChild::spawn(&mut command, out_log, err_log)?;
        let result = loop {
            while let Ok(text) = received.try_recv() {
                line(&text);
            }
            match child.poll_with(&mut wait) {
                Ok(Some(status)) => break Ok(status),
                Err(error) => break Err(error),
                Ok(None) => {}
            }
            if self.cancel.load(Ordering::Relaxed) {
                break Err(Cancelled.into());
            }
            if let Ok(text) = received.recv_timeout(CANCEL_POLL) {
                line(&text);
            }
        };
        let (status, last_line) = child.finish(result)?;
        for text in received.try_iter() {
            line(&text);
        }
        if self.cancel.load(Ordering::Relaxed) {
            return Err(Cancelled.into());
        }
        if status.success() {
            return Ok(());
        }
        Err(match last_line {
            Some(line) => anyhow!("{line} ({status})"),
            None => anyhow!("the asset compiler exited with {status}"),
        })
    }
}

/// The system tool that runs a program under macOS's background policy.
#[cfg(target_os = "macos")]
const TASKPOLICY: &str = "/usr/sbin/taskpolicy";
/// The weakest Unix scheduling priority; Linux also derives the lowest I/O priority from it.
#[cfg(unix)]
const LOWEST_NICE: i32 = 19;

/// `compiler` at the lowest CPU and I/O priority; macOS's background policy also keeps it on
/// efficiency cores.
#[cfg(unix)]
fn background_command(compiler: &Path) -> Command {
    use std::os::unix::process::CommandExt;
    #[cfg(target_os = "macos")]
    let mut command = if Path::new(TASKPOLICY).is_file() {
        let mut command = Command::new(TASKPOLICY);
        command.arg("-b").arg(compiler);
        command
    } else {
        Command::new(compiler)
    };
    #[cfg(not(target_os = "macos"))]
    let mut command = Command::new(compiler);
    // SAFETY: the hook makes one setpriority system call, which is safe between fork and exec.
    unsafe {
        command.pre_exec(|| {
            rustix::process::setpriority_process(None, LOWEST_NICE).map_err(io::Error::from)
        });
    }
    command
}

/// Windows installs updates with its MSI, so no background run starts there.
#[cfg(not(unix))]
fn background_command(compiler: &Path) -> Command {
    Command::new(compiler)
}

/// Copies the published carriers into `staged` so carriers that are still current carry over.
pub(super) fn seed(prepared: &Path, staged: &Path) -> Result<()> {
    if prepared.is_dir() {
        copy_tree(prepared, staged)?;
    }
    Ok(())
}

/// Copies every file below `from` to the same relative path below `to`.
pub(super) fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to).with_context(|| format!("create {}", to.display()))?;
    for entry in fs::read_dir(from).with_context(|| format!("read {}", from.display()))? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), &target)
                .with_context(|| format!("copy {}", entry.path().display()))?;
        }
    }
    Ok(())
}

fn previous(final_dir: &Path) -> PathBuf {
    final_dir.with_extension("previous")
}

/// Swaps the fully built carrier directory into place. The earlier set is only moved aside, so an
/// interruption leaves either set recoverable by [`recover`].
pub(super) fn publish(staged: &Path, final_dir: &Path) -> Result<()> {
    if let Some(parent) = final_dir.parent() {
        fs::create_dir_all(parent)?;
    }
    let old = previous(final_dir);
    if old.exists() {
        fs_retry::remove_dir_all(&old).with_context(|| format!("remove {}", old.display()))?;
    }
    if final_dir.exists() {
        fs_retry::rename(final_dir, &old)
            .with_context(|| format!("move {} aside", final_dir.display()))?;
    }
    if let Err(error) = fs_retry::rename(staged, final_dir) {
        let _ = fs_retry::rename(&old, final_dir);
        return Err(error)
            .with_context(|| format!("move {} to {}", staged.display(), final_dir.display()));
    }
    let _ = fs::remove_dir_all(&old);
    Ok(())
}

/// Publishes completed preparation only while the run still has cancellation authority.
pub(super) fn publish_if_active(
    staged: &Path,
    final_dir: &Path,
    cancel: &AtomicBool,
) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        return Err(Cancelled.into());
    }
    publish(staged, final_dir)
}

/// Restores the earlier carrier set when a publish was interrupted between its two renames.
pub(super) fn recover(final_dir: &Path) {
    let old = previous(final_dir);
    if !final_dir.exists() && old.is_dir() {
        let _ = fs_retry::rename(&old, final_dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Dir;
    #[cfg(unix)]
    use diagnostics::session_log::{Family, Retention, SessionLog};

    /// The session log a shell compiler in `dir` writes.
    #[cfg(unix)]
    pub(super) fn compiler_log(dir: &Path) -> Family {
        Family::new(dir.join("logs"), "first-run", "log")
    }

    /// A compiler whose kit binary is `/bin/sh`, so tests drive it with `-c <script>`.
    #[cfg(unix)]
    pub(super) fn shell_compiler<'a>(dir: &Path, cancel: &'a AtomicBool) -> Compiler<'a> {
        let compiler = carriers::kit_compiler(dir);
        fs::create_dir_all(compiler.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink("/bin/sh", compiler).unwrap();
        Compiler {
            kit: dir.into(),
            workspace: dir.into(),
            log: Some(SharedLog::new(
                SessionLog::open(compiler_log(dir), Retention::DEFAULT, Vec::new()).unwrap(),
            )),
            cancel,
            own_group: true,
            background: false,
        }
    }

    #[cfg(unix)]
    /// Arguments for the test kit's shell compiler.
    pub(super) fn script(text: &str) -> Vec<OsString> {
        vec!["-c".into(), text.into()]
    }

    #[test]
    fn review_cancellation_after_the_last_step_prevents_publication() {
        let dir = Dir::new("late-cancel");
        let staged = dir.path().join("staged");
        let prepared = dir.path().join("prepared");
        fs::create_dir(&staged).unwrap();
        fs::write(staged.join("carrier"), b"new").unwrap();
        let result = publish_if_active(&staged, &prepared, &AtomicBool::new(true));
        assert!(result.is_err());
        assert!(!prepared.exists());
        assert!(staged.join("carrier").exists());
    }

    #[cfg(unix)]
    #[test]
    fn review_cancellation_stops_compiler_descendants() {
        let dir = Dir::new("cancel-descendants");
        let cancel = AtomicBool::new(false);
        let compiler = shell_compiler(dir.path(), &cancel);
        let args = script("sleep 30 & echo $! > descendant; wait");
        let pid = std::thread::scope(|scope| {
            let running = scope.spawn(|| compiler.run(&args, |_| {}));
            let path = dir.path().join("descendant");
            let mut descendant = None;
            let descendant = test_time::wait_until(Duration::from_secs(5), || {
                descendant = fs::read_to_string(&path)
                    .ok()
                    .and_then(|contents| {
                        contents
                            .ends_with('\n')
                            .then(|| contents.trim().parse::<i32>().ok())
                            .flatten()
                    })
                    .and_then(rustix::process::Pid::from_raw);
                descendant.is_some()
            })
            .then_some(descendant)
            .flatten();
            cancel.store(true, Ordering::Relaxed);
            assert!(running.join().unwrap().unwrap_err().is::<Cancelled>());
            descendant.expect("the compiler must publish a complete descendant PID")
        });
        let stopped = test_time::wait_until(Duration::from_secs(1), || {
            rustix::process::test_kill_process(pid).is_err()
        });
        if !stopped {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
        }
        assert!(stopped, "setup left its descendant running");
    }

    #[cfg(unix)]
    #[test]
    fn under_the_updater_the_compiler_stays_where_a_rollback_can_stop_it() {
        let cancel = AtomicBool::new(false);
        let ours = rustix::process::getpgrp()
            .as_raw_nonzero()
            .get()
            .to_string();
        for own_group in [true, false] {
            let dir = Dir::new("compiler-group");
            let mut compiler = shell_compiler(dir.path(), &cancel);
            compiler.own_group = own_group;
            let mut groups = Vec::new();
            compiler
                .run(&script("ps -o pgid= -p $$"), |line| {
                    groups.push(line.to_owned())
                })
                .unwrap();
            assert_eq!(groups.len(), 1);
            assert_eq!(groups[0] == ours, !own_group, "own group: {own_group}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_failing_compiler_reports_its_last_stderr_line() {
        let dir = Dir::new("compiler-stderr");
        let cancel = AtomicBool::new(false);
        let compiler = shell_compiler(dir.path(), &cancel);
        let args = script(
            "echo progress; echo 'warning: slow' >&2; echo 'missing texture atlas' >&2; echo >&2; exit 3",
        );
        let message = format!("{:#}", compiler.run(&args, |_| {}).unwrap_err());
        assert!(message.starts_with("missing texture atlas ("), "{message}");
        let log = fs::read_to_string(compiler_log(dir.path()).current()).unwrap();
        assert!(
            log.contains("progress") && log.contains("warning: slow"),
            "{log}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_required_carrier_failure_surfaces_its_label_and_error() {
        let dir = Dir::new("compiler-required");
        let cancel = AtomicBool::new(false);
        let compiler = shell_compiler(dir.path(), &cancel);
        let failed = r#"{"event":"failed","name":"hud","label":"Compiling HUD sprites","required":true,"error":"missing atlas"}"#;
        let optional = r#"{"event":"failed","name":"weather","label":"Compiling weather textures","required":false,"error":"no rain"}"#;
        let args = script(&format!(
            "echo '{optional}'; echo '{failed}'; echo boom >&2; exit 1"
        ));
        let mut seen = Vec::new();
        let error = compiler
            .prepare_with(&args, |event| seen.push(event.clone()))
            .unwrap_err();
        assert_eq!(format!("{error:#}"), "Compiling HUD sprites: missing atlas");
        assert_eq!(seen.len(), 2);
    }

    #[test]
    fn progress_lines_decode_into_events() {
        let start: Event = serde_json::from_str(
            r#"{"event":"start","name":"world","label":"Compiling world assets"}"#,
        )
        .unwrap();
        assert_eq!(
            start,
            Event::Start {
                name: "world".into(),
                label: "Compiling world assets".into()
            }
        );
        let check: Selection =
            serde_json::from_str(r#"{"current":false,"stale":["font"],"needs_pack":false}"#)
                .unwrap();
        assert!(!check.is_current() && !check.needs_pack && !check.needs_java_font);
        let fallback: Selection =
            serde_json::from_str(r#"{"stale":[],"needs_pack":false,"needs_java_font":true}"#)
                .unwrap();
        assert!(fallback.is_current() && fallback.needs_java_font);
    }

    #[test]
    fn an_interrupted_publish_recovers_the_earlier_set() {
        let dir = Dir::new("recover");
        let final_dir = dir.path().join("compiled");
        // Crash after the old set moved aside but before the new one landed.
        fs::create_dir_all(previous(&final_dir)).unwrap();
        fs::write(previous(&final_dir).join("old"), b"1").unwrap();
        recover(&final_dir);
        assert!(final_dir.join("old").is_file() && !previous(&final_dir).exists());
        // With the final set present, a leftover aside copy is ignored.
        fs::create_dir_all(previous(&final_dir)).unwrap();
        recover(&final_dir);
        assert!(final_dir.join("old").is_file());
    }

    #[test]
    fn publish_replaces_an_earlier_directory() {
        let dir = Dir::new("publish");
        let (staged, final_dir) = (dir.path().join("staged"), dir.path().join("out/final"));
        fs::create_dir_all(&staged).unwrap();
        fs::write(staged.join("new"), b"1").unwrap();
        fs::create_dir_all(&final_dir).unwrap();
        fs::write(final_dir.join("old"), b"1").unwrap();
        publish(&staged, &final_dir).unwrap();
        assert!(final_dir.join("new").is_file() && !final_dir.join("old").exists());
        assert!(!previous(&final_dir).exists());
    }

    #[test]
    fn a_failed_publish_restores_the_earlier_directory() {
        let dir = Dir::new("publish-rollback");
        let staged = dir.path().join("missing-staged");
        let final_dir = dir.path().join("compiled");
        fs::create_dir(&final_dir).unwrap();
        fs::write(final_dir.join("carrier"), b"old assets").unwrap();
        assert!(publish(&staged, &final_dir).is_err());
        assert_eq!(fs::read(final_dir.join("carrier")).unwrap(), b"old assets");
        assert!(!previous(&final_dir).exists());
    }
}

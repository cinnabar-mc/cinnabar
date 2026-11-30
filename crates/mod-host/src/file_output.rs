//! The background lane for mods' output: folders they create under the player's home folder
//! and the files they write in them, without following links or touching other folders.

use std::{
    collections::VecDeque,
    io::{self, Write},
    path::{Component, Path, PathBuf},
    sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock},
    thread,
};

use crate::{
    local_files::OutputDirectory,
    runtime::cinnabar::extension::files::{FolderState, FolderStatus, WriteMode},
};

/// Marks a folder a mod created, which a mod may reopen. Guests cannot name hidden files.
const MARKER: &str = ".cinnabar-mod-folder";
const MARKER_TEXT: &str =
    "A Cinnabar mod created this folder. Mods can write here while this file exists.\n";

/// A validated relative path of visible, portable names.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct OutputPath(PathBuf);

impl OutputPath {
    /// Accepts `/`-separated names every supported system can store as written: no hidden,
    /// empty, parent, reserved or over-long names.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        (text.len() <= mod_api::files::MAX_PATH_BYTES && text.split('/').all(portable))
            .then(|| Self(text.split('/').collect()))
    }
}

/// Whether `name` is one visible file name that Windows, macOS and Linux all accept.
fn portable(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    let numbered = |prefix: &str| {
        stem.split_at_checked(3).is_some_and(|(name, number)| {
            let mut digits = number.chars();
            name.eq_ignore_ascii_case(prefix)
                && matches!(digits.next(), Some('1'..='9' | '¹' | '²' | '³'))
                && digits.next().is_none()
        })
    };
    let reserved = ["con", "prn", "aux", "nul"]
        .iter()
        .any(|device| stem.eq_ignore_ascii_case(device))
        || numbered("com")
        || numbered("lpt");
    !name.is_empty()
        && name != "~"
        && !name.starts_with(['.', ' '])
        && !name.ends_with(['.', ' '])
        && !reserved
        && !name
            .chars()
            .any(|c| c.is_control() || r#"<>:"/\|?*"#.contains(c))
        && Path::new(name)
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

/// One open folder, shared by the guest's status reads and the lane.
#[derive(Debug)]
pub(crate) struct Folder {
    path: OutputPath,
    progress: Mutex<Progress>,
}

#[derive(Debug)]
struct Progress {
    /// The outcome of the last open or write the lane ran; `Opening` before the first.
    state: FolderState,
    /// Whether the folder was ever ready.
    opened: bool,
    /// Queued requests to open the folder again. They change nothing until the lane reaches
    /// them, so earlier writes keep their order.
    opens: usize,
    pending_bytes: u64,
    written_bytes: u64,
}

impl Folder {
    pub(crate) fn new(path: OutputPath) -> Self {
        Self {
            path,
            progress: Mutex::new(Progress {
                state: FolderState::Opening,
                opened: false,
                opens: 0,
                pending_bytes: 0,
                written_bytes: 0,
            }),
        }
    }

    pub(crate) fn path(&self) -> &OutputPath {
        &self.path
    }

    /// The last outcome, or `Opening` while a queued request may change it.
    pub(crate) fn status(&self) -> FolderStatus {
        let progress = self.lock();
        FolderStatus {
            state: if progress.opens > 0 {
                FolderState::Opening
            } else {
                progress.state.clone()
            },
            pending_bytes: progress.pending_bytes,
            written_bytes: progress.written_bytes,
        }
    }

    /// Whether the folder never opened and nothing is trying to open it.
    pub(crate) fn unusable(&self) -> bool {
        let progress = self.lock();
        !progress.opened && progress.opens == 0 && matches!(progress.state, FolderState::Failed(_))
    }

    fn lock(&self) -> MutexGuard<'_, Progress> {
        self.progress
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }
}

/// One committed request, run in commit order.
#[derive(Debug, Clone)]
pub(crate) enum FileJob {
    Open(Arc<Folder>),
    Write {
        folder: Arc<Folder>,
        file: OutputPath,
        mode: WriteMode,
        data: Vec<u8>,
    },
}

impl FileJob {
    /// Bytes the job writes.
    pub(crate) fn bytes(&self) -> usize {
        match self {
            Self::Open(_) => 0,
            Self::Write { data, .. } => data.len(),
        }
    }

    /// Fails the job's folder when no lane can run it.
    pub(crate) fn refuse(&self, reason: &str) {
        let (Self::Open(folder) | Self::Write { folder, .. }) = self;
        folder.lock().state = FolderState::Failed(reason.into());
    }
}

/// Queued requests and their bytes, which bound what a mod may add.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Backlog {
    pub requests: usize,
    pub bytes: usize,
}

/// One instance's backlog, shared with the lane and suspended callbacks.
pub(crate) type SharedBacklog = Arc<Mutex<Backlog>>;

/// Locks a backlog, whose counters stay valid after any panic.
pub(crate) fn lock_backlog(backlog: &Mutex<Backlog>) -> MutexGuard<'_, Backlog> {
    backlog.lock().unwrap_or_else(|error| error.into_inner())
}

/// A job with the home folder and backlog of the instance that asked for it.
struct Request {
    home: PathBuf,
    backlog: SharedBacklog,
    job: FileJob,
}

/// Runs every mod's file jobs in order on one background thread. Sharing it keeps a reloaded
/// mod's writes behind those of the instance it replaced, which outlive that instance.
pub(crate) struct FileLane {
    queue: Mutex<VecDeque<Request>>,
    wake: Condvar,
}

impl FileLane {
    /// The client's lane, started for the first request; none when its thread cannot start.
    pub(crate) fn shared() -> Option<&'static Self> {
        static LANE: FileLane = FileLane {
            queue: Mutex::new(VecDeque::new()),
            wake: Condvar::new(),
        };
        static STARTED: OnceLock<bool> = OnceLock::new();
        let started = STARTED.get_or_init(|| {
            thread::Builder::new()
                .name("cinnabar-mod-files".into())
                .spawn(|| LANE.work())
                .is_ok()
        });
        started.then_some(&LANE)
    }

    /// Queues one job for folders under `home` without waiting for the disk, counting it in
    /// `backlog` until it has run.
    pub(crate) fn submit(&self, home: PathBuf, backlog: SharedBacklog, job: FileJob) {
        match &job {
            FileJob::Open(folder) => folder.lock().opens += 1,
            FileJob::Write { folder, data, .. } => {
                folder.lock().pending_bytes += data.len() as u64;
            }
        }
        let mut counted = lock_backlog(&backlog);
        counted.requests += 1;
        counted.bytes += job.bytes();
        drop(counted);
        self.lock().push_back(Request { home, backlog, job });
        self.wake.notify_one();
    }

    /// Runs requests in order for as long as the client lives.
    fn work(&self) {
        loop {
            let mut queue = self.lock();
            let Request { home, backlog, job } = loop {
                if let Some(request) = queue.pop_front() {
                    break request;
                }
                queue = self
                    .wake
                    .wait(queue)
                    .unwrap_or_else(|error| error.into_inner());
            };
            drop(queue);
            let bytes = job.bytes();
            run(&home, job);
            let mut counted = lock_backlog(&backlog);
            counted.requests -= 1;
            counted.bytes -= bytes;
        }
    }

    fn lock(&self) -> MutexGuard<'_, VecDeque<Request>> {
        self.queue.lock().unwrap_or_else(|error| error.into_inner())
    }
}

/// Runs one job and publishes its outcome. A failed folder drops its writes until reopened.
fn run(home: &Path, job: FileJob) {
    match job {
        FileJob::Open(folder) => {
            let opened = open_folder(home, &folder.path, true);
            let mut progress = folder.lock();
            progress.opens -= 1;
            progress.opened |= opened.is_ok();
            progress.state = match opened {
                Ok(_) => FolderState::Ready,
                Err(error) => FolderState::Failed(error.to_string()),
            };
        }
        FileJob::Write {
            folder,
            file,
            mode,
            data,
        } => {
            let ready = matches!(folder.lock().state, FolderState::Ready);
            let written = ready.then(|| {
                open_folder(home, &folder.path, false)
                    .and_then(|directory| write_file(directory, &file, mode, &data))
            });
            let mut progress = folder.lock();
            progress.pending_bytes -= data.len() as u64;
            match written {
                Some(Ok(written)) => progress.written_bytes += written,
                Some(Err(error)) => progress.state = FolderState::Failed(error.to_string()),
                None => {}
            }
        }
    }
}

/// Opens `folder` under `home` if a mod created it before. With `create`, a missing folder is
/// created and marked as a mod's.
fn open_folder(home: &Path, folder: &OutputPath, create: bool) -> io::Result<OutputDirectory> {
    let home = OutputDirectory::open(home)?;
    let marker = MARKER.as_ref();
    let (directory, created) = if create {
        home.enter_or_fill(&folder.0, |directory| {
            directory
                .create_whole(marker, |file| file.write_all(MARKER_TEXT.as_bytes()))
                .map(drop)
        })?
    } else {
        home.enter_all(&folder.0, false)?
    };
    if !created && !directory.has_file(marker) {
        return Err(io::Error::other(
            "the folder already exists and no mod created it",
        ));
    }
    Ok(directory)
}

/// Writes one regular file below `folder`. Returns the bytes written, which is none when
/// `create` keeps an existing file.
fn write_file(
    folder: OutputDirectory,
    file: &OutputPath,
    mode: WriteMode,
    data: &[u8],
) -> io::Result<u64> {
    let parent = file.0.parent().unwrap_or(Path::new(""));
    let (directory, _) = folder.enter_all(parent, true)?;
    let name = file
        .0
        .file_name()
        .ok_or_else(|| io::Error::other("the file has no name"))?;
    let written = match mode {
        WriteMode::Create => directory.create_whole(name, |file| file.write_all(data))?,
        WriteMode::Append => directory.append(name)?.write_all(data).map(|()| true)?,
    };
    Ok(if written { data.len() as u64 } else { 0 })
}

#[cfg(test)]
mod tests;

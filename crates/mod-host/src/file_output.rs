//! The background lane for mods' output: folders they create under the player's home folder
//! and the files they write in them, without following links or touching other folders.

use std::{
    io::{self, Write},
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, OnceLock, mpsc},
    thread,
};

use mod_api::files::MIN_FREE_DISK_BYTES;

use crate::{
    local_files::OutputDirectory,
    runtime::cinnabar::extension::files::{FolderState, FolderStatus, WriteMode},
};

/// Marks a folder a mod created, which a mod may reopen. Guests cannot name hidden files.
const MARKER: &str = ".cinnabar-mod-folder";
const MARKER_TEXT: &str =
    "A Cinnabar mod created this folder. Mods can write here while this file exists.\n";

/// Top-level home folders, in upper case, that the system starts programs from: macOS launch
/// agents, Windows startup items, and the `bin` that shells search for commands once it exists.
const SYSTEM_FOLDERS: [&str; 3] = ["LIBRARY", "APPDATA", "BIN"];
/// Folders, in upper case, that PowerShell runs profiles from, wherever the documents folder is.
const SHELL_FOLDERS: [&str; 2] = ["POWERSHELL", "WINDOWSPOWERSHELL"];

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

    /// [`Self::parse`] for a folder in the player's home, outside [`SYSTEM_FOLDERS`]: one that
    /// does not exist yet would otherwise be the mod's to fill.
    pub(crate) fn parse_folder(text: &str) -> Option<Self> {
        let top = text.split('/').next().unwrap_or_default();
        Self::parse(text).filter(|_| !listed(top, &SYSTEM_FOLDERS))
    }
}

/// Whether `name` is one of the upper-case `names` in any case.
fn listed(name: &str, names: &[&str]) -> bool {
    names.contains(&name.to_uppercase().as_str())
}

/// Whether `name` is one visible file name that Windows, macOS and Linux all accept.
pub(crate) fn portable(name: &str) -> bool {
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
        // Windows short names such as `POWERS~1` stand for another folder.
        && !name.contains('~')
        && !name.starts_with(['.', ' '])
        && !name.ends_with(['.', ' '])
        && !reserved
        && !listed(name, &SHELL_FOLDERS)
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

    fn folder(&self) -> &Folder {
        let (Self::Open(folder) | Self::Write { folder, .. }) = self;
        folder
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
    home: Option<PathBuf>,
    backlog: SharedBacklog,
    job: FileJob,
}

impl Request {
    /// Counts `job` as waiting until [`Self::finish`].
    fn new(home: Option<PathBuf>, backlog: SharedBacklog, job: FileJob) -> Self {
        let mut progress = job.folder().lock();
        match &job {
            FileJob::Open(_) => progress.opens += 1,
            FileJob::Write { data, .. } => progress.pending_bytes += data.len() as u64,
        }
        drop(progress);
        let mut counted = lock_backlog(&backlog);
        counted.requests += 1;
        counted.bytes += job.bytes();
        drop(counted);
        Self { home, backlog, job }
    }

    /// Publishes the outcome of `execute`, which counts the bytes it writes, and stops counting
    /// the job. A failed folder drops its writes until it is opened again.
    fn finish(self, execute: impl FnOnce(&Path, &FileJob, &mut u64) -> io::Result<()>) {
        let Self { home, backlog, job } = self;
        let opens = matches!(job, FileJob::Open(_));
        let ready = opens || matches!(job.folder().lock().state, FolderState::Ready);
        let mut written = 0;
        let outcome = ready.then(|| match &home {
            Some(home) => execute(home, &job, &mut written),
            None => Err(unavailable()),
        });
        let mut progress = job.folder().lock();
        if opens {
            progress.opens -= 1;
        } else {
            progress.pending_bytes -= job.bytes() as u64;
        }
        progress.written_bytes += written;
        match outcome {
            Some(Ok(())) => {
                progress.state = FolderState::Ready;
                progress.opened = true;
            }
            Some(Err(error)) => progress.state = FolderState::Failed(error.to_string()),
            None => {}
        }
        drop(progress);
        let mut counted = lock_backlog(&backlog);
        counted.requests -= 1;
        counted.bytes -= job.bytes();
    }
}

/// The error where no thread or home folder can serve a request.
fn unavailable() -> io::Error {
    io::Error::other("the client cannot write files here")
}

/// Runs file jobs in order on one background thread, which starts with the first job. Clones
/// share it; once all are gone it finishes the queued jobs and ends. Every mod uses the
/// client's one lane, so a reloaded mod's writes stay behind those of the instance it replaced.
#[derive(Clone, Default)]
pub struct FileLane(Arc<OnceLock<Option<mpsc::Sender<Request>>>>);

impl FileLane {
    /// Queues one job for folders under `home` without waiting for the disk, counting it in
    /// `backlog` until it has run.
    pub(crate) fn submit(&self, home: Option<PathBuf>, backlog: SharedBacklog, job: FileJob) {
        let request = Request::new(home, backlog, job);
        let unsent = match self.0.get_or_init(start_worker) {
            Some(sender) => sender.send(request).err().map(|error| error.0),
            None => Some(request),
        };
        if let Some(request) = unsent {
            request.finish(|_, _, _| Err(unavailable()));
        }
    }

    /// Whether both handles queue on the same thread.
    #[cfg(test)]
    pub(crate) fn shares_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Starts a lane's thread; none when the system refuses one.
fn start_worker() -> Option<mpsc::Sender<Request>> {
    let (sender, requests) = mpsc::channel::<Request>();
    thread::Builder::new()
        .name("cinnabar-mod-files".into())
        .spawn(move || {
            for request in requests {
                request
                    .finish(|home, job, written| execute(home, job, MIN_FREE_DISK_BYTES, written));
            }
        })
        .ok()
        .map(|_| sender)
}

/// Runs one job, leaving at least `min_free` bytes on the disk it writes to. Adds the bytes of
/// file data that reach the disk to `written`, even when the job then fails.
fn execute(home: &Path, job: &FileJob, min_free: u64, written: &mut u64) -> io::Result<()> {
    match job {
        FileJob::Open(folder) => open_folder(home, &folder.path, Some(min_free)).map(drop),
        FileJob::Write {
            folder,
            file,
            mode,
            data,
        } => {
            let folder = open_folder(home, &folder.path, None)?;
            require_space(&folder, data.len() as u64, min_free)?;
            write_file(folder, file, *mode, data, written)
        }
    }
}

/// Fails unless writing `bytes` in `directory` leaves `min_free` bytes on its disk.
fn require_space(directory: &OutputDirectory, bytes: u64, min_free: u64) -> io::Result<()> {
    if directory.available_bytes()? < min_free.saturating_add(bytes) {
        return Err(io::Error::other("the disk is almost full"));
    }
    Ok(())
}

/// Opens `folder` under `home` if a mod created it before. With `create`, a missing folder is
/// created and marked as a mod's, if that leaves the given free bytes on its disk.
fn open_folder(
    home: &Path,
    folder: &OutputPath,
    create: Option<u64>,
) -> io::Result<OutputDirectory> {
    let home = OutputDirectory::open(home)?;
    let marker = MARKER.as_ref();
    let (directory, created) = if let Some(min_free) = create {
        home.enter_or_fill(&folder.0, |directory| {
            require_space(directory, MARKER_TEXT.len() as u64, min_free)?;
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

/// Writes one regular file below `folder`, adding what it writes to `written`: nothing when
/// `create` keeps an existing file, and the part before a failure when `append` fails.
fn write_file(
    folder: OutputDirectory,
    file: &OutputPath,
    mode: WriteMode,
    data: &[u8],
    written: &mut u64,
) -> io::Result<()> {
    let parent = file.0.parent().unwrap_or(Path::new(""));
    let (directory, _) = folder.enter_all(parent, true)?;
    let name = file
        .0
        .file_name()
        .ok_or_else(|| io::Error::other("the file has no name"))?;
    match mode {
        WriteMode::Create => {
            if directory.create_whole(name, |file| file.write_all(data))? {
                *written += data.len() as u64;
            }
            Ok(())
        }
        WriteMode::Append => {
            let file = directory.append(name)?;
            Counted { file, written }.write_all(data)
        }
    }
}

/// Counts the bytes that reach `file`, including those before a failure.
struct Counted<'a, F> {
    file: F,
    written: &'a mut u64,
}

impl<F: Write> Write for Counted<'_, F> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let count = self.file.write(data)?;
        *self.written += count as u64;
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

#[cfg(test)]
mod tests;

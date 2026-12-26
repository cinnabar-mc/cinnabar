//! `files`: the folders a mod opened and the writes it stages during a callback. Committed
//! requests run in order on the client's background file lane.

use super::{
    State,
    cinnabar::extension::files::{FolderStatus, Host, WriteMode},
};
use crate::file_output::{
    Backlog, FileJob, FileLane, Folder, OutputPath, SharedBacklog, lock_backlog,
};
use anyhow::{Result, bail};
use mod_api::files::{
    MAX_FILE_CALLS, MAX_FILE_WRITE_BYTES, MAX_OPEN_FOLDERS, MAX_PATH_BYTES, MAX_PENDING_FILE_BYTES,
    MAX_PENDING_FILE_REQUESTS,
};
use std::{path::PathBuf, sync::Arc};

const _: () = assert!(
    MAX_FILE_WRITE_BYTES + 2 * MAX_PATH_BYTES + 1024 <= crate::execution::HOSTCALL_BYTES,
    "a full write must fit in one call to the host"
);

const BUSY: &str = "too much is waiting for the disk";

/// One instance's named and open folders, with this callback's staged requests.
#[derive(Default)]
pub(super) struct FilesState {
    /// The folder the player named in the latest chat line this mod handled.
    named: Option<OutputPath>,
    open: Vec<Arc<Folder>>,
    /// Folders this callback opens for the first time.
    opening: Vec<Arc<Folder>>,
    staged: Vec<FileJob>,
    calls: usize,
    /// What the lane still has to do for this instance.
    backlog: SharedBacklog,
    lane: FileLane,
    /// Replaces the player's home folder in tests.
    #[cfg(test)]
    home: Option<PathBuf>,
}

impl FilesState {
    /// Freezes what a suspended callback may read and starts without staged requests.
    pub(super) fn transaction(&self) -> Self {
        Self {
            named: self.named.clone(),
            open: self.open.clone(),
            opening: Vec::new(),
            staged: Vec::new(),
            calls: 0,
            backlog: Arc::clone(&self.backlog),
            lane: self.lane.clone(),
            #[cfg(test)]
            home: None,
        }
    }

    /// Forgets the instance's folders and staged requests. Queued ones still run.
    pub(super) fn revoke(&mut self) {
        *self = Self {
            lane: self.lane.clone(),
            ..Default::default()
        };
    }

    /// Takes a completed callback's requests, keeping the folder named since.
    pub(super) fn accept(&mut self, transaction: Self) {
        self.opening = transaction.opening;
        self.staged = transaction.staged;
    }

    /// Drops a failed callback's requests.
    pub(super) fn begin(&mut self) {
        self.opening.clear();
        self.staged.clear();
        self.calls = 0;
    }

    /// Hands the callback's requests to the lane.
    pub(super) fn commit(&mut self) {
        if self.open.len() + self.opening.len() > MAX_OPEN_FOLDERS {
            self.release_unusable();
        }
        self.open.append(&mut self.opening);
        if self.staged.is_empty() {
            return;
        }
        let home = self.home();
        for job in self.staged.drain(..) {
            self.lane
                .submit(home.clone(), Arc::clone(&self.backlog), job);
        }
    }

    fn home(&self) -> Option<PathBuf> {
        #[cfg(test)]
        if let Some(home) = &self.home {
            return Some(home.clone());
        }
        std::env::home_dir()
    }

    /// Lets this mod open the folder `line` names. Only a slash command in `commands` names
    /// one, and its whole argument is the folder. Any other line withdraws the last one.
    pub(super) fn name_folder(&mut self, line: &str, commands: &[String]) {
        self.named = line
            .strip_prefix('/')
            .and_then(|line| line.split_once(char::is_whitespace))
            .filter(|(name, _)| {
                commands
                    .iter()
                    .any(|command| command.eq_ignore_ascii_case(name))
            })
            .and_then(|(_, folder)| folder_path(folder.trim()));
    }

    /// Frees the slots of folders that could not be opened, unless a retry is still staged.
    /// Until a slot is needed they stay, so the mod can read why they failed.
    fn release_unusable(&mut self) {
        let staged = &self.staged;
        self.open.retain(|folder| {
            !folder.unusable()
                || staged.iter().any(
                    |job| matches!(job, FileJob::Open(retried) if Arc::ptr_eq(retried, folder)),
                )
        });
    }

    /// A folder opened before or by this callback.
    fn find(&self, path: &OutputPath) -> Option<Arc<Folder>> {
        self.open
            .iter()
            .chain(&self.opening)
            .find(|folder| folder.path() == path)
            .cloned()
    }

    /// Whether every folder slot is taken.
    fn full(&self) -> bool {
        self.open.len() + self.opening.len() >= MAX_OPEN_FOLDERS
    }

    /// Whether `bytes` more in one more request fit beside everything still waiting.
    fn fits(&self, bytes: usize) -> bool {
        let Backlog {
            requests,
            bytes: queued,
        } = *lock_backlog(&self.backlog);
        let staged: usize = self.staged.iter().map(FileJob::bytes).sum();
        requests + self.staged.len() < MAX_PENDING_FILE_REQUESTS
            && bytes <= MAX_PENDING_FILE_BYTES.saturating_sub(queued + staged)
    }
}

impl super::Instance {
    /// The lane this instance's requests run on.
    pub(crate) fn file_lane(&self) -> &FileLane {
        &self.store.data().files.lane
    }

    /// Runs later requests on `lane`.
    pub(crate) fn set_file_lane(&mut self, lane: FileLane) {
        self.store.data_mut().files.lane = lane;
    }

    /// Whether the player's latest line lets this component open `folder`.
    #[cfg(test)]
    pub(crate) fn names_folder(&self, folder: &str) -> bool {
        folder_path(folder).is_some_and(|path| self.store.data().files.named == Some(path))
    }
}

/// Parses a folder relative to the home folder, with or without the leading `~/`.
fn folder_path(text: &str) -> Option<OutputPath> {
    OutputPath::parse_folder(
        text.strip_prefix("~/")
            .unwrap_or(text)
            .trim_end_matches('/'),
    )
}

impl State {
    /// Spends one `files` call and checks authority.
    fn charge_files(&mut self) -> Result<Result<(), String>> {
        self.files.calls += 1;
        if self.files.calls > MAX_FILE_CALLS {
            bail!("file call budget exhausted");
        }
        Ok(if self.grants.files.is_empty() {
            Err("files capability denied".into())
        } else {
            Ok(())
        })
    }

    /// Resolves a folder this instance opened.
    fn open_folder_named(&self, folder: &str) -> Result<Arc<Folder>, String> {
        folder_path(folder)
            .and_then(|path| self.files.find(&path))
            .ok_or_else(|| "the folder is not open".into())
    }
}

impl Host for State {
    fn open_folder(&mut self, folder: String) -> Result<Result<(), String>> {
        if let Err(error) = self.charge_files()? {
            return Ok(Err(error));
        }
        let Some(path) = folder_path(&folder) else {
            return Ok(Err("invalid folder path".into()));
        };
        if self.files.named.as_ref() != Some(&path) {
            return Ok(Err("the player has not named this folder".into()));
        }
        if !self.files.fits(0) {
            return Ok(Err(BUSY.into()));
        }
        let opened = match self.files.find(&path) {
            Some(folder) => folder,
            None => {
                if self.files.full() {
                    self.files.release_unusable();
                }
                if self.files.full() {
                    return Ok(Err("too many open folders".into()));
                }
                let folder = Arc::new(Folder::new(path));
                self.files.opening.push(Arc::clone(&folder));
                folder
            }
        };
        self.files.staged.push(FileJob::Open(opened));
        Ok(Ok(()))
    }

    fn read_folder(&mut self, folder: String) -> Result<Result<FolderStatus, String>> {
        if let Err(error) = self.charge_files()? {
            return Ok(Err(error));
        }
        Ok(self
            .open_folder_named(&folder)
            .map(|folder| folder.status()))
    }

    fn write(
        &mut self,
        folder: String,
        file: String,
        mode: WriteMode,
        data: Vec<u8>,
    ) -> Result<Result<(), String>> {
        if let Err(error) = self.charge_files()? {
            return Ok(Err(error));
        }
        let folder = match self.open_folder_named(&folder) {
            Ok(folder) => folder,
            Err(error) => return Ok(Err(error)),
        };
        let Some(file) = OutputPath::parse(&file) else {
            return Ok(Err("invalid file path".into()));
        };
        if data.len() > MAX_FILE_WRITE_BYTES {
            return Ok(Err("the write is too large".into()));
        }
        if !self.files.fits(data.len()) {
            return Ok(Err(BUSY.into()));
        }
        self.files.staged.push(FileJob::Write {
            folder,
            file,
            mode,
            data,
        });
        Ok(Ok(()))
    }
}

#[cfg(test)]
#[path = "files_host_tests.rs"]
mod tests;

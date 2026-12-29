//! Ordered private document requests. Only the settings worker touches disk.

use super::{
    Instance, State,
    cinnabar::extension::storage::{Completion, Host},
};
use crate::settings::SettingsWriter;
use anyhow::{Result, ensure};
use mod_api::storage::*;
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, OnceLock},
};

const _: () = assert!(
    MAX_DOCUMENT_BYTES + MAX_DOCUMENT_NAME_BYTES + 1024 <= crate::execution::HOSTCALL_BYTES
);
const _: () = assert!(MAX_DOCUMENT_NAME_BYTES <= u8::MAX as usize);

type Reply = Arc<OnceLock<Result<Completion, String>>>;

enum Request {
    List,
    Read(String),
    Write(String, Vec<u8>),
    Remove(String),
}

/// A committed request retains only its originating guest's reply slot.
pub(crate) struct Job {
    request: Request,
    reply: Reply,
}

impl Job {
    /// Publish replies only after all changes in the ordered batch reach disk.
    pub(crate) fn run(jobs: Vec<Self>, documents: &Path) {
        Self::run_with(jobs, documents, |rows| save(documents, rows));
    }

    /// Separates publication so tests can observe and refuse each saved state.
    fn run_with(
        jobs: Vec<Self>,
        documents: &Path,
        save: impl FnMut(&Rows<'_>) -> std::io::Result<()>,
    ) {
        let mut results = Vec::with_capacity(jobs.len());
        if let Err(error) = execute(documents, &jobs, &mut results, save) {
            // Reads after an unpersisted write must never expose its tentative bytes.
            results.resize_with(jobs.len(), || Err(error.to_string()));
        }
        for (job, result) in jobs.into_iter().zip(results) {
            let _ = job.reply.set(result);
        }
    }

    /// A previous guest may still occupy the worker's queue after reload.
    pub(crate) fn refuse(self) {
        let _ = self.reply.set(Err("storage busy".into()));
    }
}

#[derive(Default)]
pub(super) struct Storage {
    calls: usize,
    last_id: u32,
    staged: Vec<(u32, Request)>,
    consumed: Vec<u32>,
    replies: BTreeMap<u32, Reply>,
    committed: Vec<Job>,
}

impl Storage {
    /// Shares the completion without copying document bytes into every frame.
    pub(super) fn transaction(&self) -> Self {
        Self {
            last_id: self.last_id,
            replies: self.replies.clone(),
            ..Default::default()
        }
    }

    /// Keep native ownership of any committed job while accepting a frame's changes.
    pub(super) fn accept(&mut self, frame: Self) {
        self.last_id = frame.last_id;
        self.staged = frame.staged;
        self.consumed = frame.consumed;
    }

    /// End the guest's access to its requests. Jobs committed by its successful callbacks still
    /// go to the worker, even when a later callback stops the guest before submission.
    pub(super) fn revoke(&mut self) {
        *self = Self {
            committed: std::mem::take(&mut self.committed),
            ..Default::default()
        };
    }

    /// Roll back an unfinished callback without consuming its result.
    pub(super) fn begin(&mut self) {
        self.calls = 0;
        self.staged.clear();
        self.consumed.clear();
    }

    /// Apply polling and submission together after post-return.
    pub(super) fn commit(&mut self) {
        for id in self.consumed.drain(..) {
            self.replies.remove(&id);
        }
        for (id, request) in self.staged.drain(..) {
            let reply = Reply::default();
            self.replies.insert(id, reply.clone());
            self.committed.push(Job { request, reply });
        }
    }
}

impl Instance {
    /// Prepared guests wait for activation before submitting even their init requests.
    pub(crate) fn queue_storage(&mut self, writer: &SettingsWriter) {
        let jobs = &mut self.store.data_mut().storage.committed;
        if !jobs.is_empty() {
            writer.submit_storage(std::mem::take(jobs));
        }
    }
}

impl State {
    /// Charge even malformed or denied imports.
    fn storage_call(&mut self) -> Result<Result<(), String>> {
        self.storage.calls += 1;
        ensure!(
            self.storage.calls <= MAX_STORAGE_CALLS,
            "storage call limit"
        );
        Ok(if self.grants.settings {
            Ok(())
        } else {
            Err("settings capability denied".into())
        })
    }

    /// Reserve an ID and a reply slot until a successful poll.
    fn request_storage(&mut self, request: Request) -> Result<Result<u32, String>> {
        if let Err(error) = self.storage_call()? {
            return Ok(Err(error));
        }
        let state = &mut self.storage;
        if state.replies.len() - state.consumed.len() + state.staged.len() >= MAX_STORAGE_REQUESTS {
            return Ok(Err("storage request limit".into()));
        }
        if let Request::Write(_, bytes) = &request
            && bytes.len() > MAX_DOCUMENT_BYTES
        {
            return Ok(Err("document too large".into()));
        }
        let mut request = request;
        if let Request::Read(name) | Request::Write(name, _) | Request::Remove(name) = &mut request
        {
            if !valid(name) {
                return Ok(Err("invalid document name".into()));
            }
            name.make_ascii_lowercase();
        }
        let Some(id) = state.last_id.checked_add(1) else {
            return Ok(Err("storage request IDs exhausted".into()));
        };
        state.last_id = id;
        state.staged.push((id, request));
        Ok(Ok(id))
    }
}

impl Host for State {
    fn list(&mut self) -> Result<Result<u32, String>> {
        self.request_storage(Request::List)
    }
    fn read(&mut self, name: String) -> Result<Result<u32, String>> {
        self.request_storage(Request::Read(name))
    }
    fn write(&mut self, name: String, data: Vec<u8>) -> Result<Result<u32, String>> {
        self.request_storage(Request::Write(name, data))
    }
    fn remove(&mut self, name: String) -> Result<Result<u32, String>> {
        self.request_storage(Request::Remove(name))
    }
    fn poll(&mut self, request: u32) -> Result<Result<Completion, String>> {
        if let Err(error) = self.storage_call()? {
            return Ok(Err(error));
        }
        let state = &mut self.storage;
        if state.staged.iter().any(|(id, _)| *id == request) {
            return Ok(Ok(Completion::Pending));
        }
        let Some(reply) = state
            .replies
            .get(&request)
            .filter(|_| !state.consumed.contains(&request))
        else {
            return Ok(Err("no storage request".into()));
        };
        let Some(result) = reply.get() else {
            return Ok(Ok(Completion::Pending));
        };
        state.consumed.push(request);
        Ok(result.clone())
    }
}

/// ASCII folding gives every platform the same key, independent of filesystem rules.
fn valid(name: &str) -> bool {
    name.len() <= MAX_DOCUMENT_NAME_BYTES && name.is_ascii() && crate::file_output::portable(name)
}

/// Sorted documents borrowed from the file and the batch's writes.
type Rows<'a> = BTreeMap<&'a str, &'a [u8]>;

/// Decode borrowed rows so a read copies only its result and a replacement counts once.
fn decode(mut bytes: &[u8]) -> Result<Rows<'_>> {
    bytes = bytes
        .strip_prefix(STORAGE_MAGIC)
        .ok_or_else(|| anyhow::anyhow!("invalid storage file"))?;
    let mut rows = BTreeMap::new();
    let mut total = 0;
    while !bytes.is_empty() {
        let invalid = || anyhow::anyhow!("invalid document row");
        let length = *bytes.split_off_first().ok_or_else(invalid)? as usize;
        let name = std::str::from_utf8(bytes.split_off(..length).ok_or_else(invalid)?)?;
        ensure!(
            valid(name) && !name.bytes().any(|c| c.is_ascii_uppercase()),
            "invalid document name"
        );
        let size = u32::from_le_bytes(
            *bytes
                .split_off(..4)
                .and_then(|s| s.first_chunk())
                .ok_or_else(invalid)?,
        ) as usize;
        ensure!(size <= MAX_DOCUMENT_BYTES, "document too large");
        total += size;
        ensure!(
            total <= MAX_STORAGE_BYTES && rows.len() < MAX_DOCUMENTS,
            "storage limit"
        );
        ensure!(
            rows.insert(name, bytes.split_off(..size).ok_or_else(invalid)?)
                .is_none(),
            "duplicate document"
        );
    }
    Ok(rows)
}

/// Apply a batch in order. A document changed twice is saved in between, so every result
/// describes bytes that reached disk. A failed save drops its own results and later ones.
fn execute(
    path: &Path,
    jobs: &[Job],
    results: &mut Vec<Result<Completion, String>>,
    mut save: impl FnMut(&Rows<'_>) -> std::io::Result<()>,
) -> Result<()> {
    // Hold through every flush so no second worker can replace a stale snapshot.
    let lane = crate::compiled::companion_lane(path);
    let _guard = lane.lock().unwrap_or_else(|error| error.into_inner());
    let bytes = match crate::local_files::read_private(path, MAX_STORAGE_FILE_BYTES) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => STORAGE_MAGIC.to_vec(),
        Err(_) => anyhow::bail!("cannot read storage"),
    };
    let mut rows = decode(&bytes)?;
    // Unsaved names with the result index of each change.
    let mut changed: Vec<(&str, usize)> = Vec::new();
    let mut flush = |rows: &Rows<'_>,
                     changed: &mut Vec<(&str, usize)>,
                     results: &mut Vec<Result<Completion, String>>|
     -> Result<()> {
        if let Some(&(_, first)) = changed.first() {
            save(rows).map_err(|_| {
                results.truncate(first);
                anyhow::anyhow!("cannot save storage")
            })?;
            changed.clear();
        }
        Ok(())
    };
    for job in jobs {
        let result = match &job.request {
            Request::List => Ok(Completion::Names(
                rows.keys().map(|name| (*name).to_owned()).collect(),
            )),
            Request::Read(name) => Ok(rows
                .get(name.as_str())
                .map_or(Completion::Missing, |v| Completion::Data(v.to_vec()))),
            Request::Remove(name) if !rows.contains_key(name.as_str()) => Ok(Completion::Missing),
            Request::Write(name, data) if rows.get(name.as_str()) == Some(&data.as_slice()) => {
                Ok(Completion::Done)
            }
            Request::Write(name, data) if !fits(&rows, name, data) => Err("storage limit".into()),
            Request::Write(name, _) | Request::Remove(name) => {
                if changed.iter().any(|(old, _)| old == name) {
                    flush(&rows, &mut changed, results)?;
                }
                if let Request::Write(_, data) = &job.request {
                    rows.insert(name, data);
                } else {
                    rows.remove(name.as_str());
                }
                changed.push((name.as_str(), results.len()));
                Ok(Completion::Done)
            }
        };
        results.push(result);
    }
    flush(&rows, &mut changed, results)
}

/// Whether replacing or adding one document keeps the component within its quotas.
fn fits(rows: &Rows<'_>, name: &str, data: &[u8]) -> bool {
    let old = rows.get(name);
    let total: usize = rows.values().map(|value| value.len()).sum();
    (old.is_some() || rows.len() < MAX_DOCUMENTS)
        && total - old.map_or(0, |value| value.len()) + data.len() <= MAX_STORAGE_BYTES
}

/// Replace the entire bounded companion atomically. Names are never resolved as paths.
fn save(path: &Path, rows: &Rows<'_>) -> std::io::Result<()> {
    use std::io::Write;
    crate::settings::replace(path, |file| {
        file.write_all(STORAGE_MAGIC)?;
        for (name, value) in rows {
            file.write_all(&[name.len() as u8])?;
            file.write_all(name.as_bytes())?;
            file.write_all(&(value.len() as u32).to_le_bytes())?;
            file.write_all(value)?;
        }
        Ok(())
    })
}

#[cfg(test)]
#[path = "storage_tests.rs"]
mod tests;

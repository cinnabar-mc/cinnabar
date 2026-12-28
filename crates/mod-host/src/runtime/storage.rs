//! One outstanding document request per guest. Only the settings worker touches disk.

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
const _: () = assert!(MAX_STORAGE_REQUESTS == 1);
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
    /// Runs in submission order, reporting disk failures without disclosing host paths.
    pub(crate) fn run(self, settings: &Path) {
        let result = execute(&companion(settings), self.request).map_err(|e| e.to_string());
        let _ = self.reply.set(result);
    }

    /// A previous guest may still occupy the worker's one waiting slot after reload.
    pub(crate) fn refuse(self) {
        let _ = self.reply.set(Err("storage busy".into()));
    }
}

#[derive(Default)]
pub(super) struct Storage {
    calls: usize,
    staged: Option<Request>,
    consumed: bool,
    reply: Option<Reply>,
    committed: Option<Job>,
}

impl Storage {
    /// Shares the completion without copying document bytes into every frame.
    pub(super) fn transaction(&self) -> Self {
        Self {
            reply: self.reply.clone(),
            ..Default::default()
        }
    }

    /// Keep native ownership of any committed job while accepting a frame's changes.
    pub(super) fn accept(&mut self, frame: Self) {
        self.staged = frame.staged;
        self.consumed = frame.consumed;
    }

    /// Roll back an unfinished callback without consuming its result.
    pub(super) fn begin(&mut self) {
        self.calls = 0;
        self.staged = None;
        self.consumed = false;
    }

    /// Apply polling and submission together after post-return.
    pub(super) fn commit(&mut self) {
        if self.consumed {
            self.reply = None;
            self.consumed = false;
        }
        if let Some(request) = self.staged.take() {
            let reply = Reply::default();
            self.reply = Some(reply.clone());
            self.committed = Some(Job { request, reply });
        }
    }
}

impl Instance {
    /// Prepared guests wait for activation before submitting even their init requests.
    pub(crate) fn queue_storage(&mut self, writer: &SettingsWriter) {
        if let Some(job) = self.store.data_mut().storage.committed.take() {
            writer.submit_storage(job);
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

    /// Reserve the one result slot until the guest observes completion.
    fn request_storage(&mut self, request: Request) -> Result<Result<(), String>> {
        if let Err(error) = self.storage_call()? {
            return Ok(Err(error));
        }
        let state = &mut self.storage;
        if state.staged.is_some() || (state.reply.is_some() && !state.consumed) {
            return Ok(Err("storage request outstanding".into()));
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
        state.staged = Some(request);
        Ok(Ok(()))
    }
}

impl Host for State {
    fn list(&mut self) -> Result<Result<(), String>> {
        self.request_storage(Request::List)
    }
    fn read(&mut self, name: String) -> Result<Result<(), String>> {
        self.request_storage(Request::Read(name))
    }
    fn write(&mut self, name: String, data: Vec<u8>) -> Result<Result<(), String>> {
        self.request_storage(Request::Write(name, data))
    }
    fn remove(&mut self, name: String) -> Result<Result<(), String>> {
        self.request_storage(Request::Remove(name))
    }
    fn poll(&mut self) -> Result<Result<Completion, String>> {
        if let Err(error) = self.storage_call()? {
            return Ok(Err(error));
        }
        let state = &mut self.storage;
        if state.staged.is_some() {
            return Ok(Ok(Completion::Pending));
        }
        let Some(reply) = state.reply.as_ref().filter(|_| !state.consumed) else {
            return Ok(Err("no storage request".into()));
        };
        let Some(result) = reply.get() else {
            return Ok(Ok(Completion::Pending));
        };
        state.consumed = true;
        Ok(result.clone())
    }
}

/// ASCII folding gives every platform the same key, independent of filesystem rules.
fn valid(name: &str) -> bool {
    name.len() <= MAX_DOCUMENT_NAME_BYTES && name.is_ascii() && crate::file_output::portable(name)
}

/// Decode borrowed rows so a read copies only its result and a replacement counts once.
fn decode(mut bytes: &[u8]) -> Result<BTreeMap<&str, &[u8]>> {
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

/// Replace the entire bounded companion atomically. Names are never resolved as paths.
fn execute(path: &Path, request: Request) -> Result<Completion> {
    let bytes = match crate::local_files::read_private(path, MAX_STORAGE_FILE_BYTES) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => STORAGE_MAGIC.to_vec(),
        Err(_) => anyhow::bail!("cannot read storage"),
    };
    let mut rows = decode(&bytes)?;
    match &request {
        Request::List => {
            return Ok(Completion::Names(
                rows.into_keys().map(str::to_owned).collect(),
            ));
        }
        Request::Read(name) => {
            return Ok(rows
                .get(name.as_str())
                .map_or(Completion::Missing, |v| Completion::Data(v.to_vec())));
        }
        Request::Remove(name) => {
            if rows.remove(name.as_str()).is_none() {
                return Ok(Completion::Missing);
            }
        }
        Request::Write(name, data) => {
            rows.insert(name, data);
            ensure!(
                rows.len() <= MAX_DOCUMENTS
                    && rows.values().map(|v| v.len()).sum::<usize>() <= MAX_STORAGE_BYTES,
                "storage limit"
            );
        }
    }
    crate::settings::replace(path, |file| {
        use std::io::Write;
        file.write_all(STORAGE_MAGIC)?;
        for (name, value) in rows {
            file.write_all(&[name.len() as u8])?;
            file.write_all(name.as_bytes())?;
            file.write_all(&(value.len() as u32).to_le_bytes())?;
            file.write_all(value)?;
        }
        Ok(())
    })
    .map_err(|_| anyhow::anyhow!("cannot save storage"))?;
    Ok(Completion::Done)
}

#[cfg(test)]
#[path = "storage_tests.rs"]
mod tests;

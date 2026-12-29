//! Atomic immutable components and signed receipts. Missing receipts always deny runtime admission.

use super::{
    Guard, Keys, Manifest, SignedRelease,
    verify::{digest_valid, verify_bytes},
};
use anyhow::{Result, ensure};
use bridge::contract::CinnabarModEntry;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

/// Private directory holding signed receipts and the revocation checkpoint.
const EVIDENCE_DIR: &str = ".marketplace";

/// Locates the signed receipt for a managed component file name.
fn receipt_path(mods: &Path, name: &str) -> PathBuf {
    mods.join(EVIDENCE_DIR).join(format!("{name}.json"))
}

/// Locates the persisted signed revocation checkpoint.
pub(super) fn revocations_path(mods: &Path) -> PathBuf {
    mods.join(EVIDENCE_DIR).join("revocations.json")
}

#[derive(Deserialize, Serialize, Clone)]
pub(super) struct Receipt {
    pub owner: String,
    pub selected: CinnabarModEntry,
    pub release: SignedRelease,
    /// Original website sends consumed by installations replaced by this receipt.
    #[serde(default)]
    pub consumed: Vec<CinnabarModEntry>,
    /// Predecessor whose settings transfer, registration transfer or retirement is unfinished.
    #[serde(default)]
    pub migration: Option<String>,
}

/// Complete signature/hash-verified bytes awaiting the client's own ABI and grant-declaration checks.
pub struct Downloaded {
    pub(super) file: tempfile::NamedTempFile,
    pub(super) manifest: Manifest,
    pub(super) receipt: Receipt,
    pub(super) generation: Arc<AtomicU64>,
    pub(super) epoch: u64,
    pub(super) guard: Arc<Guard>,
    pub(super) mods: PathBuf,
    pub(super) previous: Option<PathBuf>,
    pub(super) authorization: Option<(Arc<AtomicU64>, u64)>,
}

impl Downloaded {
    /// Supplies verified metadata for the owning component host's declaration and ABI checks.
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// Returns the immutable predecessor of an automatic or manually requested update.
    pub fn previous(&self) -> Option<&Path> {
        self.previous.as_deref()
    }

    /// Shares the live admission fence with the ordered library installer.
    pub fn guard(&self) -> Arc<Guard> {
        self.guard.clone()
    }

    /// Re-reads the bounded staging file and rejects edits before host compatibility validation.
    pub fn bytes(&self) -> Result<Vec<u8>> {
        let bytes = read(self.file.path(), self.manifest.bytes as usize)?;
        verify_bytes(&bytes, &self.manifest)?;
        Ok(bytes)
    }

    /// Records resumable migration only after the native host confirms a grant subset.
    pub(crate) fn migrate(&mut self) {
        self.receipt.migration = self
            .previous
            .as_ref()
            .and_then(|path| path.file_name()?.to_str().map(str::to_owned));
    }

    /// Publishes a new disabled file and receipt without overwriting another component or registration.
    ///
    /// `release` runs with the destination immediately before a new file is published there, so
    /// the registration owner can drop an entry left at that path (for example after the file was
    /// deleted outside Mods) and the new file needs a fresh Enable. It is not called when the
    /// destination already holds the verified bytes; an error from it cancels publication.
    pub fn install(
        mut self,
        now: u64,
        release: impl FnOnce(&Path) -> Result<()>,
    ) -> Result<PathBuf> {
        self.bytes()?;
        let authorized = || {
            self.generation.load(Ordering::SeqCst) == self.epoch
                && self
                    .authorization
                    .as_ref()
                    .is_none_or(|(current, expected)| current.load(Ordering::SeqCst) == *expected)
                && self
                    .previous
                    .as_ref()
                    .is_none_or(|path| path.exists() && self.guard.allows(path, now))
                && self
                    .guard
                    .permits(&self.receipt.owner, &self.manifest.sha256, now)
        };
        ensure!(authorized(), "Marketplace installation cancelled or held.");
        let name = filename(&self.receipt.owner, &self.receipt.selected)?;
        let target = self.mods.join(&name);
        if target.exists() {
            // A repeated website send must not discard the prior installation's consumed sends.
            if let Ok(bytes) = read(
                &receipt_path(&self.mods, &name),
                super::worker::MAX_RESPONSE_BYTES,
            ) && let Ok(prior) = serde_json::from_slice::<Receipt>(&bytes)
                && prior.owner == self.receipt.owner
                && prior.release.statement == self.receipt.release.statement
                && prior.release.signature == self.receipt.release.signature
            {
                if self.receipt.migration.is_none() {
                    self.receipt.migration = prior.migration;
                }
                for selected in prior.consumed {
                    if !self.receipt.consumed.contains(&selected) {
                        self.receipt.consumed.push(selected);
                    }
                }
            }
            verify_bytes(
                &read(&target, self.manifest.bytes as usize)?,
                &self.manifest,
            )?;
        } else {
            release(&target)?;
            self.file.as_file().sync_all()?;
            ensure!(authorized(), "Marketplace installation cancelled or held.");
            self.file.persist_noclobber(&target).map_err(|e| {
                anyhow::anyhow!("Could not publish marketplace component: {}", e.error)
            })?;
        }
        save(
            &receipt_path(&self.mods, &name),
            &serde_json::to_vec(&self.receipt)?,
        )?;
        self.guard
            .installed(target.clone(), self.receipt.owner, self.manifest);
        Ok(target)
    }
}

/// Derives every destination from validated account and hash selectors; project names never select paths.
pub(super) fn filename(owner: &str, selected: &CinnabarModEntry) -> Result<String> {
    ensure!(
        bridge::valid_cinnabar_xuid(owner) && digest_valid(&selected.sha256),
        "Invalid marketplace storage selector."
    );
    let identity = serde_json::to_vec(&(&selected.slug, &selected.version, &selected.sha256))?;
    Ok(format!(
        "{}{owner}-{:x}.wasm",
        launcher::mods::MARKETPLACE_FILE_PREFIX,
        Sha256::digest(identity)
    ))
}

/// Recognizes a local removal only for the same signed, previously consumed send request.
pub(super) fn removed(
    mods: &Path,
    owner: &str,
    selected: &CinnabarModEntry,
    keys: &Keys,
    limit: usize,
    now: u64,
) -> bool {
    (|| -> Result<bool> {
        let name = filename(owner, selected)?;
        if mods.join(&name).try_exists()? {
            return Ok(false);
        }
        if !receipt_path(mods, &name).exists() {
            return Ok(restore(mods, keys, limit, &Guard::default(), now)
                .iter()
                .any(|receipt| {
                    receipt.owner == owner
                        && receipt.consumed.contains(selected)
                        && filename(owner, &receipt.selected)
                            .is_ok_and(|name| !mods.join(name).exists())
                }));
        }
        let receipt: Receipt = serde_json::from_slice(&read(
            &receipt_path(mods, &name),
            super::worker::MAX_RESPONSE_BYTES,
        )?)?;
        receipt.release.verify(keys, selected, limit, now)?;
        Ok(receipt.owner == owner && receipt.selected.sent_at == selected.sent_at)
    })()
    .unwrap_or(false)
}

/// Reads regular files with an enforced byte bound, rejecting leaf links on supported native platforms.
pub(super) fn read(path: &Path, limit: usize) -> Result<Vec<u8>> {
    read_bounded(path, limit, false)
}

/// Refuse aliases to another component when migrating private data.
pub(crate) fn read_companion(path: &Path, limit: usize) -> Result<Vec<u8>> {
    read_bounded(path, limit, true)
}

/// Read and validate the same handle even when a directory entry is replaced.
fn read_bounded(path: &Path, limit: usize, private: bool) -> Result<Vec<u8>> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::MetadataExt;
        ensure!(metadata.nlink() == 1, "Linked companion.");
    }
    #[cfg(windows)]
    if private {
        use std::os::windows::{fs::MetadataExt, io::AsRawHandle};
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, GetFileInformationByHandle,
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the open file and output buffer live through the call.
        let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
        ensure!(
            ok != 0
                && info.nNumberOfLinks == 1
                && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "Linked companion."
        );
    }
    ensure!(
        metadata.is_file() && !metadata.file_type().is_symlink() && metadata.len() <= limit as u64,
        "Invalid marketplace cache file."
    );
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= limit,
        "Marketplace response exceeds its byte limit."
    );
    Ok(bytes)
}

/// Replaces a complete private metadata checkpoint only after synchronizing its temporary file.
pub(crate) fn save(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("Missing marketplace cache directory."))?;
    fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(path)
        .map_err(|error| anyhow::anyhow!("Could not save marketplace evidence: {}", error.error))?;
    Ok(())
}

/// Restores signed receipts and request identities; corrupt or missing evidence never authorizes a file.
pub(super) fn restore(
    mods: &Path,
    keys: &Keys,
    limit: usize,
    guard: &Guard,
    now: u64,
) -> Vec<Receipt> {
    let mut receipts = Vec::new();
    let Ok(entries) = fs::read_dir(mods.join(EVIDENCE_DIR)) else {
        return receipts;
    };
    for entry in entries.flatten() {
        let restored = (|| -> Result<Receipt> {
            let receipt: Receipt =
                serde_json::from_slice(&read(&entry.path(), super::worker::MAX_RESPONSE_BYTES)?)?;
            let manifest = receipt
                .release
                .verify(keys, &receipt.selected, limit, now)?;
            let name = filename(&receipt.owner, &receipt.selected)?;
            ensure!(
                entry.file_name().to_str() == Some(format!("{name}.json").as_str()),
                "Receipt path mismatch."
            );
            let path = mods.join(name);
            if path.exists() {
                verify_bytes(&read(&path, limit)?, &manifest)?;
                guard.installed(path, receipt.owner.clone(), manifest);
            }
            Ok(receipt)
        })();
        receipts.extend(restored);
    }
    receipts
}

/// Clears completed migration metadata without changing signed evidence or consumed sends.
pub(crate) fn finish_migration(target: &Path) -> Result<()> {
    let name = target
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| anyhow::anyhow!("Invalid managed path."))?;
    let path = receipt_path(
        target
            .parent()
            .ok_or_else(|| anyhow::anyhow!("Missing mods directory."))?,
        name,
    );
    let mut receipt: Receipt =
        serde_json::from_slice(&read(&path, super::worker::MAX_RESPONSE_BYTES)?)?;
    receipt.migration = None;
    save(&path, &serde_json::to_vec(&receipt)?)
}

/// Deletes a superseded release's evidence only after its source has been retired and removed.
pub(crate) fn retire_receipt(path: &Path, guard: &Guard) -> Result<()> {
    ensure!(!path.exists(), "Superseded component is still installed.");
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| anyhow::anyhow!("Invalid managed path."))?;
    let evidence = receipt_path(
        path.parent()
            .ok_or_else(|| anyhow::anyhow!("Missing mods directory."))?,
        name,
    );
    match fs::remove_file(evidence) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    guard.forget(path);
    Ok(())
}

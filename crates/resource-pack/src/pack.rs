//! Admitted packs and the server-ordered stack they form.

use std::{
    collections::HashMap,
    io::{Cursor, Read},
    sync::{Arc, OnceLock},
};

use uuid::Uuid;
use zip::{CompressionMethod, ZipArchive};

use pack_json::validate_jsonc;

use crate::{
    AdmissionError,
    container::ContainerEntry,
    crypto::ContentKey,
    manifest::Version,
    parser::validate_archive_parts,
    read_cache::{CachedEntry, ReadCache},
};

/// A parsed archive handle. Cloning shares the central directory (`Arc`) and
/// only copies the cursor, so a per-read clone avoids re-parsing.
pub(crate) type PackZip = ZipArchive<Cursor<ArchiveBytes>>;

/// Shares the archive's original allocation while exposing a slice to the ZIP cursor.
#[derive(Clone, Debug)]
pub(crate) struct ArchiveBytes(pub(crate) Arc<Vec<u8>>);

impl AsRef<[u8]> for ArchiveBytes {
    /// Borrows the archive payload without copying or changing its allocation.
    fn as_ref(&self) -> &[u8] {
        self.0.as_slice()
    }
}

/// Byte range of a logical file inside an inflated `__brarchive` container.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct MemberRange {
    /// Offset from the start of the container's inflated bytes.
    pub(crate) offset: u64,
    pub(crate) container: Arc<ContainerEntry>,
    /// Archived path, which names the member's key, when it overrides a file spelled
    /// differently.
    pub(crate) respelled_from: Option<Box<str>>,
}

#[derive(Clone, Debug)]
pub(crate) struct EntryIndex {
    pub(crate) archive_index: usize,
    /// `Some` when the file is stored inside an inflated `__brarchive` container.
    /// `uncompressed_size` is then the member's content length.
    pub(crate) member: Option<MemberRange>,
    pub(crate) uncompressed_size: u64,
    pub(crate) key: Option<usize>,
    pub(crate) cached: Arc<CachedEntry>,
}

/// The lookup tables and ordered paths are built together and shared after admission.
pub(crate) struct PackIndex {
    pub(crate) files: HashMap<Box<str>, EntryIndex>,
    pub(crate) folded: HashMap<Box<str>, Box<str>>,
    pub(crate) file_order: Box<[Box<str>]>,
}

/// One admitted archive, sharing its index, bounded inflated/decrypted reads and
/// their hashes across subscribers, pack clones and composed stacks.
#[derive(Clone)]
pub struct ValidatedPack {
    pub(crate) pack_id: Uuid,
    pub(crate) version: Box<str>,
    /// Normalized version for comparisons, separate from the advertised text.
    pub(crate) cache_version: Box<str>,
    pub(crate) sub_pack_name: Box<str>,
    pub(crate) settings: Arc<[crate::PackSetting]>,
    pub(crate) archive_bytes: usize,
    pub(crate) declared_bytes: u64,
    pub(crate) zip: PackZip,
    pub(crate) compile_identity: Arc<OnceLock<[u8; 32]>>,
    pub(crate) content_hash: Arc<crate::fingerprint::ContentHash>,
    pub(crate) reads: Arc<ReadCache>,
    /// Bounded inflated container blocks shared by their member entries.
    pub(crate) containers: Arc<ReadCache>,
    pub(crate) index: Arc<PackIndex>,
    pub(crate) keys: Arc<Vec<ContentKey>>,
    /// ZIP entries plus logical files added by `__brarchive` containers.
    pub(crate) admitted_entry_count: usize,
    pub(crate) skipped_entries: usize,
}

impl std::fmt::Debug for ValidatedPack {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ValidatedPack")
            .field("archive_bytes", &self.archive_bytes)
            .field("entry_count", &self.admitted_entry_count)
            .field("encrypted", &!self.keys.is_empty())
            .finish_non_exhaustive()
    }
}

impl ValidatedPack {
    /// The ordered controls with the values this layer contributes.
    pub fn settings(&self) -> &Arc<[crate::PackSetting]> {
        &self.settings
    }

    /// Reads this pack's icon without consulting overlays.
    pub fn pack_icon(&self) -> Result<Option<Box<[u8]>>, AdmissionError> {
        self.read_file_with_limit("pack_icon.png", crate::MAX_PACK_ICON_BYTES as u64)
    }

    #[must_use]
    pub const fn pack_id(&self) -> Uuid {
        self.pack_id
    }

    #[must_use]
    pub fn version(&self) -> &str {
        &self.version
    }

    #[must_use]
    pub fn sub_pack_name(&self) -> &str {
        &self.sub_pack_name
    }

    /// ZIP entries plus logical files added by `__brarchive` containers.
    #[must_use]
    pub fn entry_count(&self) -> usize {
        self.admitted_entry_count
    }

    /// Entries dropped at admission (directories, unsafe or duplicate paths,
    /// unsupported codecs).
    #[must_use]
    pub fn skipped_entries(&self) -> usize {
        self.skipped_entries
    }

    /// The admitted archive bytes, still compressed and (if applicable) encrypted.
    #[must_use]
    pub fn archive_bytes(&self) -> Arc<Vec<u8>> {
        self.zip.clone().into_inner().into_inner().0
    }

    /// Whether `path` exists, matching case-insensitively when no exact match exists.
    #[must_use]
    pub fn contains(&self, path: &str) -> bool {
        self.entry(path).is_some()
    }

    /// The admitted uncompressed entry size, without inflating or decrypting its bytes.
    #[must_use]
    pub fn file_size(&self, path: &str) -> Option<u64> {
        self.entry(path).map(|entry| entry.uncompressed_size)
    }

    /// Reads one complete decrypted file from this pack, checking its declared size.
    pub fn read_file(&self, path: &str) -> Result<Option<Box<[u8]>>, AdmissionError> {
        self.read_file_with_limit(path, u64::MAX)
    }

    /// Proves identical reads from shared or already verified bytes and the admitted index.
    /// A cold digest falls back to checking only the subscriber's dependencies.
    pub fn known_same_reads(&self, other: &Self) -> bool {
        (Arc::ptr_eq(&self.content_hash, &other.content_hash)
            || self
                .content_hash
                .cached()
                .zip(other.content_hash.cached())
                .is_some_and(|(a, b)| a == b))
            && self.same_index(other)
    }

    /// Settings can change while the archive and each file read stay identical.
    fn same_layer(&self, other: &Self) -> bool {
        self.settings == other.settings && self.same_index(other)
    }

    /// Compares pack identity, logical index and file keys without reading archive bytes.
    /// Together with the archive digest, this preserves reads, inflation and decryption.
    fn same_index(&self, other: &Self) -> bool {
        self.pack_id == other.pack_id
            && self.cache_version == other.cache_version
            && self.sub_pack_name == other.sub_pack_name
            && self.archive_bytes == other.archive_bytes
            && self.declared_bytes == other.declared_bytes
            && self.admitted_entry_count == other.admitted_entry_count
            && self.skipped_entries == other.skipped_entries
            && self.same_files(other)
    }

    /// Clones share both the index and the keys its entries refer to by position.
    fn same_files(&self, other: &Self) -> bool {
        /// Resolves an indexed entry's optional content key for semantic pack comparisons.
        fn key<'a>(pack: &'a ValidatedPack, entry: &EntryIndex) -> Option<&'a ContentKey> {
            entry.key.map(|index| &pack.keys[index])
        }
        if Arc::ptr_eq(&self.index, &other.index) && Arc::ptr_eq(&self.keys, &other.keys) {
            return true;
        }
        self.index.file_order == other.index.file_order
            && self.index.folded == other.index.folded
            && self.index.files.len() == other.index.files.len()
            && self.index.files.iter().all(|(path, entry)| {
                other.index.files.get(path).is_some_and(|theirs| {
                    entry.archive_index == theirs.archive_index
                        && entry.member == theirs.member
                        && entry.uncompressed_size == theirs.uncompressed_size
                        && match (key(self, entry), key(other, theirs)) {
                            (Some(ours), Some(theirs)) => ours.same_key(theirs),
                            (None, None) => true,
                            _ => false,
                        }
                })
            })
    }

    /// Whether `installed` is a copy of this offered pack: the same UUID, version triple and prerelease.
    /// An encrypted offer has none, since how vanilla treats a plain copy of one is unverified.
    fn is_installed_as(&self, installed: &Self) -> bool {
        self.keys.is_empty()
            && self.pack_id == installed.pack_id
            && self.cache_version == installed.cache_version
    }

    /// This pack read through `sub_pack_name`; `None` when it cannot be admitted that way.
    fn with_sub_pack(&self, sub_pack_name: &str) -> Option<Self> {
        if *self.sub_pack_name == *sub_pack_name {
            return Some(self.clone());
        }
        let version = Version::parse(&self.version)?;
        let archive = self.archive_bytes().as_ref().clone();
        validate_archive_parts(self.pack_id, version, sub_pack_name, archive, None, None)
            .ok()
            .map(|(mut pack, _)| {
                pack.settings = self.settings.clone();
                pack
            })
    }

    pub(crate) fn entry(&self, path: &str) -> Option<&EntryIndex> {
        self.index.files.get(path).or_else(|| {
            let exact = self.index.folded.get(path.to_ascii_lowercase().as_str())?;
            self.index.files.get(exact)
        })
    }

    /// Reads one layer with a subscriber-specific uncompressed byte limit.
    pub fn read_file_with_limit(
        &self,
        path: &str,
        limit: u64,
    ) -> Result<Option<Box<[u8]>>, AdmissionError> {
        self.read_shared(path, limit)
            .map(|bytes| bytes.map(|bytes| Box::from(bytes.as_ref())))
    }

    /// Shares the verified plaintext while enforcing the caller's limit even on a cache hit.
    pub fn read_shared(&self, path: &str, limit: u64) -> Result<Option<Arc<[u8]>>, AdmissionError> {
        let Some(entry) = self.entry(path) else {
            return Ok(None);
        };
        if entry.uncompressed_size > limit {
            return Err(AdmissionError::FileTooLarge);
        }
        self.reads
            .read(&entry.cached, || self.read_uncached(path, entry, limit))
            .map(Some)
    }

    /// Hashes the same bounded plaintext returned by a file read, retaining the hash
    /// even when the shared byte cache evicts the payload.
    pub fn file_fingerprint_with_limit(
        &self,
        path: &str,
        limit: u64,
    ) -> Result<Option<[u8; 32]>, AdmissionError> {
        let Some(entry) = self.entry(path) else {
            return Ok(None);
        };
        if entry.uncompressed_size > limit {
            return Err(AdmissionError::FileTooLarge);
        }
        self.reads
            .fingerprint(&entry.cached, || self.read_uncached(path, entry, limit))
            .map(Some)
    }

    /// Inflates and decrypts one entry without consulting or modifying its cache.
    fn read_uncached(
        &self,
        path: &str,
        entry: &EntryIndex,
        limit: u64,
    ) -> Result<Box<[u8]>, AdmissionError> {
        let raw = read_entry(&self.zip, &self.containers, entry, limit)?;
        let Some(key) = entry.key.map(|index| &self.keys[index]) else {
            return Ok(raw);
        };

        // Some packs list a key for a file stored as plaintext; for JSON keep
        // whichever side parses.
        let is_json = path
            .rsplit_once('.')
            .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("json"));
        if !is_json {
            let mut decrypted = raw;
            key.decrypt(&mut decrypted);
            return Ok(decrypted);
        }
        let mut decrypted = raw.clone();
        key.decrypt(&mut decrypted);
        if validate_jsonc(&decrypted).is_err() && validate_jsonc(&raw).is_ok() {
            return Ok(raw);
        }
        Ok(decrypted)
    }

    /// Borrows logical paths in deterministic lexical order, including their original case.
    pub fn file_paths(&self) -> impl Iterator<Item = &str> {
        self.index.file_order.iter().map(Box::as_ref)
    }

    /// Lists logical files under `prefix` in deterministic lexical order.
    #[must_use]
    pub fn files_under<'a>(&'a self, prefix: &str) -> Box<[&'a str]> {
        self.file_paths()
            .filter(|path| path.starts_with(prefix))
            .collect()
    }

    /// Lists matching loose files in ZIP order. Mounted subpacks and container members
    /// combine multiple namespaces, so those listings keep their logical path order.
    #[must_use]
    pub fn archive_files<'a>(&'a self, prefix: &str, suffix: &str) -> Vec<&'a str> {
        let mut paths: Vec<_> = self
            .file_paths()
            .filter(|path| path.starts_with(prefix) && path.ends_with(suffix))
            .collect();
        if self.sub_pack_name.is_empty()
            && paths
                .iter()
                .all(|path| self.index.files[*path].member.is_none())
        {
            paths.sort_by_cached_key(|path| self.index.files[*path].archive_index);
        }
        paths
    }

    /// [`Self::files_under`] with the prefix matched as reads match paths, ignoring ASCII case.
    #[must_use]
    pub fn files_under_any_case<'a>(&'a self, prefix: &str) -> Box<[&'a str]> {
        self.file_paths()
            .filter(|path: &&str| {
                path.as_bytes()
                    .get(..prefix.len())
                    .is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
            })
            .collect()
    }
}

/// Reads an indexed member within the caller's allowance and checks its complete output.
pub(crate) fn read_entry(
    zip: &PackZip,
    containers: &ReadCache,
    entry: &EntryIndex,
    limit: u64,
) -> Result<Box<[u8]>, AdmissionError> {
    if entry.uncompressed_size > limit {
        return Err(AdmissionError::FileTooLarge);
    }
    if let Some(member) = &entry.member {
        return member
            .container
            .read(zip, containers, member.offset, entry.uncompressed_size);
    }
    // Clone shares the parsed directory; only the cursor is copied.
    let mut zip = zip.clone();
    let raw = zip
        .by_index_raw(entry.archive_index)
        .map_err(|_| AdmissionError::InvalidFileData)?;
    if !matches!(
        raw.compression(),
        CompressionMethod::Stored | CompressionMethod::Deflated
    ) {
        return Err(AdmissionError::UnsupportedCompression);
    }
    drop(raw);
    let mut file = zip
        .by_index(entry.archive_index)
        .map_err(|_| AdmissionError::InvalidFileData)?;
    if file.size() != entry.uncompressed_size {
        return Err(AdmissionError::InvalidFileData);
    }
    let capacity =
        usize::try_from(entry.uncompressed_size).map_err(|_| AdmissionError::FileTooLarge)?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(capacity)
        .map_err(|_| AdmissionError::FileTooLarge)?;
    file.by_ref()
        .take(entry.uncompressed_size.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| AdmissionError::InvalidFileData)?;
    if bytes.len() != capacity {
        return Err(AdmissionError::InvalidFileData);
    }
    Ok(bytes.into_boxed_slice())
}

/// Why one stack entry was dropped; it carries no pack identity or content.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PackRejection {
    pub stack_index: usize,
    pub reason: AdmissionError,
}

/// Admitted layers in lowest-to-highest precedence order.
pub struct ValidatedPackStack {
    pub(crate) packs: Box<[ValidatedPack]>,
    pub(crate) rejections: Box<[PackRejection]>,
    pub(crate) fingerprint: OnceLock<crate::StackFingerprint>,
}

impl std::fmt::Debug for ValidatedPackStack {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ValidatedPackStack")
            .field("pack_count", &self.packs.len())
            .field("rejections", &self.rejections)
            .finish()
    }
}

impl ValidatedPackStack {
    /// Combines optional layers in increasing precedence, sharing archive bytes.
    pub fn compose(lower: &Self, higher: &Self) -> Result<Self, AdmissionError> {
        use crate::{MAX_DECLARED_BYTES_PER_STACK, MAX_ENTRIES_PER_STACK};
        let layers = lower.packs.iter().chain(higher.packs.iter());
        if layers
            .clone()
            .map(ValidatedPack::entry_count)
            .sum::<usize>()
            > MAX_ENTRIES_PER_STACK
        {
            return Err(AdmissionError::TooManyStackEntries);
        }
        if layers.clone().map(|pack| pack.declared_bytes).sum::<u64>()
            > MAX_DECLARED_BYTES_PER_STACK
        {
            return Err(AdmissionError::StackDeclaredSizeTooLarge);
        }
        let offset = lower.packs.len() + lower.rejections.len();
        let rejections = lower
            .rejections
            .iter()
            .copied()
            .chain(higher.rejections.iter().map(|rejection| PackRejection {
                stack_index: offset + rejection.stack_index,
                reason: rejection.reason,
            }))
            .collect();
        Ok(Self {
            packs: layers.cloned().collect(),
            rejections,
            fingerprint: OnceLock::new(),
        })
    }

    /// Layers a server's packs over the player's. A player's pack that is an installed copy of an
    /// offered one takes that pack's place in the server's order, as vanilla applies the copy it
    /// has instead of downloading the offer. Every other server pack stays above the player's.
    pub fn compose_session(player: &Self, server: &Self) -> Result<Self, AdmissionError> {
        let copy_of = |offered: &ValidatedPack| {
            let mut packs = player.packs.iter();
            packs.find(|pack| offered.is_installed_as(pack))
        };
        if !server
            .packs
            .iter()
            .any(|offered| copy_of(offered).is_some())
        {
            return Self::compose(player, server);
        }
        let mut placed = Vec::new();
        let packs = server.packs.iter().map(|offered| {
            let copy = copy_of(offered).and_then(|copy| {
                let selected = copy.with_sub_pack(&offered.sub_pack_name)?;
                placed.push((copy.pack_id, &copy.cache_version));
                Some(selected)
            });
            copy.unwrap_or_else(|| offered.clone())
        });
        let server = Self {
            packs: packs.collect(),
            rejections: server.rejections.clone(),
            fingerprint: OnceLock::new(),
        };
        let below = player.packs.iter();
        let player = Self {
            packs: below
                .filter(|pack| !placed.contains(&(pack.pack_id, &pack.cache_version)))
                .cloned()
                .collect(),
            rejections: player.rejections.clone(),
            fingerprint: OnceLock::new(),
        };
        Self::compose(&player, &server)
    }

    /// `upper` reading from the copies of its archives that `self`, a stack composed over
    /// `upper` or one with the same contents, holds as its top layers. A layer where `self` holds
    /// the player's copy keeps `upper`'s own.
    #[must_use]
    pub fn top_layers_of(&self, upper: &Self) -> Self {
        let start = self.packs.len().saturating_sub(upper.packs.len());
        let layers = self.packs[start..].iter().zip(&upper.packs);
        Self {
            packs: layers
                .map(|(held, own)| {
                    let same = held.same_layer(own)
                        && held.content_hash.get(&held.archive_bytes())
                            == own.content_hash.get(&own.archive_bytes());
                    if same { held } else { own }.clone()
                })
                .collect(),
            rejections: upper.rejections.clone(),
            fingerprint: upper.fingerprint.clone(),
        }
    }

    /// Admitted layers, lowest precedence first.
    #[must_use]
    pub fn packs(&self) -> &[ValidatedPack] {
        &self.packs
    }

    /// Detaches plaintext for off-frame destruction, keeping metadata and already computed hashes.
    /// A later read or first hash request inflates the file again.
    pub fn take_cached_reads(&self) -> impl Send + 'static + use<> {
        self.packs
            .iter()
            .flat_map(|pack| [pack.reads.take_retained(), pack.containers.take_retained()])
            .collect::<Vec<_>>()
    }

    /// Returns the admission-time archive digests without hashing composed copies again.
    #[must_use]
    pub fn fingerprint(&self) -> &crate::StackFingerprint {
        use rayon::prelude::*;
        self.fingerprint.get_or_init(|| {
            self.packs
                .par_iter()
                .map(|pack| {
                    (
                        pack.pack_id.to_string(),
                        pack.cache_version.to_string(),
                        pack.sub_pack_name.to_string(),
                        pack.content_hash.get(&pack.archive_bytes()),
                    )
                })
                .collect()
        })
    }

    /// Rejects mismatched indexes before computing any missing archive digests.
    #[must_use]
    pub fn same_contents(&self, other: &Self) -> bool {
        self.rejections == other.rejections
            && self.packs.len() == other.packs.len()
            && self
                .packs
                .iter()
                .zip(other.packs.iter())
                .all(|(ours, theirs)| ours.same_layer(theirs))
            && self.fingerprint() == other.fingerprint()
    }

    #[must_use]
    pub fn rejections(&self) -> &[PackRejection] {
        &self.rejections
    }
}

#[cfg(test)]
#[path = "pack_tests.rs"]
mod tests;

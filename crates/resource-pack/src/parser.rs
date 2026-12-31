//! Archive admission drops packs with structural ZIP damage or a bad manifest.
//! Odd entries inside sound archives are skipped and counted.

use std::{
    collections::{HashMap, HashSet},
    io::Cursor,
    ops::Range,
    sync::Arc,
};

#[cfg(feature = "handoff")]
use protocol::ResourcePackArchive;
use rayon::iter::{IntoParallelRefIterator, ParallelIterator};
use uuid::Uuid;
use zip::{CompressionMethod, ZipArchive};

use crate::{
    AdmissionError, MAX_DECLARED_BYTES_PER_PACK, MAX_DECLARED_BYTES_PER_STACK,
    MAX_ENTRIES_PER_PACK, MAX_ENTRIES_PER_STACK,
    container::ContainerEntry,
    crypto::ContentKey,
    manifest::{IdentityPolicy, Version, read_manifest_with_policy},
    pack::{ArchiveBytes, EntryIndex, MemberRange, PackIndex, PackZip, ValidatedPack},
    read_cache::{MAX_CACHED_CONTAINER_BYTES, ReadCache},
};
#[cfg(feature = "handoff")]
use crate::{PackRejection, ValidatedPackStack, fingerprint::ContentHash};

mod keys;

use keys::{
    ArchiveKey, CONTENTS_INDEX_NAME, attach_file_keys, load_index_keys, loose_index,
    selected_index, store_file_keys,
};

/// Validates one unencrypted archive under a nil identity; used by fuzzing.
pub fn validate_archive_bytes(bytes: &[u8]) -> Result<(), AdmissionError> {
    validate_archive_parts(
        Uuid::nil(),
        Version([0, 0, 0]),
        "",
        bytes.to_vec(),
        None,
        None,
    )
    .map(|_| ())
}

/// Read caches shared by every pack admitted into one stack, and what it can still admit.
#[derive(Clone)]
pub(crate) struct AdmissionCaches {
    pub(crate) files: Arc<ReadCache>,
    pub(crate) containers: Arc<ReadCache>,
    room: StackRoom,
    expand_containers: bool,
}

/// Entries and declared bytes a stack can still admit.
#[derive(Clone, Copy)]
struct StackRoom {
    entries: usize,
    declared: u64,
}

impl StackRoom {
    /// Rejects a pack as soon as its running totals no longer fit.
    fn check(self, entries: usize, declared: u64) -> Result<(), AdmissionError> {
        if entries > self.entries {
            return Err(AdmissionError::TooManyStackEntries);
        }
        if declared > self.declared {
            return Err(AdmissionError::StackDeclaredSizeTooLarge);
        }
        Ok(())
    }
}

impl AdmissionCaches {
    /// Shares these caches with the next pack of a stack already holding the given totals.
    pub(crate) fn after(&self, entries: usize, declared: u64) -> Self {
        Self {
            room: StackRoom {
                entries: MAX_ENTRIES_PER_STACK.saturating_sub(entries),
                declared: MAX_DECLARED_BYTES_PER_STACK.saturating_sub(declared),
            },
            ..self.clone()
        }
    }
}

impl Default for AdmissionCaches {
    fn default() -> Self {
        Self {
            files: Arc::new(ReadCache::default()),
            containers: Arc::new(ReadCache::new(MAX_CACHED_CONTAINER_BYTES).without_fingerprints()),
            room: StackRoom {
                entries: MAX_ENTRIES_PER_STACK,
                declared: MAX_DECLARED_BYTES_PER_STACK,
            },
            expand_containers: true,
        }
    }
}

/// Admits highest-priority-first server entries, then stores layers lowest priority first.
/// Structural checks retain rejection indexes in the server order.
#[cfg(feature = "handoff")]
pub(super) fn validate_stack(
    archives: Vec<ResourcePackArchive>,
    memory: Option<u32>,
) -> ValidatedPackStack {
    let mut packs = Vec::with_capacity(archives.len());
    let mut rejections = Vec::new();
    let (mut entry_count, mut declared_bytes) = (0usize, 0u64);
    let mut seen = HashSet::with_capacity(archives.len());
    let caches = AdmissionCaches::default();
    use rayon::iter::IntoParallelRefMutIterator;
    let mut archives = archives.into_iter().enumerate();
    let mut batch = Vec::with_capacity(2);
    while let Some(first) = archives.next() {
        // Bound speculative directories. Only ordered admission may inflate containers.
        batch.push(first);
        batch.extend(archives.next());
        let indexes = batch
            .par_iter_mut()
            .map(|(_, archive)| {
                let identity =
                    Version::canonical(&archive.version).map(|version| (archive.pack_id, version));
                if identity.as_ref().is_some_and(|id| seen.contains(id)) {
                    return Err(AdmissionError::DuplicatePack);
                }
                let key = ArchiveKey::advertised(archive.content_key.expose())?;
                let bytes = std::mem::replace(&mut archive.archive, Vec::new().into());
                let verified = bytes.verified_sha256().map(|digest| (bytes.len(), digest));
                let index = index_archive(bytes.into_bytes(), &caches.files, key.is_some())?;
                Ok((index, key, verified))
            })
            .collect::<Vec<_>>();
        for ((stack_index, archive), indexed) in batch.drain(..).zip(indexes) {
            let identity =
                Version::canonical(&archive.version).map(|version| (archive.pack_id, version));
            // An earlier member of this batch can win even if the later directory is malformed.
            if identity.as_ref().is_some_and(|id| seen.contains(id)) {
                rejections.push(PackRejection {
                    stack_index,
                    reason: AdmissionError::DuplicatePack,
                });
                continue;
            }
            let admitted = indexed.and_then(|(index, key, verified)| {
                let caches = caches.after(entry_count, declared_bytes);
                let (mut pack, declared) = admit_index(
                    archive.pack_id,
                    &archive.sub_pack_name,
                    index,
                    key,
                    memory,
                    caches,
                    IdentityPolicy::ServerAdvertisement(archive.version),
                )?;
                // Stripping a ZIP comment changes the bytes the digest describes.
                if let Some((len, digest)) = verified
                    && pack.archive_bytes == len
                {
                    pack.content_hash = Arc::new(ContentHash::verified(digest));
                }
                Ok((pack, declared))
            });
            match admitted {
                Ok((pack, declared)) => {
                    entry_count += pack.entry_count();
                    declared_bytes += declared;
                    seen.extend(identity);
                    packs.push(pack);
                }
                Err(reason) => rejections.push(PackRejection {
                    stack_index,
                    reason,
                }),
            }
        }
    }
    packs.reverse();
    let stack = ValidatedPackStack {
        packs: packs.into_boxed_slice(),
        rejections: rejections.into_boxed_slice(),
        fingerprint: Default::default(),
    };
    let _ = stack.fingerprint();
    stack
}

/// Admits one local selection with its own bounded read cache and exact manifest identity.
pub(crate) fn validate_archive_parts(
    pack_id: Uuid,
    version: Version,
    sub_pack_name: &str,
    archive_bytes: Vec<u8>,
    key: Option<ContentKey>,
    memory: Option<u32>,
) -> Result<(ValidatedPack, u64), AdmissionError> {
    validate_archive_parts_cached(
        pack_id,
        sub_pack_name,
        archive_bytes,
        key,
        memory,
        AdmissionCaches::default(),
        IdentityPolicy::Manifest(version),
    )
}

/// Opens a local pack's root files without decoding its containers. They only hold files of
/// named directories, so files directly in the pack root are always complete.
pub(crate) fn validate_loose_files(
    pack_id: Uuid,
    version: Version,
    archive_bytes: Vec<u8>,
) -> Result<ValidatedPack, AdmissionError> {
    let caches = AdmissionCaches {
        expand_containers: false,
        ..AdmissionCaches::default()
    };
    let identity = IdentityPolicy::Manifest(version);
    validate_archive_parts_cached(pack_id, "", archive_bytes, None, None, caches, identity)
        .map(|(pack, _)| pack)
}

/// Admits a pack whose plaintext storage shares the caller's byte budget; `identity`
/// decides whether the manifest must name the selected UUID and version.
pub(crate) fn validate_archive_parts_cached(
    pack_id: Uuid,
    sub_pack_name: &str,
    archive_bytes: Vec<u8>,
    key: Option<ContentKey>,
    memory: Option<u32>,
    caches: AdmissionCaches,
    identity: IdentityPolicy,
) -> Result<(ValidatedPack, u64), AdmissionError> {
    let indexed = index_archive(archive_bytes, &caches.files, key.is_some())?;
    admit_index(
        pack_id,
        sub_pack_name,
        indexed,
        key.map(|cipher| ArchiveKey {
            cipher,
            legacy: None,
            requires_encrypted_index: false,
        }),
        memory,
        caches,
        identity,
    )
}

struct ArchiveIndex {
    zip: PackZip,
    root: String,
    physical: HashMap<Box<str>, EntryIndex>,
    containers: Vec<BrArchiveContainer>,
    contents_paths: Vec<(Box<str>, Option<EntryIndex>)>,
    declared: u64,
    skipped: usize,
    archive_bytes: usize,
}

/// Reads only the directory and per-archive limits, independent of other packs' priority.
fn index_archive(
    mut archive_bytes: Vec<u8>,
    files: &ReadCache,
    keyed: bool,
) -> Result<ArchiveIndex, AdmissionError> {
    let expected_entries = prepare_zip_bytes(&mut archive_bytes)?;
    let bytes = Arc::new(archive_bytes);
    let mut zip = ZipArchive::new(Cursor::new(ArchiveBytes(Arc::clone(&bytes))))
        .map_err(|_| AdmissionError::MalformedZip)?;
    if zip.len() != expected_entries || zip.len() > MAX_ENTRIES_PER_PACK {
        return Err(AdmissionError::TooManyEntries);
    }
    let mut paths = Vec::with_capacity(zip.len());
    let mut contents_paths = Vec::new();
    let (mut declared, mut skipped) = (0u64, 0usize);
    for archive_index in 0..zip.len() {
        let file = zip
            .by_index_raw(archive_index)
            .map_err(|_| AdmissionError::MalformedZip)?;
        declared = declared
            .checked_add(file.size())
            .filter(|total| *total <= MAX_DECLARED_BYTES_PER_PACK)
            .ok_or(AdmissionError::DeclaredSizeTooLarge)?;
        let path = canonical_path(file.name_raw());
        let usable = !file.is_dir()
            && is_regular_file(file.unix_mode())
            && !file.encrypted()
            && matches!(
                file.compression(),
                CompressionMethod::Stored | CompressionMethod::Deflated
            );
        let entry = || EntryIndex {
            archive_index,
            member: None,
            uncompressed_size: file.size(),
            key: None,
            cached: files.entry(),
        };
        // Resolve index candidates within the mounted root without changing ZIP file visibility.
        if keyed
            && let Some(path) = &path
            && path
                .rsplit('/')
                .next()
                .is_some_and(|name| name.eq_ignore_ascii_case(CONTENTS_INDEX_NAME))
        {
            contents_paths.push((path.clone(), usable.then(entry)));
        }
        match path {
            Some(path) if usable => paths.push((path, archive_index, file.size())),
            _ => skipped += usize::from(!file.is_dir()),
        }
    }
    let root = pack_root(paths.iter().map(|(path, _, _)| path.as_ref()));
    let mut physical = HashMap::with_capacity(paths.len());
    let mut folded_seen = HashSet::with_capacity(paths.len());
    let mut containers = Vec::new();
    for (path, archive_index, declared_size) in paths {
        let is_container = brarchive_container(&path).is_some();
        let folder = path
            .get(..root.len())
            .filter(|prefix| keyed && prefix.eq_ignore_ascii_case(&root))
            .map(|_| &path[root.len()..])
            .and_then(|relative| {
                if is_container {
                    brarchive_subpack_folder(relative)
                } else {
                    subpack_folder(relative)
                }
            })
            .map(Box::<str>::from);
        if !folded_seen.insert((path.to_ascii_lowercase(), folder)) {
            skipped += 1;
        } else if is_container {
            containers.push(BrArchiveContainer {
                archive_index,
                path,
                declared_size,
            });
        } else {
            physical.insert(
                path,
                EntryIndex {
                    archive_index,
                    member: None,
                    uncompressed_size: declared_size,
                    key: None,
                    cached: files.entry(),
                },
            );
        }
    }
    Ok(ArchiveIndex {
        zip,
        root,
        physical,
        containers,
        contents_paths,
        declared,
        skipped,
        archive_bytes: bytes.len(),
    })
}

/// Admission finishes the index before the pack can be cloned or published.
fn admission_index(index: &mut Arc<PackIndex>) -> &mut PackIndex {
    Arc::get_mut(index).expect("pack has not been shared")
}

/// Applies aggregate bounds before opening the manifest or inflating container entries.
fn admit_index(
    pack_id: Uuid,
    sub_pack_name: &str,
    indexed: ArchiveIndex,
    key: Option<ArchiveKey>,
    memory: Option<u32>,
    caches: AdmissionCaches,
    identity: IdentityPolicy,
) -> Result<(ValidatedPack, u64), AdmissionError> {
    let ArchiveIndex {
        zip,
        root,
        physical,
        mut containers,
        contents_paths,
        declared,
        skipped,
        archive_bytes,
    } = indexed;
    let expected_entries = zip.len();
    let room = caches.room;
    room.check(expected_entries, declared)?;
    let rooted: HashMap<Box<str>, EntryIndex> = physical
        .into_iter()
        .filter_map(|(path, entry)| Some((path.strip_prefix(root.as_str())?.into(), entry)))
        .collect();
    let loose_indexes = contents_paths
        .iter()
        .filter_map(|(path, entry)| Some((path.strip_prefix(root.as_str())?, entry.as_ref())));
    let manifest_path = MANIFEST_NAMES
        .into_iter()
        .find(|path| rooted.contains_key(*path))
        .ok_or(AdmissionError::MissingManifest)?;
    let mut pack = ValidatedPack {
        pack_id,
        version: identity.version_text().into(),
        cache_version: Box::default(),
        settings: Arc::default(),
        sub_pack_name: sub_pack_name.into(),
        archive_bytes,
        declared_bytes: declared,
        zip,
        compile_identity: Arc::default(),
        content_hash: Arc::default(),
        reads: caches.files,
        containers: caches.containers,
        index: Arc::new(PackIndex {
            files: rooted,
            folded: HashMap::new(),
            file_order: Box::default(),
        }),
        keys: Arc::default(),
        admitted_entry_count: expected_entries,
        skipped_entries: skipped,
    };
    let (keys, root_encrypted) = load_index_keys(
        &pack,
        key.as_ref(),
        loose_index(loose_indexes.clone(), MountedSubpack::default()),
        None,
    )?;
    let file_keys = store_file_keys(&mut pack.keys, keys);
    if let Some(&key) = file_keys.get(manifest_path) {
        admission_index(&mut pack.index)
            .files
            .get_mut(manifest_path)
            .expect("root manifest")
            .key = Some(key);
    }
    let manifest_bytes = pack
        .read_file(manifest_path)?
        .ok_or(AdmissionError::MissingManifest)?;
    let manifest = read_manifest_with_policy(&manifest_bytes, pack_id, &identity)?;
    pack.settings = manifest.settings;
    pack.cache_version = identity.cache_version(&manifest_bytes)?.into();
    if matches!(identity, IdentityPolicy::Manifest(_)) {
        pack.version = pack.cache_version.clone();
    }
    let selected = if let Some(memory) = memory {
        crate::subpacks::supported(&manifest.subpacks, sub_pack_name, memory)
    } else {
        manifest
            .subpacks
            .iter()
            .find(|pack| pack.folder == sub_pack_name)
            .map_or("", |pack| pack.folder.as_str())
    };
    let mounted = MountedSubpack {
        folder: selected,
        allow_aliases: key.is_none()
            || !manifest
                .subpacks
                .iter()
                .any(|pack| pack.folder != selected && pack.folder.eq_ignore_ascii_case(selected)),
    };
    let files = &mut admission_index(&mut pack.index).files;
    if files
        .keys()
        .any(|path| is_subpack_manifest(path) && mounted.logical_path(path).is_some())
    {
        return Err(AdmissionError::InvalidSubpack);
    }
    let mut has_loose_aliases = false;
    files.retain(|path, _| {
        let Some(folder) = subpack_folder(path) else {
            return true;
        };
        let keep = mounted.logical_path(path).is_some();
        has_loose_aliases |= keep && folder != selected;
        keep
    });
    if has_loose_aliases && key.is_some() {
        pack.skipped_entries += mounted.dedup_loose_files(files);
    }
    containers.retain(|container| {
        // Only the selected subpack is mounted, so the others are never decoded.
        container
            .path
            .strip_prefix(root.as_str())
            .and_then(brarchive_subpack_folder)
            .is_none_or(|folder| mounted.contains(folder) && (key.is_some() || folder == selected))
    });
    let unreadable_archived_index = caches.expand_containers
        && expand_brarchives(&mut pack, &containers, &root, mounted, room)?;
    let (keys, subpack_encrypted) = if selected.is_empty() || key.is_none() {
        (Default::default(), false)
    } else {
        let index = selected_index(&pack, loose_indexes, mounted, unreadable_archived_index)?;
        load_index_keys(&pack, key.as_ref(), index, Some(&file_keys))?
    };
    if key.is_some_and(|key| key.requires_encrypted_index) && !root_encrypted && !subpack_encrypted
    {
        return Err(AdmissionError::InvalidContentKey);
    }
    let subpack_keys = store_file_keys(&mut pack.keys, keys);
    let index = admission_index(&mut pack.index);
    if !file_keys.is_empty() || !subpack_keys.is_empty() {
        attach_file_keys(&mut index.files, &file_keys, mounted, &subpack_keys);
    }
    index.files = logical_files(&index.files, mounted)?;
    if memory.is_some() {
        pack.sub_pack_name = selected.into();
    }
    index.folded = index
        .files
        .keys()
        .map(|path| (path.to_ascii_lowercase().into_boxed_str(), path.clone()))
        .collect();
    let mut file_order = index.files.keys().cloned().collect::<Vec<_>>();
    file_order.sort_unstable();
    index.file_order = file_order.into_boxed_slice();
    let declared = pack.declared_bytes;
    Ok((pack, declared))
}

/// Returns the directory prefix holding the manifest when an archive wraps the
/// pack in one top-level folder.
fn pack_root<'a>(paths: impl Iterator<Item = &'a str>) -> String {
    let mut seen = HashSet::new();
    paths
        .filter_map(|path| {
            let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
            (!folder.contains('/')
                && MANIFEST_NAMES
                    .iter()
                    .any(|manifest| name.eq_ignore_ascii_case(manifest))
                && seen.insert(path.to_ascii_lowercase())
                && MANIFEST_NAMES.contains(&name))
            .then(|| &path[..path.len() - name.len()])
        })
        .min()
        .unwrap_or_default()
        .to_owned()
}

const BRARCHIVE_MAGIC: u64 = 0x2670_52A0_B125_277D;
const BRARCHIVE_VERSION: u32 = 1;
const BRARCHIVE_HEADER_BYTES: usize = 16;
const BRARCHIVE_DESCRIPTOR_BYTES: usize = 256;
/// Little-endian `u32` member length, the descriptor's last field.
const BRARCHIVE_LENGTH_FIELD: Range<usize> =
    BRARCHIVE_DESCRIPTOR_BYTES - 4..BRARCHIVE_DESCRIPTOR_BYTES;
/// Little-endian `u32` member offset from the end of the descriptor table.
const BRARCHIVE_OFFSET_FIELD: Range<usize> =
    BRARCHIVE_LENGTH_FIELD.start - 4..BRARCHIVE_LENGTH_FIELD.start;
/// Name bytes between the leading length byte and the offset field.
const BRARCHIVE_MAX_NAME_BYTES: usize = BRARCHIVE_OFFSET_FIELD.start - 1;
const BRARCHIVE_EXTENSION: &str = ".brarchive";
/// Bedrock looks archived files up through a path buffer of this size. Enforcing it also
/// keeps one long directory name from being copied into every member's path.
const BRARCHIVE_MAX_PATH_BYTES: usize = 1024;

/// Descriptor bytes copied at a time, so a large table is never held whole.
const BRARCHIVE_TABLE_CHUNK_BYTES: usize = 4096 * BRARCHIVE_DESCRIPTOR_BYTES;
/// Declared container bytes after which a parallel verification batch ends.
const BRARCHIVE_BATCH_BYTES: u64 = 32 * 1024 * 1024;

/// One pack-optimizer container found in the ZIP central directory.
struct BrArchiveContainer {
    archive_index: usize,
    path: Box<str>,
    declared_size: u64,
}

/// A readable container and the logical directory it expands into.
struct VerifiedBrArchive {
    archive_index: usize,
    container: Arc<ContainerEntry>,
    declared_size: u64,
    directory: String,
    /// Length of the descriptor table following the header.
    table_len: u64,
}

/// Checks a container's path, ZIP payload and header before it can override loose files.
fn verify_brarchive(
    zip: &crate::pack::PackZip,
    archive: &BrArchiveContainer,
    root: &str,
    cache: &ReadCache,
) -> Option<VerifiedBrArchive> {
    let directory = brarchive_directory(&archive.path, root)?;
    // Removing the extension can leave an empty, `.` or `..` component.
    if canonical_path(directory.as_bytes()).as_deref() != Some(directory.as_str()) {
        return None;
    }
    let len = usize::try_from(archive.declared_size).ok()?;
    let mut table_len = None;
    let accept = |block: &[u8]| {
        table_len = brarchive_table_len(block, archive.declared_size);
        table_len.is_some()
    };
    let container = ContainerEntry::verify(zip, archive.archive_index, len, cache, accept).ok()?;
    Some(VerifiedBrArchive {
        archive_index: archive.archive_index,
        container: Arc::new(container),
        declared_size: archive.declared_size,
        directory,
        table_len: table_len?,
    })
}

/// Expands every readable container into the rooted files of a pack whose loose metadata is
/// already valid, reporting unreadable members named as the mounted subpack's index.
/// Bounded verification batches stop inflating containers once a pack outgrows `room`.
fn expand_brarchives(
    pack: &mut ValidatedPack,
    mut containers: &[BrArchiveContainer],
    root: &str,
    selected: MountedSubpack<'_>,
    room: StackRoom,
) -> Result<bool, AdmissionError> {
    if containers.is_empty() {
        return Ok(false);
    }
    let mut folded = pack
        .index
        .files
        .keys()
        .map(|path| (path.to_ascii_lowercase(), path.clone()))
        .collect();
    let mut unreadable_index = false;
    while !containers.is_empty() {
        let mut batch_bytes = 0;
        let batch_len = containers
            .iter()
            .take_while(|container| {
                let more = batch_bytes < BRARCHIVE_BATCH_BYTES;
                batch_bytes += container.declared_size;
                more
            })
            .count();
        let (batch, rest) = containers.split_at(batch_len);
        containers = rest;
        let verified: Vec<_> = batch
            .par_iter()
            .map(|container| verify_brarchive(&pack.zip, container, root, &pack.containers))
            .collect();
        for container in verified {
            match container {
                Some(container) => {
                    unreadable_index |=
                        index_brarchive(pack, &mut folded, &container, selected, room)?;
                }
                None => pack.skipped_entries += 1,
            }
        }
    }
    Ok(unreadable_index)
}

/// Validates a container header and returns the length of the descriptor table after it.
fn brarchive_table_len(bytes: &[u8], declared_size: u64) -> Option<u64> {
    let header = bytes.first_chunk::<BRARCHIVE_HEADER_BYTES>()?;
    let magic = u64::from_le_bytes(header[0..8].try_into().expect("header length"));
    let count = u32::from_le_bytes(header[8..12].try_into().expect("header length"));
    let version = u32::from_le_bytes(header[12..16].try_into().expect("header length"));
    let table_len = u64::from(count) * BRARCHIVE_DESCRIPTOR_BYTES as u64;
    (magic == BRARCHIVE_MAGIC
        && version == BRARCHIVE_VERSION
        && BRARCHIVE_HEADER_BYTES as u64 + table_len <= declared_size)
        .then_some(table_len)
}

/// Indexes a container's members and reports any unreadable selected contents index.
///
/// Declared bytes already include the container, so they only grow when members share ranges
/// and together outsize it; an optimized pack thus meets the same limits as its loose equivalent.
fn index_brarchive(
    pack: &mut ValidatedPack,
    folded: &mut HashMap<String, Box<str>>,
    archive: &VerifiedBrArchive,
    selected: MountedSubpack<'_>,
    room: StackRoom,
) -> Result<bool, AdmissionError> {
    let directory = &archive.directory;
    // Lookups use the mounted path, without the selected subpack's folder. The folder is held
    // to the same limit because every member's indexed path repeats it.
    let folder = match subpack_folder(directory) {
        Some(folder) if selected.contains(folder) => "subpacks//".len() + folder.len(),
        _ => 0,
    };
    if folder > BRARCHIVE_MAX_PATH_BYTES {
        pack.skipped_entries += 1;
        return Ok(false);
    }
    let at_subpack_root = folder == directory.len() + 1;
    let table_start = BRARCHIVE_HEADER_BYTES as u64;
    let content_start = table_start + archive.table_len;
    let mut member_bytes = 0u64;
    let mut unreadable_index = false;
    let mut table = Box::<[u8]>::default();
    let files = &mut admission_index(&mut pack.index).files;
    for start in (table_start..content_start).step_by(BRARCHIVE_DESCRIPTOR_BYTES) {
        let position = (start - table_start) as usize % BRARCHIVE_TABLE_CHUNK_BYTES;
        if position == 0 {
            let len = (content_start - start).min(BRARCHIVE_TABLE_CHUNK_BYTES as u64);
            table = archive
                .container
                .read(&pack.zip, &pack.containers, start, len)?;
        }
        let descriptor = &table[position..position + BRARCHIVE_DESCRIPTOR_BYTES];
        let name_len = usize::from(descriptor[0]);
        if name_len > BRARCHIVE_MAX_NAME_BYTES {
            pack.skipped_entries += 1;
            continue;
        }
        let Some(name) = std::str::from_utf8(&descriptor[1..1 + name_len])
            .ok()
            // Bedrock looks members up by file name inside the container for their directory.
            .filter(|name| !name.contains(['/', '\\']))
            .and_then(|name| canonical_path(name.as_bytes()))
        else {
            pack.skipped_entries += 1;
            continue;
        };
        let field = |range: Range<usize>| {
            u32::from_le_bytes(descriptor[range].try_into().expect("descriptor field"))
        };
        let offset = content_start + u64::from(field(BRARCHIVE_OFFSET_FIELD));
        let len = u64::from(field(BRARCHIVE_LENGTH_FIELD));
        if len == 0 {
            // Manifest stubs list names without content; the loose tree supplies the file.
            continue;
        }
        if offset + len > archive.declared_size
            || directory.len() + 1 + name.len() - folder > BRARCHIVE_MAX_PATH_BYTES
        {
            if at_subpack_root && name.eq_ignore_ascii_case(CONTENTS_INDEX_NAME) {
                unreadable_index = true;
            }
            pack.skipped_entries += 1;
            continue;
        }
        let logical: Box<str> = format!("{directory}/{name}").into();
        // Listings match case exactly, so an override keeps the path it replaces.
        let path = folded
            .entry(logical.to_ascii_lowercase())
            .or_insert_with(|| logical.clone())
            .clone();
        let replaced = files.get(&path);
        if replaced.is_some_and(|entry| entry.member.is_some()) || is_subpack_manifest(&path) {
            pack.skipped_entries += 1;
            continue;
        }
        // A replaced loose file already counts as a ZIP entry.
        pack.admitted_entry_count += usize::from(replaced.is_none());
        room.check(pack.admitted_entry_count, pack.declared_bytes)?;
        member_bytes += len;
        let respelled_from = (path != logical).then_some(logical);
        files.insert(
            path,
            EntryIndex {
                archive_index: archive.archive_index,
                member: Some(MemberRange {
                    offset,
                    container: Arc::clone(&archive.container),
                    respelled_from,
                }),
                uncompressed_size: len,
                key: None,
                cached: pack.reads.entry(),
            },
        );
    }
    pack.declared_bytes = pack
        .declared_bytes
        .checked_add(member_bytes.saturating_sub(archive.declared_size))
        .filter(|total| *total <= MAX_DECLARED_BYTES_PER_PACK)
        .ok_or(AdmissionError::DeclaredSizeTooLarge)?;
    room.check(pack.admitted_entry_count, pack.declared_bytes)?;
    Ok(unreadable_index)
}

/// Returns the directory a container inside the pack `root` expands into.
fn brarchive_directory(path: &str, root: &str) -> Option<String> {
    let (prefix, directory) = brarchive_container(path.strip_prefix(root)?)?;
    Some(format!("{prefix}{directory}"))
}

/// Finds a subpack folder on either side of a container's archive marker.
fn brarchive_subpack_folder(path: &str) -> Option<&str> {
    let (prefix, directory) = brarchive_container(path)?;
    if prefix.is_empty() {
        subpack_folder(directory)
    } else if prefix.eq_ignore_ascii_case("subpacks/") {
        directory.split('/').next()
    } else {
        subpack_folder(prefix)
    }
}

/// Largest declared size a local import accepts for `path`. Containers hold many files, so only
/// the pack's own limit applies to them.
pub(crate) fn import_file_limit(path: &str) -> u64 {
    match brarchive_container(path) {
        Some(_) => MAX_DECLARED_BYTES_PER_PACK,
        None => crate::MAX_FILE_BYTES,
    }
}

/// Splits a pack path at its last `__brarchive` component into the logical prefix and
/// the archived directory, or `None` when `path` is not a container.
fn brarchive_container(path: &str) -> Option<(&str, &str)> {
    let mut start = 0;
    let mut marker = None;
    for component in path.split('/') {
        if component.eq_ignore_ascii_case("__brarchive") {
            marker = Some((start, component.len()));
        }
        start += component.len() + 1;
    }
    let (marker_start, marker_len) = marker?;
    let after = marker_start + marker_len;
    if path.as_bytes().get(after) != Some(&b'/') {
        return None;
    }
    let rest = &path[after + 1..];
    let extension_len = BRARCHIVE_EXTENSION.len();
    let (directory, extension) = rest
        .len()
        .checked_sub(extension_len)
        .and_then(|split| rest.split_at_checked(split))?;
    if !extension.eq_ignore_ascii_case(BRARCHIVE_EXTENSION) {
        return None;
    }
    (!directory.is_empty()).then_some((&path[..marker_start], directory))
}

/// Maps physical paths to logical ones: the selected subpack overlays the root
/// and every other subpack is hidden. The root manifest cannot be shadowed.
fn logical_files(
    rooted: &HashMap<Box<str>, EntryIndex>,
    selected: MountedSubpack<'_>,
) -> Result<HashMap<Box<str>, EntryIndex>, AdmissionError> {
    let mut files = HashMap::with_capacity(rooted.len());
    let mut logical_keys = HashMap::with_capacity(rooted.len());
    for (path, entry) in rooted {
        if !is_physical_subpack_path(path) {
            files.insert(path.clone(), entry.clone());
            logical_keys.insert(path.to_ascii_lowercase(), path.clone());
        }
    }
    if selected.folder.is_empty() {
        return Ok(files);
    }
    for (path, entry) in rooted {
        let Some(logical) = selected.logical_path(path) else {
            continue;
        };
        if MANIFEST_NAMES
            .iter()
            .any(|name| logical.eq_ignore_ascii_case(name))
            || logical.is_empty()
        {
            return Err(AdmissionError::InvalidSubpack);
        }
        let logical: Box<str> = logical.into();
        if let Some(root_key) = logical_keys.insert(logical.to_ascii_lowercase(), logical.clone()) {
            files.remove(root_key.as_ref());
        }
        files.insert(logical, entry.clone());
    }
    Ok(files)
}

fn is_physical_subpack_path(path: &str) -> bool {
    path.split('/')
        .next()
        .is_some_and(|part| part.eq_ignore_ascii_case("subpacks"))
}

/// Names the subpack folder that contains the directory `path`. The name is empty for the
/// `subpacks` directory itself and absent outside it.
fn subpack_folder(path: &str) -> Option<&str> {
    let mut parts = path.split('/');
    parts
        .next()?
        .eq_ignore_ascii_case("subpacks")
        .then(|| parts.next().unwrap_or_default())
}

/// Reports a manifest at the root of any subpack, which selecting that subpack rejects.
fn is_subpack_manifest(path: &str) -> bool {
    is_physical_subpack_path(path)
        && path.splitn(3, '/').nth(2).is_some_and(|rest| {
            MANIFEST_NAMES
                .iter()
                .any(|name| rest.eq_ignore_ascii_case(name))
        })
}

#[derive(Clone, Copy, Default)]
struct MountedSubpack<'a> {
    folder: &'a str,
    allow_aliases: bool,
}

impl MountedSubpack<'_> {
    /// Case aliases belong to the selection only when the manifest has no case-only sibling.
    fn contains(self, folder: &str) -> bool {
        !self.folder.is_empty()
            && (folder == self.folder
                || (self.allow_aliases && folder.eq_ignore_ascii_case(self.folder)))
    }

    /// Returns the path relative to the selected subpack folder.
    fn logical_path(self, path: &str) -> Option<&str> {
        let (root, rest) = path.split_once('/')?;
        let (folder, logical) = rest.split_once('/')?;
        (root.eq_ignore_ascii_case("subpacks") && self.contains(folder)).then_some(logical)
    }

    /// Prefers the declared spelling, then the first ZIP entry.
    fn priority(self, path: &str, entry: &EntryIndex) -> (bool, usize) {
        (
            subpack_folder(path) != Some(self.folder),
            entry.archive_index,
        )
    }

    /// Collapses loose aliases before containers can replace them by folded path.
    fn dedup_loose_files(self, files: &mut HashMap<Box<str>, EntryIndex>) -> usize {
        let mut winners = HashMap::new();
        for (path, entry) in files.iter() {
            if self.logical_path(path).is_some() {
                let priority = self.priority(path, entry);
                let winner = winners.entry(path.to_ascii_lowercase()).or_insert(priority);
                *winner = (*winner).min(priority);
            }
        }
        let before = files.len();
        files.retain(|path, entry| {
            self.logical_path(path).is_none()
                || winners[&path.to_ascii_lowercase()] == self.priority(path, entry)
        });
        before - files.len()
    }
}

pub(crate) const MANIFEST_NAMES: [&str; 2] = ["manifest.json", "pack_manifest.json"];

/// Checks fixture footer bounds without changing its comment bytes.
#[cfg(test)]
fn preflight_eocd(bytes: &[u8]) -> Result<usize, AdmissionError> {
    zip_footer::find_eocd(bytes, MAX_ENTRIES_PER_PACK)
        .map(|(_, entries)| entries)
        .map_err(AdmissionError::from)
}

/// Removes only the validated ZIP comment so downstream footer searches cannot select its bytes.
pub(crate) fn prepare_zip_bytes(bytes: &mut Vec<u8>) -> Result<usize, AdmissionError> {
    Ok(zip_footer::prepare_zip_bytes(bytes, MAX_ENTRIES_PER_PACK)?)
}

pub(crate) fn is_regular_file(mode: Option<u32>) -> bool {
    mode.is_none_or(|mode| {
        let kind = mode & 0o170000;
        kind == 0 || kind == 0o100000
    })
}

/// Normalizes separators and a leading `./`; paths that could escape the pack
/// root or carry control characters are refused.
pub(crate) fn canonical_path(raw: &[u8]) -> Option<Box<str>> {
    if raw.is_empty() || raw.contains(&0) {
        return None;
    }
    let path = std::str::from_utf8(raw).ok()?.replace('\\', "/");
    let path = path.trim_start_matches("./");
    let unsafe_path = path.is_empty()
        || path.starts_with('/')
        || path.contains(':')
        || path.ends_with('/')
        || path.bytes().any(|byte| byte.is_ascii_control())
        || path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..");
    (!unsafe_path).then(|| path.into())
}

#[cfg(test)]
mod tests;

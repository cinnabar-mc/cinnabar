//! Resource and behaviour packs a world carries in its own folder, where the dedicated server reads
//! them: pack folders under `resource_packs/` and `behavior_packs/`, listed in highest-priority-first
//! order by `world_resource_packs.json` and `world_behavior_packs.json`.

use std::{
    collections::HashSet,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

use launcher::local_worlds::packs::{PackKind, WorldPack, WorldPacks};
use resource_pack::{MAX_MANIFEST_BYTES, MAX_PACKS, PackSummary, summarize_manifest};
use serde_json::{Value, json};

use super::{
    store::Staging,
    unpack::{UnpackLimits, extract_archive},
    world::{WorldError, failed},
    write_private,
};

const MANIFEST: &str = "manifest.json";

/// The largest pack archive a world accepts. Mojang's limits are unverified, so this and the other
/// [`PACK_LIMITS`] only keep a malicious archive from filling the disk.
pub const MAX_PACK_ARCHIVE_BYTES: u64 = 8 << 30;

/// Bounds a pack archive before anything is written.
pub(super) const PACK_LIMITS: UnpackLimits = UnpackLimits {
    label: "pack file",
    refuse_links: true,
    max_entries: 100_000,
    max_file_bytes: MAX_PACK_ARCHIVE_BYTES,
    max_total_bytes: MAX_PACK_ARCHIVE_BYTES,
    min_ratio_sample: 4096,
    max_entry_ratio: 500.0,
    max_archive_ratio: 100.0,
};

/// Where the server looks for one kind of pack inside a world folder.
struct Files {
    folder: &'static str,
    list: &'static str,
}

fn files(kind: PackKind) -> Files {
    match kind {
        PackKind::Resource => Files {
            folder: "resource_packs",
            list: "world_resource_packs.json",
        },
        PackKind::Behaviour => Files {
            folder: "behavior_packs",
            list: "world_behavior_packs.json",
        },
    }
}

/// A pack the world folder holds a copy of.
struct Installed {
    dir: PathBuf,
    summary: PackSummary,
}

impl Installed {
    /// Whether this pack's manifest names `other` as a dependency.
    fn needs(&self, other: &Self) -> bool {
        self.summary.dependencies.contains(&other.summary.id)
    }
}

/// The packs of the world whose server folder is `level`.
pub(super) fn read(level: &Path) -> Result<WorldPacks, WorldError> {
    Ok(WorldPacks {
        resource: list(level, PackKind::Resource)?,
        behaviour: list(level, PackKind::Behaviour)?,
    })
}

/// Lists one kind in server order. Entries the world holds no copy of are marked external.
fn list(level: &Path, kind: PackKind) -> Result<Vec<WorldPack>, WorldError> {
    let installed = installed(level, kind)?;
    Ok(read_entries(level, kind)?
        .iter()
        .filter_map(|entry| {
            let (id, version) = identity(entry)?;
            let held = installed
                .iter()
                .find(|pack| pack.summary.id.to_string() == id && pack.summary.version == version);
            Some(match held {
                Some(pack) => world_pack(&pack.summary),
                None => WorldPack {
                    name: id.clone(),
                    id,
                    version,
                    description: String::new(),
                    external: true,
                },
            })
        })
        .collect())
}

/// The list entry for a pack the world holds a copy of.
fn world_pack(summary: &PackSummary) -> WorldPack {
    WorldPack {
        id: summary.id.to_string(),
        version: summary.version,
        name: summary.name.clone(),
        description: summary.description.clone(),
        external: false,
    }
}

/// Names the packs adding the archive at `source` would install as one list row, installing nothing.
pub(super) fn preview(
    kind: PackKind,
    source: &Path,
    staging: &Staging,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<WorldPack, WorldError> {
    let found = unpack(kind, source, staging, cancelled)?;
    let first = found
        .matching
        .first()
        .ok_or_else(|| WorldError::Rejected(format!("the file holds no {}", kind.noun())))?;
    let mut pack = world_pack(&first.summary);
    let matching = counted(found.matching.len(), kind);
    if !found.linked.is_empty() {
        let linked = counted(found.linked.len(), kind.other());
        pack.description = format!("This file holds {matching} and {linked}");
    } else if found.matching.len() > 1 {
        pack.description = format!("This file holds {matching}");
    }
    Ok(pack)
}

/// `count` packs of `kind`, in words.
fn counted(count: usize, kind: PackKind) -> String {
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {}{plural}", kind.noun())
}

/// Adds the packs of `kind` found in the archive at `source` to the front of the world's list,
/// replacing any pack with the same id and keeping the other fields of its old entry. Packs of the
/// other kind in the archive that an added pack depends on join their own list. A refused file
/// changes nothing. If one pack of a bundle fails to install, the packs installed before it are
/// still listed, so the lists never name a version whose folder was replaced.
pub(super) fn add(
    level: &Path,
    kind: PackKind,
    source: &Path,
    staging: &Staging,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<(), WorldError> {
    let bundle = unpack(kind, source, staging, cancelled)?;
    let entries = read_entries(level, kind)?;
    let linked_entries = read_entries(level, kind.other())?;
    add_listed(level, kind.other(), bundle.linked, linked_entries)?;
    add_listed(level, kind, bundle.matching, entries)
}

/// Installs `packs` in turn, each ahead of the last in `entries`, and saves that list.
fn add_listed(
    level: &Path,
    kind: PackKind,
    packs: Vec<Installed>,
    mut entries: Vec<Value>,
) -> Result<(), WorldError> {
    let mut ids = Vec::new();
    let mut outcome = Ok(());
    for pack in packs {
        if ids.contains(&pack.summary.id) {
            continue;
        }
        let id = pack.summary.id.to_string();
        if let Err(error) = install(level, kind, &pack) {
            outcome = Err(error);
            break;
        }
        ids.push(pack.summary.id);
        let mut entry = entries
            .iter()
            .position(|entry| identity(entry).is_some_and(|(held, _)| held == id))
            .map_or_else(|| json!({}), |at| entries.remove(at));
        entry["pack_id"] = json!(id);
        entry["version"] = json!(pack.summary.version);
        entries.insert(0, entry);
    }
    if !ids.is_empty() {
        write_entries(level, kind, &entries)?;
    }
    outcome
}

/// Moves the unpacked `pack` into the world's folder for `kind`, named by its id and replacing any
/// copy of the same id.
fn install(level: &Path, kind: PackKind, pack: &Installed) -> Result<(), WorldError> {
    let folder = level.join(files(kind).folder);
    fs::create_dir_all(&folder).map_err(|error| failed(format!("create pack folder: {error}")))?;
    // A same-id copy under any folder name would load twice.
    for old in installed(level, kind)?
        .into_iter()
        .filter(|old| old.summary.id == pack.summary.id)
    {
        remove_dir(&old.dir)?;
    }
    fs::rename(&pack.dir, folder.join(pack.summary.id.to_string()))
        .map_err(|error| failed(format!("install pack: {error}")))
}

/// Copies pack `id` of `kind` from a Bedrock game folder under `roots` into the world, for a list
/// entry the world holds no copy of, and points the entry at the copy's version. The copy matching
/// the entry's version wins, else the newest.
pub(super) fn find(
    level: &Path,
    kind: PackKind,
    id: &str,
    roots: &[PathBuf],
    staging: &Staging,
) -> Result<(), WorldError> {
    let mut entries = read_entries(level, kind)?;
    let (at, wanted) = entries
        .iter()
        .enumerate()
        .find_map(|(at, entry)| {
            let (held, version) = identity(entry)?;
            (held == id).then_some((at, version))
        })
        .ok_or(WorldError::NotFound)?;
    let mut copies = game_packs(roots, kind, id);
    copies.sort_by_key(|pack| (pack.summary.version == wanted, pack.summary.version));
    let Some(found) = copies.pop() else {
        return Err(WorldError::Rejected(format!(
            "no copy of this {} was found in Minecraft's pack folders",
            kind.noun()
        )));
    };
    let copy = Installed {
        dir: staging.unpacked().join("copy"),
        summary: found.summary,
    };
    copy_tree(&found.dir, &copy.dir)?;
    install(level, kind, &copy)?;
    entries[at]["version"] = json!(copy.summary.version);
    write_entries(level, kind, &entries)
}

/// The packs of `kind` with id `id` in the user-installed and development pack folders of the
/// Bedrock game folders `roots`.
fn game_packs(roots: &[PathBuf], kind: PackKind, id: &str) -> Vec<Installed> {
    let folder = files(kind).folder;
    roots
        .iter()
        .flat_map(|root| {
            [
                root.join(format!("development_{folder}")),
                root.join(folder),
            ]
        })
        .flat_map(|folder| pack_dirs(&folder).unwrap_or_default())
        .filter_map(|dir| {
            let summary = read_summary(&dir)?;
            let wanted = match kind {
                PackKind::Resource => summary.resources,
                PackKind::Behaviour => summary.behaviour,
            };
            (wanted && summary.id.to_string() == id).then_some(Installed { dir, summary })
        })
        .collect()
}

/// Copies the pack folder `source` to `destination`, within the archive limits and without
/// following or copying links.
fn copy_tree(source: &Path, destination: &Path) -> Result<(), WorldError> {
    const MAX_DEPTH: usize = 32;
    let too_big = || WorldError::Rejected("the pack folder is too large".to_owned());
    let (mut entries, mut bytes) = (0u64, 0u64);
    let mut pending = vec![(source.to_path_buf(), destination.to_path_buf(), 0)];
    while let Some((from, to, depth)) = pending.pop() {
        if depth > MAX_DEPTH {
            return Err(too_big());
        }
        fs::create_dir_all(&to).map_err(|error| failed(format!("copy pack: {error}")))?;
        let listing = fs::read_dir(&from).map_err(|error| failed(format!("copy pack: {error}")))?;
        for entry in listing {
            let entry = entry.map_err(|error| failed(format!("copy pack: {error}")))?;
            entries += 1;
            if entries > PACK_LIMITS.max_entries {
                return Err(too_big());
            }
            let kind = entry
                .file_type()
                .map_err(|error| failed(format!("copy pack: {error}")))?;
            let (path, target) = (entry.path(), to.join(entry.file_name()));
            if kind.is_dir() {
                pending.push((path, target, depth + 1));
            } else if kind.is_file() {
                bytes += entry
                    .metadata()
                    .map_err(|error| failed(format!("copy pack: {error}")))?
                    .len();
                if bytes > PACK_LIMITS.max_total_bytes {
                    return Err(too_big());
                }
                fs::copy(&path, &target).map_err(|error| failed(format!("copy pack: {error}")))?;
            } else {
                return Err(WorldError::Rejected(
                    "the pack folder contains a link".to_owned(),
                ));
            }
        }
    }
    Ok(())
}

/// The packs an archive contributes when it is added as one kind.
struct Bundle {
    /// The packs of the kind being added.
    matching: Vec<Installed>,
    /// Packs of the other kind that the matching ones depend on, directly or through each other.
    linked: Vec<Installed>,
}

/// Unpacks the archive at `source` into `staging` and returns what it contributes to `kind`,
/// naming the other tab when it holds only the other kind.
fn unpack(
    kind: PackKind,
    source: &Path,
    staging: &Staging,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<Bundle, WorldError> {
    if !is_pack_archive(source) {
        return Err(WorldError::Rejected(format!(
            "choose a {} archive (.mcpack, .mcaddon or .zip)",
            kind.noun()
        )));
    }
    let unpacked = staging.unpacked();
    let written = extract_archive(&unpacked, source, &PACK_LIMITS, cancelled)?;
    let mut candidates = pack_candidates(&unpacked)?;
    unpack_nested(&unpacked, written, &mut candidates, cancelled)?;
    let found = find_packs(candidates.dirs)?;
    let (matching, other): (Vec<_>, Vec<_>) = found.into_iter().partition(|pack| match kind {
        PackKind::Resource => pack.summary.resources,
        PackKind::Behaviour => pack.summary.behaviour,
    });
    if matching.is_empty() {
        let opposite = match kind {
            PackKind::Resource => PackKind::Behaviour,
            PackKind::Behaviour => PackKind::Resource,
        };
        return Err(WorldError::Rejected(if other.is_empty() {
            format!("the file holds no {}", kind.noun())
        } else {
            format!(
                "the file holds a {}; add it on the {}s tab",
                opposite.noun(),
                opposite.noun()
            )
        }));
    }
    let (mut linked, mut rest) = (Vec::new(), other);
    loop {
        let (needed, left): (Vec<_>, Vec<_>) = rest
            .into_iter()
            .partition(|pack| matching.iter().chain(&linked).any(|by| by.needs(pack)));
        rest = left;
        if needed.is_empty() {
            return Ok(Bundle { matching, linked });
        }
        linked.extend(needed);
    }
}

fn is_pack_archive(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            resource_pack::PACK_IMPORT_EXTENSIONS
                .iter()
                .any(|allowed| extension.eq_ignore_ascii_case(allowed))
        })
}

/// Removes pack `id` from the world's list of `kind`, deleting the copy the world holds. If a
/// copy cannot be deleted the pack stays listed, so the removal can be retried.
pub(super) fn remove(level: &Path, kind: PackKind, id: &str) -> Result<(), WorldError> {
    remove_with(level, kind, id, &remove_dir)
}

fn remove_with(
    level: &Path,
    kind: PackKind,
    id: &str,
    delete: &dyn Fn(&Path) -> Result<(), WorldError>,
) -> Result<(), WorldError> {
    let original = read_entries(level, kind)?;
    let mut entries = original.clone();
    entries.retain(|entry| !identity(entry).is_some_and(|(held, _)| held == id));
    if entries.len() == original.len() {
        return Err(WorldError::NotFound);
    }
    let held: Vec<_> = installed(level, kind)?
        .into_iter()
        .filter(|old| old.summary.id.to_string() == id)
        .collect();
    write_entries(level, kind, &entries)?;
    for old in held {
        if let Err(error) = delete(&old.dir) {
            // The pack is still on disk, so it stays listed; a failed restore is no worse than
            // the list the failed removal already published.
            let _ = write_entries(level, kind, &original);
            return Err(error);
        }
    }
    Ok(())
}

/// Moves pack `id` to index `to` of the world's list of `kind`.
pub(super) fn move_to(level: &Path, kind: PackKind, id: &str, to: usize) -> Result<(), WorldError> {
    let mut entries = read_entries(level, kind)?;
    let from = entries
        .iter()
        .position(|entry| identity(entry).is_some_and(|(held, _)| held == id))
        .ok_or(WorldError::NotFound)?;
    let entry = entries.remove(from);
    entries.insert(to.min(entries.len()), entry);
    write_entries(level, kind, &entries)
}

/// Reads the list file; a missing file is an empty list and a malformed one is refused, so a
/// hand-edited file is never overwritten.
fn read_entries(level: &Path, kind: PackKind) -> Result<Vec<Value>, WorldError> {
    let path = level.join(files(kind).list);
    let file = match fs::File::open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(failed(format!("read pack list: {error}"))),
    };
    let mut bytes = Vec::new();
    file.take(MAX_MANIFEST_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| failed(format!("read pack list: {error}")))?;
    let malformed = || WorldError::Rejected("the world's pack list cannot be read".to_owned());
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err(malformed());
    }
    let text = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
    match serde_json::from_slice::<Value>(text) {
        Ok(Value::Array(entries)) => Ok(entries),
        _ => Err(malformed()),
    }
}

fn write_entries(level: &Path, kind: PackKind, entries: &[Value]) -> Result<(), WorldError> {
    let path = level.join(files(kind).list);
    let temporary = path.with_extension("json.cinnabar");
    let bytes = serde_json::to_vec_pretty(entries)
        .map_err(|error| failed(format!("write pack list: {error}")))?;
    // A list `read_entries` would refuse must never be published: every later read would fail.
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err(WorldError::Rejected(
            "the world's pack list is too long to save".to_owned(),
        ));
    }
    write_private(&temporary, &bytes)
        .and_then(|()| fs::rename(&temporary, &path))
        .map_err(|error| failed(format!("write pack list: {error}")))
}

/// A list entry's lowercase pack id and version, if it names a pack.
fn identity(entry: &Value) -> Option<(String, [u32; 3])> {
    let id = entry["pack_id"].as_str()?.trim().to_ascii_lowercase();
    let parts = entry["version"].as_array()?;
    let mut version = [0; 3];
    if parts.len() != 3 {
        return None;
    }
    for (slot, part) in version.iter_mut().zip(parts) {
        *slot = u32::try_from(part.as_u64()?).ok()?;
    }
    Some((id, version))
}

/// The packs of `kind` the world folder holds. A folder that cannot be scanned is an error, not
/// an empty inventory, so a pack is never reported absent or installed twice.
fn installed(level: &Path, kind: PackKind) -> Result<Vec<Installed>, WorldError> {
    Ok(pack_dirs(&level.join(files(kind).folder))
        .map_err(|error| failed(format!("read pack folder: {error}")))?
        .into_iter()
        .filter_map(|dir| {
            let summary = read_summary(&dir)?;
            let wanted = match kind {
                PackKind::Resource => summary.resources,
                PackKind::Behaviour => summary.behaviour,
            };
            wanted.then_some(Installed { dir, summary })
        })
        .collect())
}

/// The pack folders directly under `folder`, never following links. A missing `folder` holds none;
/// any other failure to read it or one of its entries is reported.
fn pack_dirs(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut dirs = Vec::new();
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            dirs.push(entry.path());
        }
    }
    Ok(dirs)
}

fn read_summary(dir: &Path) -> Option<PackSummary> {
    let file = fs::File::open(dir.join(MANIFEST)).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_MANIFEST_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > MAX_MANIFEST_BYTES {
        return None;
    }
    summarize_manifest(&bytes).ok()
}

/// What an unpacked archive may hold packs in.
#[derive(Default)]
struct Candidates {
    /// Folders with a manifest.
    dirs: Vec<PathBuf>,
    /// Archives beside them, as add-ons ship one `.mcpack` per pack.
    archives: Vec<PathBuf>,
}

/// Looks for packs in `root` and the folders wrapped around them, in name order.
fn pack_candidates(root: &Path) -> Result<Candidates, WorldError> {
    const MAX_WRAPPERS: usize = 4;
    let unreadable = |error| failed(format!("read pack file: {error}"));
    let mut found = Candidates::default();
    let mut level = vec![root.to_path_buf()];
    for _ in 0..=MAX_WRAPPERS {
        let mut next = Vec::new();
        for dir in level {
            if dir.join(MANIFEST).is_file() {
                found.dirs.push(dir);
                continue;
            }
            next.extend(pack_dirs(&dir).map_err(unreadable)?);
            for entry in fs::read_dir(&dir).map_err(unreadable)? {
                let entry = entry.map_err(unreadable)?;
                if entry.file_type().map_err(unreadable)?.is_file()
                    && is_pack_archive(&entry.path())
                {
                    found.archives.push(entry.path());
                }
            }
        }
        next.sort();
        level = next;
    }
    found.archives.sort();
    Ok(found)
}

/// Unpacks the archives inside an add-on beside `unpacked` and adds their pack folders. They share
/// the outer archive's size limit, of which it already used `written`.
fn unpack_nested(
    unpacked: &Path,
    mut written: u64,
    candidates: &mut Candidates,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<(), WorldError> {
    if candidates.archives.len() > MAX_PACKS {
        return Err(too_many_packs());
    }
    for (index, archive) in candidates.archives.iter().enumerate() {
        let root = unpacked.with_file_name(format!("nested-{index}"));
        let limits = UnpackLimits {
            max_total_bytes: PACK_LIMITS.max_total_bytes.saturating_sub(written),
            ..PACK_LIMITS
        };
        written += extract_archive(&root, archive, &limits, cancelled)?;
        candidates.dirs.extend(pack_candidates(&root)?.dirs);
    }
    Ok(())
}

fn too_many_packs() -> WorldError {
    WorldError::Rejected(format!("the file holds more than {MAX_PACKS} packs"))
}

/// Reads the packs in `candidates`. Packs that others in the file depend on come first, so an
/// add-on's optional extras end up above the pack they change.
fn find_packs(candidates: Vec<PathBuf>) -> Result<Vec<Installed>, WorldError> {
    if candidates.len() > MAX_PACKS * 4 {
        return Err(too_many_packs());
    }
    let mut found: Vec<Installed> = candidates
        .into_iter()
        .filter_map(|dir| {
            let summary = read_summary(&dir)?;
            Some(Installed { dir, summary })
        })
        .collect();
    if found.len() > MAX_PACKS {
        return Err(too_many_packs());
    }
    if found.is_empty() {
        return Err(WorldError::Rejected(
            "the file holds no pack manifest".to_owned(),
        ));
    }
    // Extraction cannot create the same folder twice, so one id repeats only across folders.
    let mut seen = HashSet::new();
    found.retain(|pack| seen.insert((pack.summary.id, pack.summary.version)));
    let (needed, extras): (Vec<_>, Vec<_>) = {
        let needed: Vec<_> = found
            .iter()
            .map(|pack| found.iter().any(|by| by.needs(pack)))
            .collect();
        let mut needed = needed.into_iter();
        found.into_iter().partition(|_| needed.next() == Some(true))
    };
    Ok(needed.into_iter().chain(extras).collect())
}

fn remove_dir(dir: &Path) -> Result<(), WorldError> {
    fs::remove_dir_all(dir).map_err(|error| failed(format!("remove pack: {error}")))
}

#[cfg(test)]
#[path = "packs_tests.rs"]
mod tests;

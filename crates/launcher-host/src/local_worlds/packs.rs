//! Resource and behaviour packs a world carries in its own folder, where the dedicated server reads
//! them: pack folders under `resource_packs/` and `behavior_packs/`, listed in highest-priority-first
//! order by `world_resource_packs.json` and `world_behavior_packs.json`.

use std::{
    collections::HashSet,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

use launcher::local_worlds::packs::{
    PackContents, PackFile, PackKind, StagedPack, SubpackSelection, WorldPack, WorldPacks,
};
use resource_pack::{MAX_MANIFEST_BYTES, MAX_PACKS, PackSummary, summarize_manifest};
use serde_json::{Value, json};

use super::{
    import::MAC_METADATA_DIR,
    store::Staging,
    unpack::{UnpackLimits, extract_archive},
    world::{WorldError, failed},
};

mod metadata;
use metadata::{read_entries, write_entries};

const MANIFESTS: [&str; 2] = PackSummary::MANIFEST_NAMES;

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
    history: &'static str,
}

fn files(kind: PackKind) -> Files {
    match kind {
        PackKind::Resource => Files {
            folder: "resource_packs",
            list: "world_resource_packs.json",
            history: "world_resource_pack_history.json",
        },
        PackKind::Behaviour => Files {
            folder: "behavior_packs",
            list: "world_behavior_packs.json",
            history: "world_behavior_pack_history.json",
        },
    }
}

/// Where a world whose server folder is `level` holds pack `id` of `kind`.
pub(super) fn held_dir(level: &Path, kind: PackKind, id: &str) -> PathBuf {
    level.join(files(kind).folder).join(id)
}

/// Whether `path`, relative to a world folder, lies in one of its pack folders.
pub(super) fn is_pack_path(path: &Path) -> bool {
    PackKind::ALL
        .into_iter()
        .any(|kind| path.starts_with(files(kind).folder))
}

/// A pack folder and what its manifest declares.
#[derive(Clone)]
struct Installed {
    dir: PathBuf,
    summary: PackSummary,
}

impl Installed {
    /// Whether this pack's manifest names `other` as a dependency.
    fn needs(&self, other: &Self) -> bool {
        self.summary.dependencies.contains(&other.summary.id)
    }

    /// Whether the pack has a module of `kind`.
    fn is(&self, kind: PackKind) -> bool {
        match kind {
            PackKind::Resource => self.summary.resources,
            PackKind::Behaviour => self.summary.behaviour,
        }
    }

    /// Whether a world lists this pack and `other` together.
    fn shares_list_with(&self, other: &Self) -> bool {
        PackKind::ALL
            .into_iter()
            .any(|kind| self.is(kind) && other.is(kind))
    }

    /// Whether the list entry `entry` names this pack, at any version.
    fn is_named_by(&self, entry: &Value) -> bool {
        identity(entry).is_some_and(|(id, _)| id == self.summary.id.to_string())
    }
}

/// The packs of the world whose server folder is `level`.
pub(super) fn read(level: &Path) -> Result<WorldPacks, WorldError> {
    let mut requirements = Vec::new();
    let mut packs = WorldPacks {
        resource: rows(level, PackKind::Resource, &mut requirements)?,
        behaviour: rows(level, PackKind::Behaviour, &mut requirements)?,
        needs_beta_apis: requirements.iter().any(PackContents::needs_beta_apis),
    };
    let available = requirements
        .iter()
        .flat_map(|r| r.provided.iter().map(String::as_str))
        .collect();
    for (row, contents) in packs
        .resource
        .iter_mut()
        .chain(&mut packs.behaviour)
        .zip(&requirements)
    {
        contents.describe(row, &available);
    }
    Ok(packs)
}

/// Whether BDS has resource and behaviour packs to load, including external references.
/// An unreadable list warrants diagnostics even when the launcher cannot count it.
pub(super) fn active_lists(level: &Path) -> (bool, bool) {
    let active = |kind| !read_entries(level, kind).is_ok_and(|entries| entries.is_empty());
    (active(PackKind::Resource), active(PackKind::Behaviour))
}

/// Lists one kind in server order. Entries the world holds no copy of are marked external.
fn rows(
    level: &Path,
    kind: PackKind,
    requirements: &mut Vec<PackContents>,
) -> Result<Vec<WorldPack>, WorldError> {
    let installed = installed(level, kind)?;
    Ok(read_entries(level, kind)?
        .iter()
        .filter_map(|entry| {
            let (id, version) = identity(entry)?;
            let held = installed
                .iter()
                .find(|pack| pack.summary.id.to_string() == id && pack.summary.version == version);
            requirements.push(PackContents::collect(held.map(|pack| &pack.summary)));
            let mut row = match held {
                Some(pack) => world_pack(&pack.summary),
                None => WorldPack {
                    name: id.clone(),
                    id,
                    version,
                    description: String::new(),
                    subpacks: Vec::new(),
                    subpack: None,
                    external: true,
                },
            };
            row.subpack = entry["subpack"]
                .as_str()
                .filter(|name| !name.is_empty())
                .map(str::to_owned);
            Some(row)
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
        subpacks: summary.subpacks.clone(),
        subpack: None,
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
    let staged = stage(kind, source, staging, cancelled)?;
    let mut row = staged.pack;
    let provided = staged
        .contents
        .provided
        .iter()
        .map(String::as_str)
        .collect();
    staged.contents.describe(&mut row, &provided);
    Ok(row)
}

/// Reads one archive without installing it, keeping the identities needed by the create form.
pub(super) fn stage(
    kind: PackKind,
    source: &Path,
    staging: &Staging,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<StagedPack, WorldError> {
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
    let contents = PackContents::collect(
        found
            .matching
            .iter()
            .chain(&found.linked)
            .map(|p| &p.summary),
    );
    Ok(StagedPack {
        file: PackFile {
            kind,
            path: source.to_owned(),
            subpack: None,
        },
        pack,
        contents: Box::new(contents),
    })
}

/// `count` packs of `kind`, in words.
fn counted(count: usize, kind: PackKind) -> String {
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {}{plural}", kind.noun())
}

/// Adds the packs of `kind` found in the archive at `source` to the front of the world's list,
/// replacing any pack with the same id and keeping the other fields of its old entry. Packs of the
/// other kind in the archive join their own list, where an existing entry keeps its place.
/// A failure leaves the world as it was.
pub(super) fn add(
    level: &Path,
    kind: PackKind,
    source: &Path,
    staging: &Staging,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<(), WorldError> {
    let bundle = unpack(kind, source, staging, cancelled)?;
    let linked = Change::plan(level, kind.other(), bundle.linked, true)?;
    let matching = Change::plan(level, kind, bundle.matching, false)?;
    apply(level, &[linked, matching])
}

/// The packs to install for one of the world's lists, and that list before and after.
struct Change {
    kind: PackKind,
    packs: Vec<Installed>,
    before: Vec<Value>,
    after: Vec<Value>,
}

impl Change {
    /// Plans adding `packs`, given in install order, changing nothing yet. A `linked` pack came
    /// along with one the user chose, so it keeps its place in the list and never replaces a newer
    /// copy the world holds.
    fn plan(
        level: &Path,
        kind: PackKind,
        mut packs: Vec<Installed>,
        linked: bool,
    ) -> Result<Self, WorldError> {
        let mut seen = HashSet::new();
        packs.retain(|pack| seen.insert(pack.summary.id));
        let before = read_entries(level, kind)?;
        if linked {
            let held = installed(level, kind)?;
            for pack in &mut packs {
                let newest = held
                    .iter()
                    .filter(|held| held.summary.id == pack.summary.id)
                    .max_by_key(|held| held.summary.version);
                if let Some(newer) =
                    newest.filter(|held| held.summary.version > pack.summary.version)
                {
                    *pack = newer.clone();
                }
            }
        }
        let after = list_packs(before.clone(), &packs, linked);
        Ok(Self {
            kind,
            packs,
            before,
            after,
        })
    }
}

/// Lists `packs`, given in install order, at the front of `entries` with the last on top. With
/// `keep_place`, a pack already listed stays where it is and a new one goes below any listed pack
/// that needs it.
fn list_packs(mut entries: Vec<Value>, packs: &[Installed], keep_place: bool) -> Vec<Value> {
    let mut top = 0;
    for pack in packs.iter().rev() {
        let listed = entries.iter().position(|entry| pack.is_named_by(entry));
        let mut entry = listed.map_or_else(|| json!({}), |at| entries.remove(at));
        entry["pack_id"] = json!(pack.summary.id.to_string());
        entry["version"] = json!(pack.summary.version);
        // A hand-edited list may name the pack more than once.
        entries.retain(|other| !pack.is_named_by(other));
        let at = match listed {
            Some(at) if keep_place => at,
            _ => {
                let needs_it = |entry: &Value| {
                    packs
                        .iter()
                        .any(|by| by.needs(pack) && by.is_named_by(entry))
                };
                let below = entries
                    .iter()
                    .rposition(|entry| keep_place && needs_it(entry))
                    .map_or(top, |at| top.max(at + 1));
                top += usize::from(below == top);
                below
            }
        };
        entries.insert(at, entry);
    }
    metadata::omit_empty_subpacks(&mut entries);
    entries
}

/// Installs the packs of `changes` and saves their lists. A failure puts everything back.
fn apply(level: &Path, changes: &[Change]) -> Result<(), WorldError> {
    let documents = metadata::plan(level, changes)?;
    let mut moves = Moves::default();
    for change in changes {
        for pack in &change.packs {
            // A linked pack may already have a newer version in the world.
            if !pack.dir.starts_with(level) {
                moves.install(level, change.kind, pack)?;
            }
        }
    }
    metadata::publish(documents)?;
    moves.keep();
    Ok(())
}

/// The folder renames of a pack change, reversed when dropped unless kept.
#[derive(Default)]
struct Moves {
    done: Vec<(PathBuf, PathBuf)>,
    /// Where the copies being replaced wait.
    replaced: Vec<PathBuf>,
}

impl Moves {
    /// Renames `from` to `to`, to be reversed unless the change is kept.
    fn rename(&mut self, from: PathBuf, to: PathBuf) -> Result<(), WorldError> {
        fs::rename(&from, &to).map_err(|error| failed(format!("install pack: {error}")))?;
        self.done.push((from, to));
        Ok(())
    }

    /// Moves the unpacked `pack` into the world's folder for `kind`, named by its id. Copies of the
    /// same id, under any folder name, first move aside within that folder, where they still count
    /// as the world's copy if the launcher dies before the new one is in place.
    fn install(
        &mut self,
        level: &Path,
        kind: PackKind,
        pack: &Installed,
    ) -> Result<(), WorldError> {
        // BDS accepts either name, but clients may require manifest.json in the transfer.
        // Only the staged copy changes, never the source archive or Minecraft installation.
        let [primary, legacy] = MANIFESTS.map(|name| pack.dir.join(name));
        if kind == PackKind::Resource && !primary.exists() && legacy.is_file() {
            self.rename(legacy, primary)?;
        }
        let folder = level.join(files(kind).folder);
        fs::create_dir_all(&folder)
            .map_err(|error| failed(format!("create pack folder: {error}")))?;
        let id = pack.summary.id.to_string();
        let old = installed(level, kind)?
            .into_iter()
            .filter(|old| old.summary.id == pack.summary.id);
        let free = (0u32..)
            .map(|n| folder.join(format!("{id}.old{n}")))
            .filter(|path| !path.exists());
        for (old, aside) in old.zip(free) {
            self.rename(old.dir, aside.clone())?;
            self.replaced.push(aside);
        }
        self.rename(pack.dir.clone(), held_dir(level, kind, &id))
    }

    /// Makes the change final and deletes the copies it replaced.
    fn keep(mut self) {
        self.done.clear();
        for old in &self.replaced {
            // The pack's next change or removal takes a leftover with it.
            if let Err(error) = remove_dir(old) {
                tracing::warn!(%error, "could not delete a replaced pack");
            }
        }
    }
}

impl Drop for Moves {
    fn drop(&mut self) {
        for (from, to) in self.done.drain(..).rev() {
            let _ = fs::rename(to, from);
        }
    }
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
    let before = read_entries(level, kind)?;
    let wanted = before
        .iter()
        .find_map(|entry| identity(entry).filter(|(held, _)| held == id))
        .map(|(_, version)| version)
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
    let packs = vec![copy];
    let after = list_packs(before.clone(), &packs, true);
    apply(
        level,
        &[Change {
            kind,
            packs,
            before,
            after,
        }],
    )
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
            Some(Installed { dir, summary })
        })
        .filter(|pack| pack.is(kind) && pack.summary.id.to_string() == id)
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

/// The packs an archive contributes when it is added as one kind, each list in install order.
struct Bundle {
    /// The packs of the kind being added.
    matching: Vec<Installed>,
    /// All companion packs of the other kind, including independent overlays.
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
    let (matching, other): (Vec<_>, Vec<_>) = found
        .into_iter()
        .filter(|pack| pack.is(kind) || pack.is(kind.other()))
        .partition(|pack| pack.is(kind));
    if matching.is_empty() {
        return Err(WorldError::Rejected(if other.is_empty() {
            format!("the file holds no {}", kind.noun())
        } else {
            let opposite = kind.other().noun();
            format!("the file holds a {opposite}; add it on the {opposite}s tab")
        }));
    }
    Ok(Bundle {
        matching,
        linked: other,
    })
}

/// Marks the pack at `from` and every pack of `found` that `follow` leads to from it, directly or
/// through others.
fn reach(
    found: &[Installed],
    from: usize,
    follow: impl Fn(&Installed, &Installed) -> bool,
) -> Vec<bool> {
    let mut reached = vec![false; found.len()];
    let mut pending = vec![from];
    while let Some(at) = pending.pop() {
        if !std::mem::replace(&mut reached[at], true) {
            pending.extend((0..found.len()).filter(|&other| follow(&found[at], &found[other])));
        }
    }
    reached
}

/// Puts `found` in install order: each pack after those of its kind it depends on, then the packs
/// nothing depends on, so an add-on's optional extras end up above the pack they change. Packs
/// that depend on each other, or not on one another at all, keep their given order.
fn in_install_order(found: Vec<Installed>) -> Vec<Installed> {
    let rank = |at: usize| {
        let needed = (0..found.len()).any(|by| by != at && found[by].needs(&found[at]));
        // A pack reaches all that its dependencies reach and itself, so it ranks after them.
        if needed {
            reach(&found, at, |by, other| {
                by.needs(other) && by.shares_list_with(other)
            })
            .into_iter()
            .filter(|reached| *reached)
            .count()
        } else {
            usize::MAX
        }
    };
    let ranks: Vec<_> = (0..found.len()).map(rank).collect();
    let mut ranked: Vec<_> = ranks.into_iter().zip(found).collect();
    ranked.sort_by_key(|(rank, _)| *rank);
    ranked.into_iter().map(|(_, pack)| pack).collect()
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
    write_entries(level, kind, entries)?;
    for old in held {
        if let Err(error) = delete(&old.dir) {
            // The pack is still on disk, so it stays listed; a failed restore is no worse than
            // the list the failed removal already published.
            let _ = write_entries(level, kind, original);
            return Err(error);
        }
    }
    Ok(())
}

/// Lists pack `id`, already in its [`held_dir`], ahead of the world's others of `kind`. A list
/// that names this version keeps the player's order.
pub(super) fn list_held(
    level: &Path,
    kind: PackKind,
    id: &str,
    version: [u32; 3],
) -> Result<(), WorldError> {
    let mut entries = read_entries(level, kind)?;
    let names = |entry: &Value| identity(entry).filter(|(named, _)| named == id);
    if entries
        .iter()
        .filter_map(names)
        .any(|(_, listed)| listed == version)
    {
        return Ok(());
    }
    entries.retain(|entry| names(entry).is_none());
    entries.insert(0, json!({ "pack_id": id, "version": version }));
    write_entries(level, kind, entries)
}

/// Changes only the named pack's selection, validating it against the installed version.
pub(super) fn select_subpack(
    level: &Path,
    kind: PackKind,
    selection: &SubpackSelection,
) -> Result<(), WorldError> {
    let mut entries = read_entries(level, kind)?;
    let (entry, version) = entries
        .iter_mut()
        .find_map(|entry| {
            let (id, version) = identity(entry)?;
            (id == selection.pack).then_some((entry, version))
        })
        .ok_or(WorldError::NotFound)?;
    let pack = installed(level, kind)?
        .into_iter()
        .find(|pack| pack.is_named_by(entry) && pack.summary.version == version)
        .ok_or(WorldError::NotFound)?;
    if let Some(folder) = &selection.folder {
        if !pack
            .summary
            .subpacks
            .iter()
            .any(|variant| &variant.folder == folder)
        {
            return Err(WorldError::Rejected("the pack has no such subpack".into()));
        }
        entry["subpack"] = json!(folder);
    } else {
        entry.as_object_mut().unwrap().remove("subpack");
    }
    write_entries(level, kind, entries)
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
    write_entries(level, kind, entries)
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
            Some(Installed { dir, summary })
        })
        .filter(|pack| pack.is(kind))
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

/// Prefers the current header when a legacy pack also contains a fallback.
fn manifest_path(dir: &Path) -> Option<PathBuf> {
    MANIFESTS
        .iter()
        .map(|name| dir.join(name))
        .find(|path| path.is_file())
}

/// Reads a bounded manifest from an installed or staged folder.
fn read_summary(dir: &Path) -> Option<PackSummary> {
    let file = fs::File::open(manifest_path(dir)?).ok()?;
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

/// Looks for packs in `root` and the folders wrapped around them, in name order. Finder's metadata
/// folder is skipped: it holds a `._` file named like each real one.
fn pack_candidates(root: &Path) -> Result<Candidates, WorldError> {
    const MAX_WRAPPERS: usize = 4;
    let unreadable = |error| failed(format!("read pack file: {error}"));
    let mut found = Candidates::default();
    let mut level = vec![root.to_path_buf()];
    for _ in 0..=MAX_WRAPPERS {
        let mut next = Vec::new();
        for dir in level {
            if manifest_path(&dir).is_some() {
                found.dirs.push(dir);
                continue;
            }
            let mut inner = pack_dirs(&dir).map_err(unreadable)?;
            inner.retain(|dir| dir.file_name().is_none_or(|name| name != MAC_METADATA_DIR));
            next.append(&mut inner);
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

/// Reads the packs in `candidates`, in install order.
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
    Ok(in_install_order(found))
}

fn remove_dir(dir: &Path) -> Result<(), WorldError> {
    fs::remove_dir_all(dir).map_err(|error| failed(format!("remove pack: {error}")))
}

#[cfg(test)]
#[path = "packs_tests.rs"]
mod tests;

//! Installed global packs and an editable, highest-priority-first selection.

use crate::{
    AdmissionError, MAX_PACKS, PackSetting, PreparedImport, SettingControl, SettingEdit,
    ValidatedPackStack, manifest::Version, parser::validate_loose_files, subpacks as tiers,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};
use uuid::Uuid;

mod storage;

const CATALOG_FILE: &str = "global_packs.json";
const MAX_CATALOG_BYTES: usize = 16 * 1024 * 1024;

/// One manifest-declared resolution or memory option.
#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
pub struct Subpack {
    pub folder: String,
    pub name: String,
    pub memory_tier: u32,
}

/// Display metadata for an installed, unencrypted resource pack.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct InstalledPack {
    pub id: Uuid,
    pub version: [u32; 3],
    pub name: String,
    pub description: String,
    pub min_engine_version: Option<[u32; 3]>,
    pub subpacks: Vec<Subpack>,
    #[serde(default)]
    pub revision: u64,
}

impl InstalledPack {
    /// Formats the numeric manifest version for archive filenames.
    pub(crate) fn version_text(&self) -> String {
        self.version.map(|part| part.to_string()).join(".")
    }

    /// Derives a safe archive filename exclusively from parsed identity fields.
    pub(crate) fn filename(&self) -> String {
        if self.revision == 0 {
            format!("{}-{}.mcpack", self.id, self.version_text())
        } else {
            format!(
                "{}-{}-{}.mcpack",
                self.id,
                self.version_text(),
                self.revision
            )
        }
    }
}

type Settings = std::collections::BTreeMap<String, Value>;

/// An optional settings value of the wrong type leaves the pack selection intact.
fn read_settings<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Settings, D::Error> {
    Ok(serde_json::from_value(Value::deserialize(d)?).unwrap_or_default())
}

/// A selected pack; list index zero has the highest priority.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ActivePack {
    #[serde(default, deserialize_with = "read_settings")]
    #[serde(skip_serializing_if = "Settings::is_empty")]
    pub settings: Settings,
    pub id: Uuid,
    #[serde(default)]
    pub subpack: String,
    #[serde(default)]
    pub revision: u64,
}

/// Independent outcomes from a resource pack or add-on bundle import.
#[derive(Debug, Default)]
pub struct ImportReport {
    pub imported: Vec<InstalledPack>,
    pub skipped_behavior: usize,
    /// Names of behavior packs and world-scoped resources left for the world editor.
    pub world_packs: Vec<String>,
    pub rejected: Vec<String>,
}

impl ImportReport {
    /// Explains where to apply the parts of an add-on that Global Resources cannot install.
    pub fn world_pack_guidance(&self) -> String {
        let mut messages = Vec::new();
        if self.skipped_behavior != 0 {
            messages.push(format!("Behaviour packs ({}) apply per world. Import them in Edit World → Behaviour packs.", self.skipped_behavior));
        }
        let resources = self.world_packs.len().saturating_sub(self.skipped_behavior);
        if resources != 0 {
            messages.push(format!(
                "Import world-only resource packs ({resources}) in Edit World → Resource packs."
            ));
        }
        messages.join(" ")
    }
}

#[derive(Debug, thiserror::Error)]
pub enum LibraryError {
    #[error("resource-pack storage: {0}")]
    Io(#[from] std::io::Error),
    #[error("resource-pack catalog is malformed: {0}")]
    Catalog(#[from] serde_json::Error),
    #[error("pack JSON is malformed: {0}")]
    PackJson(serde_json::Error),
    #[error("{path}: {source}")]
    PackFile {
        path: String,
        source: Box<LibraryError>,
    },
    #[error(transparent)]
    Admission(#[from] AdmissionError),
    #[error(transparent)]
    JavaPack(java_resource_pack::TranslateError),
    #[error("encrypted or password-protected packs are unsupported")]
    Encrypted,
    #[error("open a supported resource-pack archive")]
    UnsupportedExtension,
    #[error("pack is not installed or not active")]
    UnknownPack,
    #[error("system packs cannot be used in Global Resources")]
    SystemPack,
    #[error("pack requires a newer game version")]
    NewerEngine,
    #[error("installed resource-pack catalog exceeds its storage limit")]
    CatalogTooLarge,
}

#[derive(Clone, Default, Deserialize, Serialize)]
struct Catalog {
    #[serde(default)]
    available: Vec<InstalledPack>,
    #[serde(default)]
    active: Vec<ActivePack>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    inactive: Vec<ActivePack>,
    #[serde(default)]
    retained: Vec<InstalledPack>,
    #[serde(default)]
    restore: Vec<ActivePack>,
    #[serde(default)]
    next_revision: u64,
}

/// Disk-backed library. Selection edits are staged until `apply` succeeds.
pub struct GlobalPackLibrary {
    root: PathBuf,
    engine_version: [u32; 3],
    catalog: Catalog,
    active: Vec<ActivePack>,
    memory_tier: u32,
    missing: Vec<String>,
}

impl GlobalPackLibrary {
    /// The installed engine version used for pack compatibility checks and import previews.
    pub fn engine_version(&self) -> [u32; 3] {
        self.engine_version
    }
    /// Opens install-owned pack storage without touching the base carriers.
    pub fn open(root: impl Into<PathBuf>, engine_version: [u32; 3]) -> Result<Self, LibraryError> {
        let root = root.into();
        let path = root.join(CATALOG_FILE);
        let mut catalog: Catalog = if path.exists() {
            serde_json::from_slice(&read_bounded(&path, MAX_CATALOG_BYTES)?)?
        } else {
            Catalog::default()
        };
        let missing = storage::forget_missing(&root, &mut catalog);
        if catalog.active.len() > MAX_PACKS {
            return Err(AdmissionError::TooManyPacks.into());
        }
        let active = catalog.active.clone();
        Ok(Self {
            root,
            engine_version,
            catalog,
            active,
            memory_tier: 0,
            missing,
        })
    }

    /// Names the packs this open removed because their archives no longer exist.
    pub fn missing_packs(&self) -> &[String] {
        &self.missing
    }

    /// Sets vanilla's memory tier for newly activated packs; manual selections remain intact.
    pub fn set_device_memory(&mut self, bytes: u64) {
        self.memory_tier = tiers::device_memory_tier(bytes);
    }

    /// Reports the tier used to warn about unsupported manual choices.
    pub fn device_memory_tier(&self) -> u32 {
        self.memory_tier
    }

    /// Resolves the immutable archive version referenced by a selection.
    pub fn metadata(&self, active: &ActivePack) -> Option<&InstalledPack> {
        self.catalog
            .available
            .iter()
            .chain(&self.catalog.retained)
            .find(|pack| pack.id == active.id && pack.revision == active.revision)
    }

    /// Lists installed resource packs, including active packs.
    pub fn available(&self) -> &[InstalledPack] {
        &self.catalog.available
    }

    /// Lists the staged selection, highest priority first.
    pub fn active(&self) -> &[ActivePack] {
        &self.active
    }

    /// Imports independently valid resource halves; behavior halves are skipped. A folder, such
    /// as a dropped unpacked Bedrock or Java pack, goes through the same validation as an archive.
    pub fn import(&mut self, path: &Path) -> Result<ImportReport, LibraryError> {
        self.import_prepared(crate::prepare_import(path)?)
    }

    /// Installs exactly the bytes validated during preview, using ordinary catalog limits.
    pub fn import_prepared(
        &mut self,
        prepared: crate::PreparedImport,
    ) -> Result<ImportReport, LibraryError> {
        let crate::PreparedImport {
            mut report,
            archives,
        } = prepared;
        report.imported.clear();
        if archives.is_empty() {
            return Ok(report);
        }
        let mut candidate = self.catalog.clone();
        let mut accepted = Vec::new();
        for (mut metadata, bytes) in archives {
            candidate.next_revision = candidate
                .next_revision
                .checked_add(1)
                .ok_or(LibraryError::CatalogTooLarge)?;
            metadata.revision = candidate.next_revision;
            if let Some(previous) = candidate
                .available
                .iter()
                .find(|pack| pack.id == metadata.id)
            {
                candidate.retained.push(previous.clone());
            }
            candidate.available.retain(|pack| pack.id != metadata.id);
            candidate.available.push(metadata.clone());
            accepted.push((metadata, bytes));
        }
        let catalog_bytes = encode_catalog(&candidate)?;
        for (metadata, bytes) in accepted {
            atomic_write(&self.root.join(metadata.filename()), &bytes)?;
            report.imported.push(metadata);
        }
        atomic_write(&self.root.join(CATALOG_FILE), &catalog_bytes)?;
        self.catalog = candidate;
        for active in &mut self.active {
            if let Some(pack) = self
                .catalog
                .available
                .iter()
                .find(|pack| pack.id == active.id)
            {
                active.revision = pack.revision;
                if !pack
                    .subpacks
                    .iter()
                    .any(|pack| pack.folder == active.subpack)
                {
                    active.subpack = tiers::select(&pack.subpacks, self.memory_tier).to_owned();
                }
            }
        }
        Ok(report)
    }

    /// Stages an installed selection and returns its validated stack without deleting archives.
    pub fn stage_selection(
        &mut self,
        selection: &[ActivePack],
    ) -> Result<Arc<ValidatedPackStack>, LibraryError> {
        if selection.len() > MAX_PACKS {
            return Err(AdmissionError::TooManyPacks.into());
        }
        let mut seen = std::collections::HashSet::new();
        for active in selection {
            if !seen.insert(active.id) {
                return Err(AdmissionError::DuplicatePack.into());
            }
            self.metadata(active).ok_or(LibraryError::UnknownPack)?;
        }
        let old = std::mem::replace(&mut self.active, selection.to_vec());
        match self.preview() {
            Ok(stack) => Ok(stack),
            Err(error) => {
                self.active = old;
                Err(error)
            }
        }
    }

    /// Reads an installed pack's controls and icon without activating its overlays.
    pub fn pack_preview(
        &self,
        metadata: &InstalledPack,
    ) -> Result<crate::ValidatedPack, LibraryError> {
        let bytes = read_bounded(
            &self.root.join(metadata.filename()),
            PreparedImport::MAX_SOURCE_BYTES,
        )?;
        Ok(validate_loose_files(
            metadata.id,
            Version(metadata.version),
            bytes,
        )?)
    }

    /// Adds a pack at the top of the staged stack, without duplicating it.
    pub fn activate(&mut self, id: Uuid) -> Result<(), LibraryError> {
        let pack = self
            .catalog
            .available
            .iter()
            .find(|pack| pack.id == id)
            .ok_or(LibraryError::UnknownPack)?;
        if pack
            .min_engine_version
            .is_some_and(|minimum| minimum > self.engine_version)
        {
            return Err(LibraryError::NewerEngine);
        }
        if self.active.iter().any(|pack| pack.id == id) {
            return Ok(());
        }
        if self.active.len() >= MAX_PACKS {
            return Err(AdmissionError::TooManyPacks.into());
        }
        let mut saved = self.catalog.active.iter().chain(&self.catalog.inactive);
        let settings = saved.find(|p| p.id == id).map(|p| p.settings.clone());
        self.active.insert(
            0,
            ActivePack {
                settings: settings.unwrap_or_default(),
                id,
                subpack: tiers::select(&pack.subpacks, self.memory_tier).to_owned(),
                revision: pack.revision,
            },
        );
        Ok(())
    }

    /// Removes a pack from the staged stack, retaining its installed archive.
    pub fn deactivate(&mut self, id: Uuid) {
        self.active.retain(|pack| pack.id != id);
    }

    /// Moves an active pack to a clamped, highest-priority-first list index.
    pub fn move_pack(&mut self, id: Uuid, index: usize) -> Result<(), LibraryError> {
        let old = self
            .active
            .iter()
            .position(|pack| pack.id == id)
            .ok_or(LibraryError::UnknownPack)?;
        let pack = self.active.remove(old);
        self.active.insert(index.min(self.active.len()), pack);
        Ok(())
    }

    /// Stages an edit alongside the pack's variant until the stack is applied.
    pub fn edit_setting(&mut self, index: usize, setting: &PackSetting, edit: SettingEdit) {
        let Some(active) = self.active.get_mut(index) else {
            return;
        };
        let next = match (setting.resolved(active), edit) {
            (SettingControl::Toggle { value }, SettingEdit::Toggle) => Value::Bool(!value),
            (
                SettingControl::Slider {
                    min, max, value, ..
                },
                edit,
            ) => {
                let next = match edit {
                    SettingEdit::Slide { value_bits } => {
                        let value = f32::from_bits(value_bits);
                        if !value.is_finite() {
                            return;
                        }
                        value
                    }
                    SettingEdit::Toggle | SettingEdit::Step(0) => return,
                    SettingEdit::Step(direction) => {
                        setting.definition.step_slider(value, direction)
                    }
                };
                Value::from(next.clamp(min, max))
            }
            _ => return,
        };
        active.settings.insert(setting.name.clone(), next);
        if setting.resolved(active) == setting.definition {
            active.settings.remove(&setting.name);
        }
    }

    /// Selects a declared subpack; an empty folder selects the root resources.
    pub fn select_subpack(&mut self, id: Uuid, folder: &str) -> Result<(), LibraryError> {
        let active = self
            .active
            .iter()
            .find(|pack| pack.id == id)
            .ok_or(LibraryError::UnknownPack)?;
        let pack = self.metadata(active).ok_or(LibraryError::UnknownPack)?;
        if !folder.is_empty() && !pack.subpacks.iter().any(|subpack| subpack.folder == folder) {
            return Err(AdmissionError::InvalidSubpack.into());
        }
        let selection = self
            .active
            .iter_mut()
            .find(|pack| pack.id == id)
            .ok_or(LibraryError::UnknownPack)?;
        selection.subpack = folder.to_owned();
        Ok(())
    }

    /// Validates and persists a selection when no later runtime publication is required.
    pub fn apply(&mut self) -> Result<Arc<ValidatedPackStack>, LibraryError> {
        let stack = self.preview()?;
        self.commit_selection(&self.active.clone())?;
        Ok(stack)
    }

    /// Validates staged archives on the caller's worker without persisting pending changes.
    pub fn preview(&mut self) -> Result<Arc<ValidatedPackStack>, LibraryError> {
        self.preview_selection(&self.active, &[])
    }

    /// Validates installed and previewed archives together without changing storage or selection.
    pub fn preview_selection(
        &self,
        selection: &[ActivePack],
        imports: &[crate::PreparedImport],
    ) -> Result<Arc<ValidatedPackStack>, LibraryError> {
        if selection.len() > MAX_PACKS {
            return Err(AdmissionError::TooManyPacks.into());
        }
        let mut seen = std::collections::HashSet::new();
        let caches = crate::parser::AdmissionCaches::default();
        let mut installed = std::collections::HashMap::new();
        for pack in self.catalog.available.iter().chain(&self.catalog.retained) {
            installed.entry((pack.id, pack.revision)).or_insert(pack);
        }
        let mut previews = std::collections::HashMap::new();
        for source in imports.iter().flat_map(|import| &import.archives) {
            previews
                .entry((source.0.id, source.0.revision))
                .or_insert(source);
        }
        let mut packs = Vec::with_capacity(selection.len());
        let (mut entries, mut declared) = (0, 0);
        for active in selection.iter().rev() {
            if !seen.insert(active.id) {
                return Err(AdmissionError::DuplicatePack.into());
            }
            let key = (active.id, active.revision);
            let prepared = previews.get(&key).copied();
            let metadata = installed
                .get(&key)
                .copied()
                .or_else(|| prepared.map(|(pack, _)| pack))
                .ok_or(LibraryError::UnknownPack)?;
            if metadata
                .min_engine_version
                .is_some_and(|minimum| minimum > self.engine_version)
            {
                return Err(LibraryError::NewerEngine);
            }
            let bytes = if let Some((_, bytes)) = prepared {
                bytes.clone()
            } else {
                match read_bounded(
                    &self.root.join(metadata.filename()),
                    PreparedImport::MAX_SOURCE_BYTES,
                ) {
                    Ok(bytes) => bytes,
                    // Bedrock ignores a configured pack it cannot find; the others still apply.
                    Err(LibraryError::Io(error))
                        if error.kind() == std::io::ErrorKind::NotFound =>
                    {
                        continue;
                    }
                    Err(error) => return Err(error),
                }
            };
            let (mut pack, _) = crate::parser::validate_archive_parts_cached(
                active.id,
                &active.subpack,
                bytes,
                None,
                None,
                caches.after(entries, declared),
                crate::manifest::IdentityPolicy::Manifest(Version(metadata.version)),
            )?;
            if !active.settings.is_empty() {
                for setting in Arc::make_mut(&mut pack.settings) {
                    setting.control = setting.resolved(active);
                }
            }
            entries += pack.entry_count();
            declared += pack.declared_bytes;
            packs.push(pack);
        }
        Ok(Arc::new(ValidatedPackStack {
            packs: packs.into_boxed_slice(),
            rejections: Box::default(),
            fingerprint: Default::default(),
        }))
    }

    /// Persists an acknowledged runtime selection without changing newer staged edits.
    pub fn commit_selection(&mut self, selection: &[ActivePack]) -> Result<(), LibraryError> {
        if selection.len() > MAX_PACKS {
            return Err(AdmissionError::TooManyPacks.into());
        }
        let mut selection = selection.to_vec();
        let mut seen = std::collections::HashSet::new();
        for active in &mut selection {
            if !seen.insert(active.id) {
                return Err(AdmissionError::DuplicatePack.into());
            }
            let pack = self.metadata(active).ok_or(LibraryError::UnknownPack)?;
            if !active.subpack.is_empty()
                && !pack
                    .subpacks
                    .iter()
                    .any(|subpack| subpack.folder == active.subpack)
            {
                active.subpack.clear();
            }
        }
        let mut candidate = self.catalog.clone();
        candidate.inactive.append(&mut candidate.active);
        candidate
            .inactive
            .retain(|p| !p.settings.is_empty() && !seen.contains(&p.id));
        candidate.active.clone_from(&selection);
        atomic_write(&self.root.join(CATALOG_FILE), &encode_catalog(&candidate)?)?;
        self.catalog = candidate;
        if selection == self.active {
            storage::prune(&self.root, &mut self.catalog)?;
        }
        Ok(())
    }

    /// Atomically publishes catalog changes while retaining the last applied selection.
    fn persist(&self) -> Result<(), LibraryError> {
        atomic_write(
            &self.root.join(CATALOG_FILE),
            &encode_catalog(&self.catalog)?,
        )
    }
}

/// Applies the same catalog bound before publication and on the next startup read.
fn encode_catalog(catalog: &Catalog) -> Result<Vec<u8>, LibraryError> {
    let bytes = serde_json::to_vec_pretty(catalog)?;
    if bytes.len() > MAX_CATALOG_BYTES {
        return Err(LibraryError::CatalogTooLarge);
    }
    Ok(bytes)
}

/// Caps reads before allocating, including files that grow during the read.
pub(crate) fn read_bounded(path: &Path, limit: usize) -> Result<Vec<u8>, LibraryError> {
    let file = fs::File::open(path)?;
    if file.metadata()?.len() > limit as u64 {
        return Err(AdmissionError::ArchiveTooLarge.into());
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(AdmissionError::ArchiveTooLarge.into());
    }
    Ok(bytes)
}

/// Uses a sibling temporary file so readers see either complete version.
fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), LibraryError> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut file = fs::File::create(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(&temporary, path)?;
    Ok(())
}

#[cfg(test)]
mod tests;

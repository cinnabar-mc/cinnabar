//! Bounded import of ordinary pack archives, resource halves of add-on bundles and Java Edition
//! resource packs, which are translated into Bedrock packs first.

use pack_json::parse_jsonc;

use crate::{
    AdmissionError, MAX_DECLARED_BYTES_PER_PACK, MAX_MANIFEST_BYTES, MAX_PACKS,
    library::{ImportReport, InstalledPack, LibraryError},
    manifest::{Version, manifest_identity, read_manifest},
    parser::{
        MANIFEST_NAMES, canonical_path, import_file_limit, is_regular_file, prepare_zip_bytes,
        validate_archive_parts,
    },
};
use serde_json::Value;
use std::{
    collections::HashSet,
    io::{Cursor, Read},
    path::Path,
};
use zip::{CompressionMethod, ZipArchive, ZipWriter};

mod cached;
pub use cached::{CachedPackMetadata, cached_pack_metadata};
mod directory;
mod java;
mod selection;
pub use selection::{
    GlobalSelectionEntry, ParsedGlobalSelection, merge_global_selection, parse_global_selection,
};

type ImportedArchives = Vec<(InstalledPack, Vec<u8>)>;

/// Validated bytes held between preview and confirmation, without installing anything.
#[derive(Debug)]
pub struct PreparedImport {
    pub report: ImportReport,
    pub(crate) archives: ImportedArchives,
}

impl PreparedImport {
    /// A local pack or add-on can occupy the full per-pack admission budget on disk.
    pub const MAX_SOURCE_BYTES: usize = MAX_DECLARED_BYTES_PER_PACK as usize;
    /// Retained local archives share the stack budget, including during profile preview.
    pub const MAX_PREVIEW_BYTES: usize = crate::MAX_DECLARED_BYTES_PER_STACK as usize;

    /// The archive memory retained by this preview, for the host's aggregate bound.
    pub fn archive_bytes(&self) -> usize {
        self.archives.iter().map(|(_, bytes)| bytes.len()).sum()
    }

    /// Splits validated resource halves after the caller has recorded the bundle diagnostics.
    pub fn into_resource_packs(self) -> impl Iterator<Item = Self> {
        self.archives.into_iter().map(|(metadata, bytes)| Self {
            report: ImportReport {
                imported: vec![metadata.clone()],
                ..Default::default()
            },
            archives: vec![(metadata, bytes)],
        })
    }
}

/// Reads an explicit user pack path and validates it through the ordinary import pipeline.
pub fn prepare_import(path: &Path) -> Result<PreparedImport, LibraryError> {
    let metadata = std::fs::symlink_metadata(path)?;
    let bytes = if metadata.is_dir() && !metadata.file_type().is_symlink() {
        directory::archive(path)?
    } else if metadata.is_file() && !metadata.file_type().is_symlink() && is_pack_import_path(path)
    {
        crate::library::read_bounded(path, PreparedImport::MAX_SOURCE_BYTES)?
    } else {
        return Err(LibraryError::UnsupportedExtension);
    };
    let (mut report, archives) = Bundle::global().read(bytes, path)?;
    report.imported = archives
        .iter()
        .map(|(metadata, _)| metadata.clone())
        .collect();
    Ok(PreparedImport { report, archives })
}

/// Pack archive extensions accepted by file-open, drag-and-drop, and native pickers.
pub const PACK_IMPORT_EXTENSIONS: [&str; 3] = ["mcpack", "mcaddon", "zip"];

/// Recognizes file-open and drop targets without attempting archive reads.
pub fn is_pack_import_path(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|extension| {
            PACK_IMPORT_EXTENSIONS
                .iter()
                .any(|allowed| extension.eq_ignore_ascii_case(allowed))
        })
}

/// Reads each pack separately so a behavior or malformed half cannot hide a valid resource half.
pub(crate) fn read_import(
    bytes: Vec<u8>,
    source: &Path,
) -> Result<(ImportReport, ImportedArchives), LibraryError> {
    Bundle::default().read(bytes, source)
}

/// Tracks admission across all the archives of a single import.
#[derive(Default)]
struct Bundle {
    global: bool,
    report: ImportReport,
    imported: ImportedArchives,
    nested_bytes: usize,
    retained_bytes: usize,
}

impl Bundle {
    /// Session packs can use world resources. Only global imports filter them out.
    fn global() -> Self {
        Self {
            global: true,
            ..Self::default()
        }
    }

    /// Labels errors with the selected file and keeps nested failures local to each member.
    fn read(
        mut self,
        bytes: Vec<u8>,
        source: &Path,
    ) -> Result<(ImportReport, ImportedArchives), LibraryError> {
        let name = source
            .file_name()
            .unwrap_or(source.as_os_str())
            .to_string_lossy();
        self.read_bundle(bytes, &name, 0)
            .map_err(|error| file_error(&name, error))?;
        Ok((self.report, self.imported))
    }

    /// Allows a ZIP wrapper around an add-on of pack archives, without extracting files.
    fn read_bundle(
        &mut self,
        mut bytes: Vec<u8>,
        source: &str,
        depth: usize,
    ) -> Result<(), LibraryError> {
        let source_limit = if self.global {
            PreparedImport::MAX_SOURCE_BYTES
        } else {
            crate::MAX_ARCHIVE_BYTES
        };
        let total_limit = if self.global {
            PreparedImport::MAX_PREVIEW_BYTES
        } else {
            crate::MAX_STACK_ARCHIVE_BYTES
        };
        if bytes.len() > source_limit {
            return Err(AdmissionError::ArchiveTooLarge.into());
        }
        prepare_zip_bytes(&mut bytes)?;
        let mut archive =
            ZipArchive::new(Cursor::new(bytes)).map_err(|_| AdmissionError::MalformedZip)?;
        let paths = index_archive(&mut archive)?;
        let roots = paths
            .iter()
            .filter_map(|(_, path)| {
                let (root, name) = path
                    .rsplit_once('/')
                    .map_or(("", path.as_str()), |(root, name)| {
                        (&path[..root.len() + 1], name)
                    });
                MANIFEST_NAMES.contains(&name).then(|| root.to_owned())
            })
            .collect::<HashSet<_>>();
        // A Java pack is one more candidate: its outcome never hides nested sibling archives.
        let java_root = roots.is_empty().then(|| java::root(&paths)).flatten();
        if let Some(root) = &java_root {
            let result = java::translate(&mut archive, &paths, root, source)
                .and_then(|translated| self.read_bundle(translated, source, depth + 1));
            if let Err(error) = result {
                self.report.rejected.push(format!("{source}: {error}"));
            }
        }
        let java_assets = java_root.map(|root| format!("{root}assets/"));
        let mut roots = roots.into_iter().collect::<Vec<_>>();
        roots.sort();
        if roots.len() > MAX_PACKS {
            return Err(AdmissionError::TooManyPacks.into());
        }
        for root in &roots {
            if self.imported.len() >= MAX_PACKS {
                return Err(AdmissionError::TooManyPacks.into());
            }
            let result = read_candidate(&mut archive, &paths, root, &roots, self.global);
            match result {
                Ok(Candidate::Resource(pack, bytes)) => {
                    self.retained_bytes = self
                        .retained_bytes
                        .checked_add(bytes.len())
                        .filter(|&total| total <= total_limit)
                        .ok_or(AdmissionError::StackArchiveTooLarge)?;
                    self.imported.push((pack, bytes));
                }
                Ok(Candidate::Behavior(name)) => {
                    self.report.skipped_behavior += 1;
                    self.report.world_packs.push(name);
                }
                Ok(Candidate::World(name)) => self.report.world_packs.push(name),
                Err(error) => self.report.rejected.push(format!("{source}: {error}")),
            }
        }
        let mut found = !roots.is_empty() || java_assets.is_some();
        if depth < 2 {
            for (index, path) in &paths {
                if roots.iter().any(|root| path.starts_with(root))
                    || java_assets
                        .as_ref()
                        .is_some_and(|assets| path.starts_with(assets))
                    || !is_pack_import_path(Path::new(path))
                {
                    continue;
                }
                found = true;
                let nested_source = format!("{source}/{path}");
                let remaining = total_limit - self.nested_bytes;
                let limit = remaining.min(source_limit);
                let result = read_entry(&mut archive, *index, limit as u64).and_then(|bytes| {
                    self.nested_bytes += bytes.len();
                    self.read_bundle(bytes, &nested_source, depth + 1)
                });
                if let Err(error) = result {
                    self.report
                        .rejected
                        .push(format!("{nested_source}: {error}"));
                }
            }
        }
        if !found {
            return Err(AdmissionError::MissingManifest.into());
        }
        Ok(())
    }
}

/// A nested pack can use the same archive budget as one opened directly.
pub(super) fn member_limit(path: &str) -> u64 {
    if is_pack_import_path(Path::new(path)) {
        PreparedImport::MAX_SOURCE_BYTES as u64
    } else {
        import_file_limit(path)
    }
}

/// Rejects encrypted ZIPs and bounds every declared entry before reading payloads.
fn index_archive(
    archive: &mut ZipArchive<Cursor<Vec<u8>>>,
) -> Result<Vec<(usize, String)>, LibraryError> {
    let mut paths = Vec::new();
    let mut seen = HashSet::new();
    let mut declared = 0u64;
    for index in 0..archive.len() {
        let file = archive
            .by_index_raw(index)
            .map_err(|_| AdmissionError::MalformedZip)?;
        if file.encrypted() {
            return Err(LibraryError::Encrypted);
        }
        declared = declared
            .checked_add(file.size())
            .filter(|size| *size <= MAX_DECLARED_BYTES_PER_PACK)
            .ok_or(AdmissionError::DeclaredSizeTooLarge)?;
        let Some(path) = canonical_path(file.name_raw()) else {
            continue;
        };
        if file.is_dir()
            || !is_regular_file(file.unix_mode())
            || file.size() > member_limit(&path)
            || !matches!(
                file.compression(),
                CompressionMethod::Stored | CompressionMethod::Deflated
            )
            || !seen.insert(path.to_ascii_lowercase())
        {
            continue;
        }
        paths.push((index, path.into()));
    }
    Ok(paths)
}

/// Only the resource packs eligible for this import need archive storage.
enum Candidate {
    Resource(InstalledPack, Vec<u8>),
    Behavior(String),
    World(String),
}

/// Re-roots a candidate archive by copying compressed entries, then reuses server admission.
fn read_candidate(
    archive: &mut ZipArchive<Cursor<Vec<u8>>>,
    paths: &[(usize, String)],
    root: &str,
    roots: &[String],
    global: bool,
) -> Result<Candidate, LibraryError> {
    let (manifest_name, manifest_index) = MANIFEST_NAMES
        .into_iter()
        .find_map(|name| {
            paths
                .iter()
                .find(|(_, path)| path == &format!("{root}{name}"))
                .map(|(index, _)| (name, *index))
        })
        .ok_or(AdmissionError::MissingManifest)?;
    let manifest_path = format!("{root}{manifest_name}");
    let manifest = read_entry(archive, manifest_index, MAX_MANIFEST_BYTES as u64)
        .map_err(|error| file_error(&manifest_path, error))?;
    let document: Value = parse_jsonc(&manifest)
        .map_err(|error| file_error(&manifest_path, LibraryError::PackJson(error)))?;
    let header = &document["header"];
    let Some(mut metadata) =
        read_metadata(&manifest, &document).map_err(|error| file_error(&manifest_path, error))?
    else {
        return Ok(Candidate::Behavior(
            header["name"]
                .as_str()
                .unwrap_or("Behaviour pack")
                .to_owned(),
        ));
    };
    if global {
        match header["pack_scope"].as_str() {
            Some("world") => return Ok(Candidate::World(metadata.name)),
            Some("system") => return Err(file_error(&manifest_path, LibraryError::SystemPack)),
            _ => {}
        }
    }
    if let Some((index, path)) = paths
        .iter()
        .find(|(_, path)| path == &format!("{root}contents.json"))
    {
        let result = read_entry(archive, *index, MAX_MANIFEST_BYTES as u64)
            .and_then(|bytes| reject_encrypted_index(&bytes));
        result.map_err(|error| file_error(path, error))?;
    }
    let mut writer = ZipWriter::new(directory::BoundedArchive::default());
    for (index, path) in paths {
        let Some(relative) = path.strip_prefix(root) else {
            continue;
        };
        if roots
            .iter()
            .any(|other| other != root && other.starts_with(root) && path.starts_with(other))
        {
            continue;
        }
        let file = archive
            .by_index_raw(*index)
            .map_err(|_| AdmissionError::MalformedZip)?;
        // Dropping the root can turn a container path into an ordinary file.
        if file.size() > import_file_limit(relative) {
            continue;
        }
        writer
            .raw_copy_file_rename(file, relative)
            .map_err(|_| AdmissionError::MalformedZip)?;
    }
    let bytes = writer
        .finish()
        .map_err(|_| AdmissionError::MalformedZip)?
        .into_inner();
    let (validated, _) = validate_archive_parts(
        metadata.id,
        Version(metadata.version),
        "",
        bytes,
        None,
        None,
    )
    .map_err(|error| file_error(&manifest_path, error.into()))?;
    if let Ok(Some(language)) =
        validated.read_file_with_limit("texts/en_US.lang", MAX_MANIFEST_BYTES as u64)
    {
        localize_metadata(&mut metadata, &language);
    }
    let bytes = validated.archive_bytes();
    drop(validated);
    Ok(Candidate::Resource(
        metadata,
        std::sync::Arc::unwrap_or_clone(bytes),
    ))
}

/// Accepts content-only indexes but never requests or derives marketplace keys.
fn reject_encrypted_index(bytes: &[u8]) -> Result<(), LibraryError> {
    let root: Value = parse_jsonc(bytes).map_err(|_| LibraryError::Encrypted)?;
    if root["content"].as_array().is_some_and(|entries| {
        entries
            .iter()
            .any(|entry| entry["key"].as_str().is_some_and(|key| !key.is_empty()))
    }) {
        return Err(LibraryError::Encrypted);
    }
    Ok(())
}

/// Reads manifest display fields after the shared identity/module validation.
fn read_metadata(bytes: &[u8], root: &Value) -> Result<Option<InstalledPack>, LibraryError> {
    let (id, Version(version)) = manifest_identity(bytes, root)?;
    if root["modules"].as_array().is_some_and(|modules| {
        !modules.iter().any(|module| module["type"] == "resources")
            && modules
                .iter()
                .any(|module| module["type"] == "data" || module["type"] == "script")
    }) {
        return Ok(None);
    }
    let header = &root["header"];
    let manifest = read_manifest(bytes, id, Version(version))?;
    let min_engine_version = if header["min_engine_version"].is_null() {
        None
    } else {
        Some(
            Version::from_value(&header["min_engine_version"])
                .ok_or(AdmissionError::InvalidVersion)?
                .0,
        )
    };
    Ok(Some(InstalledPack {
        id,
        version,
        name: header["name"].as_str().unwrap_or("Resource pack").into(),
        description: header["description"].as_str().unwrap_or_default().into(),
        min_engine_version,
        subpacks: manifest.subpacks,
        revision: 0,
    }))
}

/// Adds the source file to an import failure without changing its underlying reason.
fn file_error(path: &str, source: LibraryError) -> LibraryError {
    LibraryError::PackFile {
        path: path.to_owned(),
        source: Box::new(source),
    }
}

/// Enforces the actual inflated size as well as the ZIP directory's size.
fn read_entry(
    archive: &mut ZipArchive<Cursor<Vec<u8>>>,
    index: usize,
    limit: u64,
) -> Result<Vec<u8>, LibraryError> {
    let mut file = archive
        .by_index(index)
        .map_err(|_| AdmissionError::InvalidFileData)?;
    let declared = file.size();
    if declared > limit {
        return Err(AdmissionError::FileTooLarge.into());
    }
    let mut bytes = Vec::new();
    file.by_ref().take(declared + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != declared {
        return Err(AdmissionError::InvalidFileData.into());
    }
    Ok(bytes)
}

/// Resolves the pack name and description against the English fallback translations.
fn localize_metadata(metadata: &mut InstalledPack, bytes: &[u8]) {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return;
    };
    let (name_key, description_key) = (metadata.name.clone(), metadata.description.clone());
    for line in text.trim_start_matches('\u{feff}').lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value
            .split_once("##")
            .map_or(value, |(text, _)| text)
            .trim();
        if key.trim() == name_key {
            metadata.name = value.to_owned();
        }
        if key.trim() == description_key {
            metadata.description = value.to_owned();
        }
    }
}

//! Bounded skin-pack parsing without extracting archive paths onto disk.

use crate::dressing_room::SkinModel;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    io::{Cursor, Read},
    sync::Arc,
};
use zip::ZipArchive;

mod animation;
pub mod picked;

/// Combined decoded base skins and animated texture strips in one library.
pub const MAX_IMPORTED_PIXEL_BYTES: usize = 256 * 1024 * 1024;
pub const MAX_IMPORTED_SKINS: usize =
    MAX_IMPORTED_PIXEL_BYTES / (render_api::MAX_CLASSIC_SKIN_SIDE.pow(2) * 4);
/// Geometry without an explicit minimum engine version uses Bedrock's default.
use render_api::DEFAULT_SKIN_GEOMETRY_ENGINE_VERSION;

/// Original image bytes and validated model inputs for one declared skin.
#[derive(Debug)]
pub struct SkinPackEntry {
    pub name: String,
    pub png: Vec<u8>,
    /// A single animated skin and its dependencies, independent of the original archive.
    pub animated_pack: Option<Vec<u8>>,
    pub model: SkinModel,
    pub geometry: Option<Arc<render_api::SkinGeometrySource>>,
    pub engine_version: Arc<str>,
}

#[derive(Debug, thiserror::Error)]
pub enum SkinImportError {
    #[error("The skin pack is malformed or has unsafe or duplicate paths.")]
    Archive,
    #[error("The skin pack exceeds the import size or file limit.")]
    TooLarge,
    #[error("The skin pack lists {0} skins, but a library holds at most {max}.", max = MAX_IMPORTED_SKINS)]
    TooManySkins(usize),
    #[error("The skin pack is missing a required file.")]
    MissingFile,
    #[error("The skin pack metadata could not be read.")]
    Metadata,
    #[error("The skin model is missing, malformed, ambiguous, or exceeds the renderer's limits.")]
    Geometry,
    #[error("The skin pack does not contain the named model.")]
    MissingGeometry,
    #[error("The skin animation has invalid metadata or texture frames.")]
    Animation,
    #[error("Only free skin-pack entries can be imported.")]
    Unsupported,
}

#[derive(Deserialize)]
struct Catalog {
    skins: Vec<Entry>,
}
#[derive(Deserialize, Serialize)]
struct Entry {
    localization_name: String,
    texture: String,
    geometry: Value,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    animations: Value,
    #[serde(flatten)]
    fields: serde_json::Map<String, Value>,
}

/// Reads every declared free skin, rejecting the entire import before any files are persisted.
pub fn parse_skin_pack(bytes: &[u8]) -> Result<Vec<SkinPackEntry>, SkinImportError> {
    SkinPackReader::new(bytes)?.collect()
}

/// A validated archive whose entries can be decoded separately between browser frames.
pub struct SkinPackReader<T: AsRef<[u8]>> {
    zip: ZipArchive<Cursor<T>>,
    paths: HashMap<String, usize>,
    entries: std::vec::IntoIter<Entry>,
    root: String,
    data: Option<Vec<u8>>,
    engine_version: Arc<str>,
    retained: usize,
    manifest: Vec<u8>,
}

impl<T: AsRef<[u8]>> SkinPackReader<T> {
    /// Validates archive framing and metadata before decompressing individual skins.
    pub fn new(bytes: T) -> Result<Self, SkinImportError> {
        if bytes.as_ref().len() > resource_pack::MAX_ARCHIVE_BYTES {
            return Err(SkinImportError::TooLarge);
        }
        let mut zip = ZipArchive::new(Cursor::new(bytes)).map_err(|_| SkinImportError::Archive)?;
        if zip.len() > resource_pack::MAX_ENTRIES_PER_PACK {
            return Err(SkinImportError::TooLarge);
        }
        let mut paths = HashMap::new();
        let mut total = 0u64;
        for index in 0..zip.len() {
            let file = zip
                .by_index_raw(index)
                .map_err(|_| SkinImportError::Archive)?;
            let name = file.name();
            if file.is_dir() {
                continue;
            }
            if !safe_path(name)
                || paths.insert(name.to_ascii_lowercase(), index).is_some()
                || file.encrypted()
                || file.is_symlink()
            {
                return Err(SkinImportError::Archive);
            }
            total = total
                .checked_add(file.size())
                .ok_or(SkinImportError::TooLarge)?;
            if file.size() > resource_pack::MAX_FILE_BYTES
                || total > resource_pack::MAX_DECLARED_BYTES_PER_PACK
            {
                return Err(SkinImportError::TooLarge);
            }
        }
        let mut catalogs = paths
            .keys()
            .filter(|path| path.as_str() == "skins.json" || path.ends_with("/skins.json"));
        let catalog_path = catalogs.next().ok_or(SkinImportError::Metadata)?;
        if catalogs.next().is_some() {
            return Err(SkinImportError::Metadata);
        }
        let root = catalog_path
            .strip_suffix("skins.json")
            .ok_or(SkinImportError::Metadata)?
            .to_owned();
        let manifest = read(
            &mut zip,
            &paths,
            &format!("{root}manifest.json"),
            resource_pack::MAX_MANIFEST_BYTES,
        )?;
        let manifest: serde_json::Value =
            serde_json::from_slice(&manifest).map_err(|_| SkinImportError::Metadata)?;
        let modules = manifest
            .get("modules")
            .and_then(|v| v.as_array())
            .ok_or(SkinImportError::Metadata)?;
        if modules.is_empty()
            || modules
                .iter()
                .any(|v| v.get("type").and_then(|v| v.as_str()) != Some("skin_pack"))
        {
            return Err(SkinImportError::Unsupported);
        }
        let engine_version = engine_version(&manifest)?;
        let mut saved = serde_json::json!({"modules":[{"type":"skin_pack"}]});
        if let Some(version) = manifest.pointer("/header/min_engine_version") {
            saved["header"]["min_engine_version"] = version.clone();
        }
        let catalog = read(
            &mut zip,
            &paths,
            catalog_path,
            render_api::MAX_SKIN_GEOMETRY_SOURCE_BYTES,
        )?;
        let catalog: Catalog =
            serde_json::from_slice(&catalog).map_err(|_| SkinImportError::Metadata)?;
        if catalog.skins.is_empty() {
            return Err(SkinImportError::Metadata);
        }
        if catalog.skins.len() > MAX_IMPORTED_SKINS {
            return Err(SkinImportError::TooManySkins(catalog.skins.len()));
        }
        let geometry_path = format!("{root}geometry.json");
        let data = if paths.contains_key(&geometry_path) {
            Some(read(
                &mut zip,
                &paths,
                &geometry_path,
                render_api::MAX_SKIN_GEOMETRY_SOURCE_BYTES,
            )?)
        } else {
            None
        };

        Ok(Self {
            zip,
            paths,
            entries: catalog.skins.into_iter(),
            root,
            data,
            engine_version,
            retained: 0,
            manifest: saved.to_string().into_bytes(),
        })
    }

    /// Validates one declared skin and bounds the aggregate retained input bytes.
    fn read_entry(&mut self, entry: Entry) -> Result<SkinPackEntry, SkinImportError> {
        let root = &self.root;
        if entry.kind != "free" {
            return Err(SkinImportError::Unsupported);
        }
        if !safe_path(&entry.texture) || !entry.texture.to_ascii_lowercase().ends_with(".png") {
            return Err(SkinImportError::Archive);
        }
        if entry.localization_name.trim().is_empty()
            || entry.localization_name.chars().any(char::is_control)
            || entry.localization_name.len() > crate::dressing_room::MAX_SKIN_NAME_BYTES
        {
            return Err(SkinImportError::Metadata);
        }
        let name = entry
            .geometry
            .get("default")
            .unwrap_or(&entry.geometry)
            .as_str()
            .ok_or(SkinImportError::Geometry)?;
        let model = match name {
            name if name == SkinModel::Classic.geometry() => SkinModel::Classic,
            name if name == SkinModel::Slim.geometry() => SkinModel::Slim,
            _ => SkinModel::Custom,
        };
        let geometry = match &self.data {
            Some(data) => match parse_skin_geometry(data, Some(name)) {
                Ok(geometry) => Some(geometry),
                Err(SkinImportError::MissingGeometry) if model != SkinModel::Custom => None,
                Err(error) => return Err(error),
            },
            None if model != SkinModel::Custom => None,
            None => return Err(SkinImportError::MissingFile),
        };
        let model = if geometry.is_some() {
            SkinModel::Custom
        } else {
            model
        };
        let png = read(
            &mut self.zip,
            &self.paths,
            &format!("{root}{}", entry.texture),
            resource_pack::MAX_INLINE_TEXTURE_BYTES as usize,
        )?;
        let (geometry, animated_pack) = animation::prepare(
            &entry,
            geometry,
            self.data.as_deref(),
            &self.manifest,
            &png,
            |path| {
                read(
                    &mut self.zip,
                    &self.paths,
                    &format!("{root}{path}"),
                    resource_pack::MAX_INLINE_TEXTURE_BYTES as usize,
                )
            },
        )?;
        // The archive already contains the PNG and geometry. Bound decoded strips too.
        let decoded = png.len() + geometry.as_ref().map_or(0, |source| source.byte_len());
        let encoded = animated_pack.as_ref().map_or(0, Vec::len);
        self.retained = self
            .retained
            .checked_add(decoded.max(encoded))
            .ok_or(SkinImportError::TooLarge)?;
        if self.retained > resource_pack::MAX_ARCHIVE_BYTES {
            return Err(SkinImportError::TooLarge);
        }
        Ok(SkinPackEntry {
            name: entry.localization_name,
            animated_pack,
            png,
            model,
            geometry,
            engine_version: self.engine_version.clone(),
        })
    }
}

impl<T: AsRef<[u8]>> Iterator for SkinPackReader<T> {
    type Item = Result<SkinPackEntry, SkinImportError>;
    /// Reads at most one declared skin, allowing the caller to yield between entries.
    fn next(&mut self) -> Option<Self::Item> {
        let entry = self.entries.next()?;
        let result = self.read_entry(entry);
        if result.is_err() {
            self.entries = Vec::new().into_iter();
        }
        Some(result)
    }
}

/// Validates an explicit geometry identifier, or the sole model in a loose JSON file.
pub fn parse_skin_geometry(
    bytes: &[u8],
    identifier: Option<&str>,
) -> Result<Arc<render_api::SkinGeometrySource>, SkinImportError> {
    if bytes.len() > render_api::MAX_SKIN_GEOMETRY_SOURCE_BYTES {
        return Err(SkinImportError::TooLarge);
    }
    let data = std::str::from_utf8(bytes).map_err(|_| SkinImportError::Geometry)?;
    let root: serde_json::Value =
        serde_json::from_str(data).map_err(|_| SkinImportError::Geometry)?;
    let mut names = Vec::new();
    if let Some(models) = root.get("minecraft:geometry").and_then(|v| v.as_array()) {
        for model in models {
            names.push(
                model
                    .get("description")
                    .and_then(|v| v.get("identifier"))
                    .and_then(|v| v.as_str())
                    .ok_or(SkinImportError::Geometry)?,
            );
        }
    } else if let Some(root) = root.as_object() {
        names.extend(
            root.keys()
                .filter(|name| name.starts_with("geometry."))
                .map(String::as_str),
        );
    }
    let name = match identifier {
        Some(name)
            if names.iter().any(|candidate| {
                candidate.eq_ignore_ascii_case(name)
                    || candidate
                        .split(':')
                        .next()
                        .is_some_and(|candidate| candidate.eq_ignore_ascii_case(name))
            }) =>
        {
            name
        }
        None if names.len() == 1 => names[0]
            .split(':')
            .next()
            .ok_or(SkinImportError::Geometry)?,
        Some(_) => return Err(SkinImportError::MissingGeometry),
        None => return Err(SkinImportError::Geometry),
    };
    if !name.starts_with("geometry.") || name.chars().any(char::is_control) {
        return Err(SkinImportError::Geometry);
    }
    let patch = serde_json::json!({"geometry":{"default":name}}).to_string();
    if patch.len() + bytes.len() > render_api::MAX_SKIN_GEOMETRY_SOURCE_BYTES {
        return Err(SkinImportError::TooLarge);
    }
    let model = assets::parse_skin_geometry(&patch, data)
        .map_err(|_| SkinImportError::Geometry)?
        .ok_or(SkinImportError::Geometry)?;
    if model
        .bones
        .iter()
        .all(|bone| bone.cubes.is_empty() && !bone.has_polygons())
    {
        return Err(SkinImportError::Geometry);
    }
    Ok(Arc::new(render_api::SkinGeometrySource {
        resource_patch: patch.into(),
        geometry_data: data.into(),
        animations: Arc::from([]),
    }))
}

/// Accepts relative ZIP paths consistently on Windows and Unix.
fn safe_path(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= resource_pack::MAX_PATH_BYTES
        && !name.contains(['\\', ':'])
        && !name.chars().any(char::is_control)
        && name.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

/// Uses the same case-insensitive index that rejected duplicates before decompression.
fn read<T: AsRef<[u8]>>(
    zip: &mut ZipArchive<Cursor<T>>,
    paths: &HashMap<String, usize>,
    path: &str,
    limit: usize,
) -> Result<Vec<u8>, SkinImportError> {
    let index = paths
        .get(&path.to_ascii_lowercase())
        .ok_or(SkinImportError::MissingFile)?;
    let file = zip.by_index(*index).map_err(|_| SkinImportError::Archive)?;
    if file.size() > limit as u64 {
        return Err(SkinImportError::TooLarge);
    }
    let expected = file.size();
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| SkinImportError::Archive)?;
    if bytes.len() > limit {
        return Err(SkinImportError::TooLarge);
    }
    if bytes.len() as u64 != expected {
        return Err(SkinImportError::Archive);
    }
    Ok(bytes)
}

/// Keeps the manifest's minimum engine version separate from the geometry schema version.
fn engine_version(manifest: &serde_json::Value) -> Result<Arc<str>, SkinImportError> {
    let Some(version) = manifest
        .get("header")
        .and_then(|v| v.get("min_engine_version"))
    else {
        return Ok(DEFAULT_SKIN_GEOMETRY_ENGINE_VERSION.into());
    };
    let numbers = version
        .as_array()
        .filter(|v| v.len() == 3)
        .ok_or(SkinImportError::Metadata)?;
    let numbers = numbers
        .iter()
        .map(|v| {
            v.as_u64()
                .filter(|v| *v <= u16::MAX as u64)
                .ok_or(SkinImportError::Metadata)
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(format!("{}.{}.{}", numbers[0], numbers[1], numbers[2]).into())
}

#[cfg(test)]
mod tests;

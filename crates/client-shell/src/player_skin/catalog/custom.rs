//! Validated custom inputs and immutable private files for the skin catalog.
use launcher::skin_import::{self, SkinPackEntry};
use {super::*, launcher::install_layout::InstallLayout};

/// Explicitly picked companions can live in separate document-provider directories.
#[cfg(any(test, not(target_arch = "wasm32")))]
pub(crate) fn import_picked(
    layout: &InstallLayout,
    view: &mut DressingRoomView,
    sources: &[impl AsRef<Path>],
) -> Result<(), String> {
    use skin_import::{SkinImportError, picked};

    let hint = "Choose one .mcpack or a skin PNG and its matching .json or .geo.json file.";
    let pair = match sources {
        [] => return Ok(()),
        [source] => return import(layout, view, source.as_ref()),
        [first, second] => [first.as_ref(), second.as_ref()],
        _ => return Err(hint.into()),
    };
    let mut files = Vec::with_capacity(pair.len());
    for path in pair {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or(hint)?;
        let bytes = match path.extension() {
            Some(ext) if ext.eq_ignore_ascii_case("png") => png_bytes(path)?,
            Some(ext) if ext.eq_ignore_ascii_case("json") => {
                read_bounded(path, render_api::MAX_SKIN_GEOMETRY_SOURCE_BYTES as u64)?
            }
            _ => return Err(hint.into()),
        };
        files.push(picked::PickedFile {
            name: name.to_owned(),
            bytes,
        });
    }
    let entry = picked::loose(files).map_err(|error| match error {
        SkinImportError::MissingFile | SkinImportError::Metadata => hint.to_owned(),
        _ => error.to_string(),
    })?;
    import_entries(layout, view, vec![entry])
}

/// Imports a loose PNG and sibling JSON, or every skin declared by a skin-pack archive.
pub fn import(
    layout: &InstallLayout,
    view: &mut DressingRoomView,
    source: &Path,
) -> Result<(), String> {
    let entries = if source
        .extension()
        .is_some_and(|v| v.eq_ignore_ascii_case("mcpack"))
    {
        skin_import::parse_skin_pack(&read_bounded(
            source,
            resource_pack::MAX_ARCHIVE_BYTES as u64,
        )?)
        .map_err(|error| error.to_string())?
    } else {
        let png = if source
            .extension()
            .is_some_and(|v| v.eq_ignore_ascii_case("json"))
        {
            let stem = source
                .file_stem()
                .and_then(|v| v.to_str())
                .ok_or("Choose a skin PNG and its geometry JSON.")?;
            source.with_file_name(format!("{}.png", stem.strip_suffix(".geo").unwrap_or(stem)))
        } else {
            source.to_owned()
        };
        let geometry_paths = [png.with_extension("json"), png.with_extension("geo.json")];
        let paths: Vec<_> = geometry_paths.iter().filter(|path| path.exists()).collect();
        if paths.len() > 1 {
            return Err("The skin has multiple geometry files. Keep one matching JSON file or import a skin pack.".to_owned());
        }
        let geometry_path = paths.first().copied().unwrap_or(&geometry_paths[0]);
        let geometry = if geometry_path.exists() {
            Some(
                skin_import::parse_skin_geometry(
                    &read_bounded(
                        geometry_path,
                        render_api::MAX_SKIN_GEOMETRY_SOURCE_BYTES as u64,
                    )?,
                    None,
                )
                .map_err(|error| error.to_string())?,
            )
        } else {
            None
        };
        vec![SkinPackEntry {
            animated_pack: None,
            name: png
                .file_stem()
                .and_then(|v| v.to_str())
                .unwrap_or("Imported skin")
                .to_owned(),
            png: png_bytes(&png)?,
            model: if geometry.is_some() {
                SkinModel::Custom
            } else {
                SkinModel::Classic
            },
            geometry,
            engine_version: render_api::DEFAULT_SKIN_GEOMETRY_ENGINE_VERSION.into(),
        }]
    };
    import_entries(layout, view, entries)
}

/// Publishes the selection only after every new file and the catalog have been saved.
fn import_entries(
    layout: &InstallLayout,
    view: &mut DressingRoomView,
    entries: Vec<SkinPackEntry>,
) -> Result<(), String> {
    let mut library = Additions::new(view);
    let mut files = Vec::new();
    let result: Result<DressingRoomView, String> = (|| {
        let directory = layout.dressing_room_dir();
        fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
        for input in entries {
            let PreparedSkin { file, mut entry } =
                prepare_entry(input, |model| geometry_for_view(layout, view, model))?;
            if !library.admit(&entry)? {
                continue;
            }
            let path = directory.join(&entry.path);
            write_new(&path, &file, &mut files)?;
            if entry.model == SkinModel::Custom && !is_pack(&entry.path) {
                let geometry = entry.skin.geometry.as_ref().unwrap();
                write_new(
                    &path.with_extension("json"),
                    geometry.geometry_data.as_bytes(),
                    &mut files,
                )?;
            }
            entry.path = path.to_string_lossy().into_owned();
            library.push(entry);
        }
        let next = library.finish(view);
        save(layout, &next)?;
        Ok(next)
    })();
    match result {
        Ok(next) => {
            *view = next;
            Ok(())
        }
        Err(error) => {
            for path in files {
                let _ = fs::remove_file(path);
            }
            Err(error)
        }
    }
}

/// A library being extended, which replaces the view only once the whole import succeeds.
pub(super) struct Additions {
    skins: Vec<DressingRoomSkin>,
    selected: Option<usize>,
    /// Imported skins the library held before this import.
    held: usize,
    imported: usize,
    pixels: usize,
}

impl Additions {
    /// Starts from the skins and selection of `view`.
    pub(super) fn new(view: &DressingRoomView) -> Self {
        let held = view.skins.iter().filter(|entry| entry.imported).count();
        Self {
            skins: view.skins.to_vec(),
            selected: view.selected,
            held,
            imported: held,
            pixels: view
                .skins
                .iter()
                .filter(|entry| entry.imported)
                .map(|entry| pixel_bytes(&entry.skin))
                .sum(),
        }
    }

    /// Whether to add skin `id`: one already in the library is selected instead.
    pub(super) fn admit(&mut self, candidate: &DressingRoomSkin) -> Result<bool, String> {
        if let Some(index) = self.skins.iter().position(|entry| entry.id == candidate.id) {
            self.selected = Some(index);
            return Ok(false);
        }
        if self.imported < MAX_IMPORTED_SKINS {
            self.pixels += pixel_bytes(&candidate.skin);
            if self.pixels > skin_import::MAX_IMPORTED_PIXEL_BYTES {
                return Err("The skin library has no room for these animation textures.".into());
            }
            return Ok(true);
        }
        Err(if self.held < MAX_IMPORTED_SKINS {
            format!(
                "Importing this pack would exceed the library's limit of {MAX_IMPORTED_SKINS} \
                 imported skins. It already contains {}. Delete some skins first.",
                self.held
            )
        } else {
            format!(
                "The skin library already contains {MAX_IMPORTED_SKINS} imported skins. \
                 Delete some skins first."
            )
        })
    }

    /// Adds and selects a skin that [`Self::admit`] accepted.
    pub(super) fn push(&mut self, entry: DressingRoomSkin) {
        self.selected = Some(self.skins.len());
        self.imported += 1;
        self.skins.push(entry);
    }

    /// Returns `view` with the extended library and its new selection.
    pub(super) fn finish(self, view: &DressingRoomView) -> DressingRoomView {
        DressingRoomView {
            skins: self.skins.into(),
            selected: self.selected,
            ..view.clone()
        }
    }
}

/// Tracks only newly created immutable files, so rollback cannot delete an older import.
fn write_new(path: &Path, bytes: &[u8], files: &mut Vec<PathBuf>) -> Result<(), String> {
    use std::io::Write;
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(mut file) => {
            files.push(path.to_owned());
            file.write_all(bytes).map_err(|error| error.to_string())
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            if read_bounded(path, bytes.len() as u64)? == bytes {
                Ok(())
            } else {
                Err(
                    "An imported skin file is damaged. Remove it before importing again."
                        .to_owned(),
                )
            }
        }
        Err(error) => Err(error.to_string()),
    }
}

/// Restores a named model from a private file after validating its metadata and size again.
pub(super) fn restore(
    layout: &InstallLayout,
    geometry: &ImportedGeometry,
) -> Result<Arc<render_api::SkinGeometrySource>, String> {
    if !single_filename(&geometry.file) {
        return Err("The saved model path is invalid.".to_owned());
    }
    let bytes = read_bounded(
        &layout.dressing_room_dir().join(&geometry.file),
        render_api::MAX_SKIN_GEOMETRY_SOURCE_BYTES as u64,
    )?;
    let source = skin_import::parse_skin_geometry(&bytes, Some(&geometry.identifier))
        .map_err(|error| error.to_string())?;
    validate_source(&source)?;
    Ok(source)
}

/// Validates imports and saved models with the shared mesh builder.
fn validate_source(source: &render_api::SkinGeometrySource) -> Result<(), String> {
    let geometry = assets::parse_skin_geometry(&source.resource_patch, &source.geometry_data)
        .ok()
        .flatten()
        .ok_or("The skin model could not be read.")?;
    render_model::skin_geometry(&geometry, render_model::DIAGNOSTIC_RIG_ID)
        .map(|_| ())
        .map_err(|_| {
            "The skin model has no drawable geometry or exceeds the model limits.".to_owned()
        })
}

/// Built-in geometry names retain their native alpha rules even when the pack overrides their model.
pub(super) fn alpha_model(
    model: SkinModel,
    geometry: Option<&render_api::SkinGeometrySource>,
) -> SkinModel {
    if model == SkinModel::Custom
        && geometry
            .and_then(|source| assets::skin_geometry_name(&source.resource_patch))
            .is_some_and(|name| {
                name == SkinModel::Classic.geometry()
                    || name == SkinModel::Slim.geometry().to_ascii_lowercase()
            })
    {
        SkinModel::Classic
    } else {
        model
    }
}

/// Saved engine versions contain exactly three bounded unsigned components.
pub(super) fn valid_engine_version(value: &str) -> bool {
    let parts: Vec<_> = value.split('.').collect();
    parts.len() == 3
        && parts.iter().all(|part| {
            !part.is_empty()
                && part.bytes().all(|byte| byte.is_ascii_digit())
                && part.parse::<u16>().is_ok()
        })
}

/// A validated import retains encoded bytes only until the catalog accepts it.
pub(super) struct PreparedSkin {
    pub(super) file: Vec<u8>,
    pub(super) entry: DressingRoomSkin,
}

impl PreparedSkin {
    /// Checks drawable custom geometry separately from bounded image decoding.
    pub(super) fn validate_model(&self) -> Result<(), String> {
        if self.entry.model == SkinModel::Custom {
            validate_source(
                self.entry
                    .skin
                    .geometry
                    .as_deref()
                    .ok_or("The custom skin is missing its model.")?,
            )?;
        }
        if let Some(source) = &self.entry.skin.geometry {
            for image in &source.animations[..] {
                let layer = assets::parse_skin_geometry_layer(
                    &source.resource_patch,
                    &source.geometry_data,
                    image.kind.geometry_key(),
                )
                .map_err(|_| "The animated skin layer could not be read.")?;
                if let Some(layer) = layer {
                    render_model::skin_geometry(&layer, render_model::DIAGNOSTIC_RIG_ID)
                        .map_err(|_| "The animated skin layer has no drawable geometry.")?;
                }
            }
        }
        Ok(())
    }
}

/// Completes every import stage on the native catalog thread before writing any files.
pub(super) fn prepare_entry(
    input: SkinPackEntry,
    geometry: impl FnOnce(SkinModel) -> Result<Option<Arc<render_api::SkinGeometrySource>>, String>,
) -> Result<PreparedSkin, String> {
    let prepared = decode_entry(input, geometry)?;
    prepared.validate_model()?;
    Ok(prepared)
}

/// Decodes bounded image bytes and derives the shared native content identity.
pub(super) fn decode_entry(
    input: SkinPackEntry,
    geometry: impl FnOnce(SkinModel) -> Result<Option<Arc<render_api::SkinGeometrySource>>, String>,
) -> Result<PreparedSkin, String> {
    let mut skin = decode_png_with_model(
        &input.png,
        alpha_model(input.model, input.geometry.as_deref()),
    )?;
    skin.geometry = match input.geometry {
        Some(source) if input.model != SkinModel::Custom => {
            Some(with_builtin(&source, geometry(input.model)?, input.model)?)
        }
        Some(source) => Some(source),
        None => geometry(input.model)?,
    };
    let mut hash = Sha256::new();
    // Each archive contains its model and manifest. The importer rebuilds the patch on load.
    let hash_geometry = input.model == SkinModel::Custom && input.animated_pack.is_none();
    let (file, extension) = if let Some(pack) = input.animated_pack {
        (pack, "mcpack")
    } else {
        (input.png, "png")
    };
    hash.update(&file);
    if hash_geometry {
        let geometry = skin
            .geometry
            .as_ref()
            .ok_or("The custom skin is missing its model.")?;
        for bytes in [
            geometry.resource_patch.as_bytes(),
            geometry.geometry_data.as_bytes(),
            input.engine_version.as_bytes(),
        ] {
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(bytes);
        }
    }
    if input.model == SkinModel::Slim {
        hash.update(SkinModel::Slim.geometry().as_bytes());
    }
    if input.model != SkinModel::Custom
        && input.engine_version.as_ref() != render_api::DEFAULT_SKIN_GEOMETRY_ENGINE_VERSION
    {
        hash.update((input.engine_version.len() as u64).to_le_bytes());
        hash.update(input.engine_version.as_bytes());
    }
    let digest = format!("{:x}", hash.finalize());
    let id = format!("imported:{digest}");

    Ok(PreparedSkin {
        entry: DressingRoomSkin {
            id,
            name: edits::valid_name(&input.name)?.to_owned(),
            path: format!("{digest}.{extension}"),
            imported: true,
            model: input.model,
            skin,
            engine_version: input.engine_version,
        },
        file,
    })
}

/// The catalog stores animated entries as one private, independently readable file.
pub(super) fn is_pack(path: &str) -> bool {
    path.ends_with(".mcpack")
}

/// Counts every retained raster once per library entry.
pub(super) fn pixel_bytes(skin: &render_api::StandardSkin) -> usize {
    skin.rgba8.len()
        + skin.geometry.as_ref().map_or(0, |source| {
            source
                .animations
                .iter()
                .map(|image| image.rgba8.len())
                .sum::<usize>()
        })
}

/// Revalidates an isolated skin before trusting its saved identity or applying user edits.
pub(super) fn restore_pack(
    layout: &InstallLayout,
    saved: Imported,
    builtin: impl Fn(SkinModel) -> Result<Option<Arc<render_api::SkinGeometrySource>>, String>,
) -> Result<DressingRoomSkin, String> {
    let path = layout.dressing_room_dir().join(&saved.file);
    let bytes = read_bounded(&path, resource_pack::MAX_ARCHIVE_BYTES as u64)?;
    let mut reader = skin_import::SkinPackReader::new(&bytes).map_err(|e| e.to_string())?;
    let mut input = reader
        .next()
        .ok_or("Empty skin pack.")?
        .map_err(|e| e.to_string())?;
    if reader.next().is_some() || input.animated_pack.is_none() || saved.geometry.is_some() {
        return Err("Invalid saved skin pack.".into());
    }
    // ZIP framing and catalog serialization can change between releases.
    input.animated_pack = Some(bytes);
    let mut entry = prepare_entry(input, &builtin)?.entry;
    if entry.id != saved.id
        || entry.path != saved.file
        || entry.engine_version.as_ref() != saved.engine_version
    {
        return Err("The saved skin pack has changed.".into());
    }
    if entry.model != saved.model {
        if entry.model == SkinModel::Custom || saved.model == SkinModel::Custom {
            return Err("Invalid saved skin model.".into());
        }
        change_model(&mut entry, saved.model, builtin(saved.model)?)?;
    }
    entry.name = edits::valid_name(&saved.name)?.to_owned();
    entry.path = path.to_string_lossy().into_owned();
    Ok(entry)
}

/// Changes arm shape without resetting the equipped skin's clip bindings or image strips.
pub(crate) fn change_model(
    entry: &mut DressingRoomSkin,
    model: SkinModel,
    builtin: Option<Arc<render_api::SkinGeometrySource>>,
) -> Result<(), String> {
    entry.skin.geometry = if is_pack(&entry.path) {
        let source = entry
            .skin
            .geometry
            .as_ref()
            .ok_or("Missing animated skin model.")?;
        Some(with_builtin(source, builtin, model)?)
    } else {
        builtin
    };
    entry.model = model;
    Ok(())
}

/// Resolves a pack using a built-in body against the installed classic and slim models.
fn with_builtin(
    source: &render_api::SkinGeometrySource,
    builtin: Option<Arc<render_api::SkinGeometrySource>>,
    model: SkinModel,
) -> Result<Arc<render_api::SkinGeometrySource>, String> {
    use serde_json::Value;
    let mut patch: Value =
        serde_json::from_str(&source.resource_patch).map_err(|e| e.to_string())?;
    let previous = patch["geometry"]["default"].clone();
    let slots = patch["geometry"]
        .as_object_mut()
        .ok_or("Invalid skin geometry.")?;
    for slot in slots.values_mut() {
        if *slot == previous {
            *slot = Value::from(model.geometry());
        }
    }
    let mut data = source.geometry_data.clone();
    if let Some(builtin) = builtin {
        if data.trim() == "null" {
            data = builtin.geometry_data.clone();
        } else if assets::parse_skin_geometry(&builtin.resource_patch, &data).is_err() {
            let mut layer: Value = serde_json::from_str(&data).map_err(|e| e.to_string())?;
            let mut body: Value =
                serde_json::from_str(&builtin.geometry_data).map_err(|e| e.to_string())?;
            let models = body
                .as_object_mut()
                .ok_or("Missing built-in skin models.")?;
            for (key, value) in models {
                if key == "minecraft:geometry" {
                    if let Some(existing) = layer[key].as_array_mut() {
                        existing.append(
                            value
                                .as_array_mut()
                                .ok_or("Invalid built-in skin models.")?,
                        );
                    } else {
                        layer[key] = value.take();
                    }
                } else if key.starts_with("geometry.") {
                    layer[key] = value.take();
                }
            }
            data = layer.to_string().into();
        }
    }
    let patch = patch.to_string();
    if patch.len() + data.len() > render_api::MAX_SKIN_GEOMETRY_SOURCE_BYTES {
        return Err("The skin model is too large.".into());
    }
    Ok(Arc::new(render_api::SkinGeometrySource {
        resource_patch: patch.into(),
        geometry_data: data,
        animations: source.animations.clone(),
    }))
}

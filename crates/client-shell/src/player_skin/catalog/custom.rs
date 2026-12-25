//! Validated custom inputs and immutable private files for the skin catalog.
use launcher::skin_import::{self, SkinPackEntry};
use {super::*, launcher::install_layout::InstallLayout};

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
    let mut library = Additions::new(view);
    let mut files = Vec::new();
    let result: Result<DressingRoomView, String> = (|| {
        let directory = layout.dressing_room_dir();
        fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
        for input in entries {
            let PreparedSkin { png, mut entry } =
                prepare_entry(input, |model| geometry_for_view(layout, view, model))?;
            if !library.admit(&entry.id)? {
                continue;
            }
            let path = directory.join(&entry.path);
            write_new(&path, &png, &mut files)?;
            if entry.model == SkinModel::Custom {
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
        }
    }

    /// Whether to add skin `id`: one already in the library is selected instead.
    pub(super) fn admit(&mut self, id: &str) -> Result<bool, String> {
        if let Some(index) = self.skins.iter().position(|entry| entry.id == id) {
            self.selected = Some(index);
            return Ok(false);
        }
        if self.imported < MAX_IMPORTED_SKINS {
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
    pub(super) png: Vec<u8>,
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
        Some(geometry) => Some(geometry),
        None => geometry(input.model)?,
    };
    let mut hash = Sha256::new();
    hash.update(&input.png);
    if input.model == SkinModel::Custom {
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
            path: format!("{digest}.png"),
            imported: true,
            model: input.model,
            skin,
            engine_version: input.engine_version,
        },
        png: input.png,
    })
}

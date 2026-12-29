//! Runtime skin catalog and private imported-image and model persistence.

use launcher::dressing_room::{DressingRoomSkin, DressingRoomView, SkinModel};
use launcher::skin_import::MAX_IMPORTED_SKINS;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Component, PathBuf};
use {super::*, launcher::install_layout::InstallLayout};

pub(crate) const MAX_PNG_BYTES: u64 = resource_pack::MAX_INLINE_TEXTURE_BYTES;
const MAX_IMPORTED_CAPES: usize = 256;
/// Lets a full library save, at 2 KiB per item.
const MAX_PREFERENCES_BYTES: u64 = (MAX_IMPORTED_SKINS + MAX_IMPORTED_CAPES) as u64 * 2048;

#[path = "catalog/cosmetics.rs"]
mod cosmetic_catalog;
#[cfg(not(any(test, feature = "test-support")))]
pub(crate) use cosmetic_catalog::refresh as refresh_cosmetics;
mod capes;
mod custom;
#[cfg(any(target_arch = "wasm32", test))]
pub(crate) mod memory;
pub(crate) use custom::change_model;
pub use custom::import;
#[cfg(any(test, not(target_arch = "wasm32")))]
pub(crate) use custom::import_picked;
mod default_capes;
mod default_capes_loader;
mod edits;
pub(crate) mod outfits;
pub use capes::{delete_cape, import_cape, rename_cape, select_cape};
pub use default_capes_loader::merge as merge_default_capes;
#[cfg(not(test))]
pub use default_capes_loader::refresh as refresh_default_capes;
pub use edits::{delete, rename};

#[derive(Default, Serialize, Deserialize)]
struct Preferences {
    selected: Option<String>,
    #[serde(default)]
    imported: Vec<Imported>,
    #[serde(default)]
    selected_cape: Option<String>,
    #[serde(default)]
    selected_cosmetics: cosmetics::Slots,
    #[serde(default)]
    capes: Vec<ImportedCape>,
}

#[derive(Serialize, Deserialize)]
struct ImportedCape {
    id: String,
    name: String,
    file: String,
}

#[derive(Serialize, Deserialize)]
struct Imported {
    id: String,
    name: String,
    file: String,
    model: SkinModel,
    #[serde(default = "default_engine_version")]
    engine_version: String,
    #[serde(default)]
    geometry: Option<ImportedGeometry>,
}

#[derive(Serialize, Deserialize)]
struct ImportedGeometry {
    file: String,
    identifier: String,
}

/// Older PNG-only preferences retain the shared default engine version.
fn default_engine_version() -> String {
    render_api::DEFAULT_SKIN_GEOMETRY_ENGINE_VERSION.to_owned()
}

/// The starter skins and the classic and slim geometry they share, read from the optional carrier.
struct Starter {
    skins: Vec<assets::starter_skins::StarterSkin>,
    geometries: [Arc<render_api::SkinGeometrySource>; 2],
}

/// Loads and decodes the whole library.
pub fn load(layout: &InstallLayout, fallback: &LocalPlayerSkin) -> DressingRoomView {
    read_library(layout, fallback, false)
}

/// Loads the library without its unequipped imported skins, so startup decodes only one.
pub(crate) fn load_equipped(
    layout: &InstallLayout,
    fallback: &LocalPlayerSkin,
) -> DressingRoomView {
    read_library(layout, fallback, true)
}

/// Reads the saved library; `equipped_only` skips imported skins other than the saved selection.
fn read_library(
    layout: &InstallLayout,
    fallback: &LocalPlayerSkin,
    equipped_only: bool,
) -> DressingRoomView {
    cosmetic_catalog::load(layout);
    let preferences = read_bounded(&layout.skin_selection_file(), MAX_PREFERENCES_BYTES)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Preferences>(&bytes).ok())
        .unwrap_or_default();
    let mut skins = Vec::new();
    let starter = starter(layout);
    let geometries = starter.as_ref().map(|starter| starter.geometries.clone());
    for entry in starter.iter().flat_map(|starter| &starter.skins) {
        let model = if entry.slim {
            SkinModel::Slim
        } else {
            SkinModel::Classic
        };
        let side = assets::starter_skins::STARTER_SKIN_SIDE;
        let Ok(mut skin) = standard_skin(side, side, entry.rgba8.to_vec(), model) else {
            continue;
        };
        skin.geometry = geometries
            .as_ref()
            .map(|catalog| catalog[usize::from(entry.slim)].clone());
        skins.push(DressingRoomSkin {
            id: format!("vanilla:{}", entry.name),
            name: entry.name.to_string(),
            path: layout.starter_skins_asset().to_string_lossy().into_owned(),
            imported: false,
            model,
            engine_version: render_api::DEFAULT_SKIN_GEOMETRY_ENGINE_VERSION.into(),
            skin,
        });
    }
    let mut pixels = 0;
    for entry in preferences.imported.into_iter().take(MAX_IMPORTED_SKINS) {
        if equipped_only
            && preferences
                .selected
                .as_ref()
                .is_some_and(|id| *id != entry.id)
        {
            continue;
        }
        if !single_filename(&entry.file) || !custom::valid_engine_version(&entry.engine_version) {
            continue;
        }
        if custom::is_pack(&entry.file) {
            let builtin = |model| match &geometries {
                Some(catalog) => Ok(Some(catalog[usize::from(model == SkinModel::Slim)].clone())),
                None if model == SkinModel::Classic => Ok(None),
                None => Err("The selected model is unavailable.".into()),
            };
            if let Ok(restored) = custom::restore_pack(layout, entry, builtin)
                && pixels + custom::pixel_bytes(&restored.skin)
                    <= launcher::skin_import::MAX_IMPORTED_PIXEL_BYTES
            {
                pixels += custom::pixel_bytes(&restored.skin);
                skins.push(restored);
            }
            continue;
        }
        if (entry.model == SkinModel::Custom) != entry.geometry.is_some() {
            continue;
        }
        let geometry = if let Some(geometry) = &entry.geometry {
            match custom::restore(layout, geometry) {
                Ok(source) => Some(source),
                Err(_) => continue,
            }
        } else {
            match geometries.as_ref() {
                Some(catalog) => Some(catalog[usize::from(entry.model == SkinModel::Slim)].clone()),
                None if entry.model == SkinModel::Classic => None,
                None => continue,
            }
        };
        let path = layout.dressing_room_dir().join(&entry.file);
        let Ok(bytes) = png_bytes(&path) else {
            continue;
        };
        let Ok(mut skin) = decode_png_with_model(
            &bytes,
            custom::alpha_model(entry.model, geometry.as_deref()),
        ) else {
            continue;
        };
        let engine_version: Arc<str> = entry.engine_version.into();
        skin.geometry = geometry;
        if pixels + skin.rgba8.len() > launcher::skin_import::MAX_IMPORTED_PIXEL_BYTES {
            continue;
        }
        pixels += skin.rgba8.len();
        skins.push(DressingRoomSkin {
            id: entry.id,
            name: entry.name,
            path: path.to_string_lossy().into_owned(),
            imported: true,
            model: entry.model,
            engine_version,
            skin,
        });
    }
    let selected = preferences
        .selected
        .as_ref()
        .and_then(|id| skins.iter().position(|entry| entry.id == id.as_str()))
        .or_else(|| {
            skins.iter().position(|entry| {
                entry.skin.width == fallback.width
                    && entry.skin.height == fallback.height
                    && entry.skin.rgba8 == fallback.rgba8
                    && entry.model == fallback.model()
            })
        })
        .or_else(|| {
            preferences
                .selected
                .as_deref()
                .filter(|id| id.starts_with("vanilla:"))
                .and_then(|_| {
                    skins.iter().position(|entry| {
                        !entry.imported
                            && entry.name == launcher::dressing_room::STARTER_SKIN_NAMES[0]
                    })
                })
        });
    let outfits = if equipped_only {
        Arc::default()
    } else {
        outfits::load(layout)
    };
    let retains_current = outfits.iter().any(|outfit| outfit.skin == "current");
    let restored_current = (retains_current
        || (!equipped_only && preferences.selected.as_deref() == Some("current")))
    .then(|| LocalPlayerSkin::load_base(layout, "").0);
    let selected = if selected.is_none() || restored_current.is_some() {
        let current = restored_current.as_ref().unwrap_or(fallback);
        skins.push(current_skin(layout, current));
        if preferences.selected.as_deref() == Some("current") && restored_current.is_some() {
            Some(skins.len() - 1)
        } else {
            selected.or(Some(skins.len() - 1))
        }
    } else {
        selected
    };
    let mut capes = default_capes_loader::cached(layout);
    capes.extend(capes::load(layout, preferences.capes));
    let selected_cape = preferences
        .selected_cape
        .as_ref()
        .and_then(|id| capes.iter().position(|entry| &entry.id == id));
    DressingRoomView {
        skins: skins.into(),
        selected,
        capes: capes.into(),
        selected_cape,
        selected_cosmetics: preferences.selected_cosmetics,
        outfits,
        ..Default::default()
    }
}

/// Builds the wardrobe entry for the install's fallback skin.
fn current_skin(layout: &InstallLayout, skin: &LocalPlayerSkin) -> DressingRoomSkin {
    DressingRoomSkin {
        id: "current".to_owned(),
        name: "Current skin".to_owned(),
        path: layout.player_skin_asset().to_string_lossy().into_owned(),
        imported: false,
        model: skin.model(),
        engine_version: skin.engine_version.clone(),
        skin: skin.standard_skin(),
    }
}

pub fn select(
    layout: &InstallLayout,
    view: &mut DressingRoomView,
    index: usize,
) -> Result<(), String> {
    if view.skins.get(index).is_none() {
        return Err("This skin is no longer available.".to_owned());
    }
    let previous = view.selected;
    view.selected = Some(index);
    if let Err(error) = save(layout, view) {
        view.selected = previous;
        return Err(error);
    }
    Ok(())
}

pub fn set_model(
    layout: &InstallLayout,
    view: &mut DressingRoomView,
    model: SkinModel,
) -> Result<(), String> {
    let index = view.selected.ok_or("Select an imported skin first.")?;
    let mut skins = view.skins.to_vec();
    let entry = skins
        .get_mut(index)
        .ok_or("This skin is no longer available.")?;
    if entry.model == SkinModel::Custom || model == SkinModel::Custom {
        return Err("Custom models keep their authored geometry.".to_owned());
    }
    if !entry.imported {
        return Err("Default skins keep their original model.".to_owned());
    }
    let source_geometry = geometry_for_view(layout, view, model)?;
    change_model(entry, model, source_geometry)?;
    let old = view.skins.clone();
    view.skins = skins.into();
    if let Err(error) = save(layout, view) {
        view.skins = old;
        return Err(error);
    }
    Ok(())
}

fn save(layout: &InstallLayout, view: &DressingRoomView) -> Result<(), String> {
    let preferences = Preferences {
        selected: view.selected_skin().map(|entry| entry.id.clone()),
        imported: view
            .skins
            .iter()
            .filter(|entry| entry.imported)
            .map(|entry| Imported {
                id: entry.id.clone(),
                name: entry.name.clone(),
                model: entry.model,
                engine_version: entry.engine_version.to_string(),
                geometry: (entry.model == SkinModel::Custom && !custom::is_pack(&entry.path)).then(
                    || ImportedGeometry {
                        file: Path::new(&entry.path)
                            .with_extension("json")
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned(),
                        identifier: entry
                            .skin
                            .geometry
                            .as_ref()
                            .and_then(|geometry| {
                                assets::skin_geometry_name(&geometry.resource_patch)
                            })
                            .unwrap_or_default(),
                    },
                ),
                file: Path::new(&entry.path)
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
            })
            .collect(),
        selected_cape: view.selected_cape().map(|entry| entry.id.clone()),
        selected_cosmetics: view.selected_cosmetics.clone(),
        capes: view
            .capes
            .iter()
            .filter(|entry| entry.imported)
            .map(|entry| ImportedCape {
                id: entry.id.clone(),
                name: entry.name.clone(),
                file: Path::new(&entry.path)
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
            })
            .collect(),
    };
    let bytes = serde_json::to_vec_pretty(&preferences).map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_PREFERENCES_BYTES {
        return Err("The skin library could not be saved because it is too large.".to_owned());
    }
    write_selection(layout, &layout.skin_selection_file(), &bytes)
}

/// Publishes a complete wardrobe document or leaves the previous one in place.
fn write_selection(layout: &InstallLayout, path: &Path, bytes: &[u8]) -> Result<(), String> {
    fs::create_dir_all(&layout.user_config_root).map_err(|error| error.to_string())?;
    let temp = path.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&temp, bytes).map_err(|error| error.to_string())?;
    fs::rename(&temp, path).map_err(|error| {
        let _ = fs::remove_file(temp);
        format!("The wardrobe could not be saved: {error}")
    })
}

fn single_filename(value: &str) -> bool {
    let mut components = Path::new(value).components();
    matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none()
}

/// Finds the native default to equip when deleting an active imported skin.
pub(crate) fn deletion_fallback(skins: &[DressingRoomSkin]) -> Result<usize, String> {
    skins.iter().position(|entry| !entry.imported && entry.name == launcher::dressing_room::STARTER_SKIN_NAMES[0])
        .ok_or("Steve is unavailable. Install the vanilla skin assets before deleting the equipped skin.".to_owned())
}

fn starter(layout: &InstallLayout) -> Option<Starter> {
    let path = layout.starter_skins_asset();
    if !path.is_file() {
        return None;
    }
    let loaded = read_bounded(&path, assets::starter_skins::MAX_STARTER_SKINS_BYTES as u64)
        .and_then(|bytes| {
            assets::starter_skins::decode_starter_skins(&bytes).map_err(|error| error.to_string())
        })
        .and_then(|carrier| {
            Ok(Starter {
                geometries: geometry_catalog(&carrier.geometry)?,
                skins: carrier.skins,
            })
        });
    match loaded {
        Ok(starter) => Some(starter),
        Err(reason) => {
            bevy::log::warn!(
                path = %path.display(),
                reason = %reason,
                "starter skins unavailable; rebuild with make skins-assets"
            );
            None
        }
    }
}

fn geometry(
    layout: &InstallLayout,
    model: SkinModel,
) -> Result<Option<Arc<render_api::SkinGeometrySource>>, String> {
    if model == SkinModel::Custom {
        return Err("The selected skin model is unavailable.".to_owned());
    }
    match starter(layout) {
        Some(starter) => Ok(Some(
            starter.geometries[usize::from(model == SkinModel::Slim)].clone(),
        )),
        None if model == SkinModel::Classic => Ok(None),
        None => Err(
            "The slim model is unavailable until the vanilla skin assets are installed.".to_owned(),
        ),
    }
}

fn geometry_for_view(
    layout: &InstallLayout,
    view: &DressingRoomView,
    model: SkinModel,
) -> Result<Option<Arc<render_api::SkinGeometrySource>>, String> {
    if let Some(source) = view
        .skins
        .iter()
        .find(|entry| {
            entry.model == model
                && entry.model != SkinModel::Custom
                && !custom::is_pack(&entry.path)
        })
        .and_then(|entry| entry.skin.geometry.as_ref())
    {
        return Ok(Some(source.clone()));
    }
    geometry(layout, model)
}

fn geometry_catalog(data: &str) -> Result<[Arc<render_api::SkinGeometrySource>; 2], String> {
    if data.len() > render_api::MAX_SKIN_GEOMETRY_SOURCE_BYTES {
        return Err("Skin geometry is too large.".to_owned());
    }
    let data: Arc<str> = data.into();
    let make = |model: SkinModel| -> Result<Arc<render_api::SkinGeometrySource>, String> {
        let patch = serde_json::json!({"geometry":{"default":model.geometry()}}).to_string();
        assets::parse_skin_geometry(&patch, &data)
            .map_err(|error| format!("The skin model could not be read: {error:?}"))?
            .ok_or("The selected skin model is unavailable.")?;
        Ok(Arc::new(render_api::SkinGeometrySource {
            resource_patch: patch.into(),
            geometry_data: data.clone(),
            animations: Arc::from([]),
        }))
    };
    Ok([make(SkinModel::Classic)?, make(SkinModel::Slim)?])
}

fn png_bytes(path: &Path) -> Result<Vec<u8>, String> {
    let size = fs::metadata(path).map_err(|error| error.to_string())?.len();
    if size > MAX_PNG_BYTES {
        return Err("Choose a PNG smaller than 4 MB.".to_owned());
    }
    read_bounded(path, MAX_PNG_BYTES)
}

fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    fs::File::open(path)
        .map_err(|error| error.to_string())?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > limit {
        return Err("The skin asset is too large.".to_owned());
    }
    Ok(bytes)
}

/// Decodes supported native image sizes without adding classic body coverage to custom models.
fn decode_png_with_model(
    bytes: &[u8],
    model: SkinModel,
) -> Result<render_api::StandardSkin, String> {
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(render_api::MAX_CLASSIC_SKIN_SIDE as u32);
    limits.max_image_height = Some(render_api::MAX_CLASSIC_SKIN_SIDE as u32);
    reader.limits(limits);
    let rgba = reader
        .decode()
        .map_err(|error| format!("The skin PNG could not be read: {error}"))?
        .to_rgba8();
    standard_skin(rgba.width(), rgba.height(), rgba.into_raw(), model)
}

/// Normalizes RGBA8 pixels for `model`, expanding a legacy 2:1 skin to square.
fn standard_skin(
    width: u32,
    height: u32,
    mut pixels: Vec<u8>,
    model: SkinModel,
) -> Result<render_api::StandardSkin, String> {
    if !(width as usize == render_api::CLASSIC_SKIN_SIDE
        || width as usize == render_api::MAX_CLASSIC_SKIN_SIDE)
    {
        return Err(format!(
            "Unsupported skin dimensions {width}×{height}. Choose a classic skin PNG."
        ));
    }
    let legacy =
        width as usize == render_api::CLASSIC_SKIN_SIDE && height.checked_mul(2) == Some(width);
    if legacy {
        pixels = render_api::expand_legacy_skin_rgba8(&pixels, width as usize);
    }
    let normalize = if model == SkinModel::Custom {
        protocol::normalize_custom_skin_rgba8
    } else {
        protocol::normalize_classic_skin_rgba8
    };
    if (height != width && !legacy) || !normalize(width, width, &mut pixels) {
        return Err(format!(
            "Unsupported skin dimensions {width}×{height}. Choose a classic skin PNG."
        ));
    }
    Ok(render_api::StandardSkin {
        width,
        height: width,
        rgba8: pixels.into(),
        cape: None,
        geometry: None,
    })
}

#[cfg(test)]
mod tests;

/// Saves a local cosmetic atomically; a failed write restores the equipped choice.
pub fn select_cosmetic(
    layout: &InstallLayout,
    view: &mut DressingRoomView,
    hat: Option<cosmetics::Item>,
) -> Result<(), String> {
    let previous = view.selected_cosmetics.clone();
    toggle_cosmetic(view, hat)?;
    if let Err(error) = save(layout, view) {
        view.selected_cosmetics = previous;
        return Err(error);
    }
    Ok(())
}

/// Updates owned cosmetic slots without making a storage durability claim.
pub(crate) fn toggle_cosmetic(
    view: &mut DressingRoomView,
    hat: Option<cosmetics::Item>,
) -> Result<(), String> {
    if let Some(item) = hat {
        let item = cosmetics::Item::from_id(item.id()).ok_or("This cosmetic is unavailable.")?;
        if !item.is_owned() {
            return Err("This item is not owned.".to_owned());
        }
        cosmetics::normalize_slots(&mut view.selected_cosmetics);
        let slot = item.descriptor().equipment_slot().to_owned();
        let selected = view
            .selected_cosmetics
            .get(&slot)
            .and_then(|value| value.as_deref())
            == Some(item.id());
        view.selected_cosmetics
            .insert(slot, (!selected).then(|| item.id().to_owned()));
    } else {
        view.selected_cosmetics.clear();
    }
    Ok(())
}

use super::{AssetError, EntityAssetKind, MAX_ENTITY_ASSET_PATH_BYTES, invalid};

pub const ACTOR_GLINT_TEXTURE_IDENTIFIER: &str = "textures/misc/enchanted_actor_glint";
/// Shared item raster used by held and dropped items and Bedrock 1.12 worn-armour glint.
pub const ITEM_GLINT_TEXTURE_IDENTIFIER: &str = "textures/misc/enchanted_item_glint";
/// Every shared glint raster the entity carrier keeps beside equipment art.
pub const GLINT_TEXTURE_IDENTIFIERS: [&str; 2] = [
    ACTOR_GLINT_TEXTURE_IDENTIFIER,
    ITEM_GLINT_TEXTURE_IDENTIFIER,
];
/// Paper artwork sampled behind a filled map's server image.
pub const MAP_BACKGROUND_TEXTURE_IDENTIFIER: &str = "textures/map/map_background";
/// Four-by-four atlas of the sixteen marker icons drawn on maps.
pub const MAP_ICONS_TEXTURE_IDENTIFIER: &str = "textures/map/map_icons";
/// Individual eight-pixel structure icons for map decoration types 17 through 29.
pub const MAP_STRUCTURE_TEXTURE_IDENTIFIERS: [&str; 13] = [
    "textures/map/village_desert",
    "textures/map/village_plains",
    "textures/map/village_savanna",
    "textures/map/village_snowy",
    "textures/map/village_taiga",
    "textures/map/jungle_temple",
    "textures/map/swamp_hut",
    "textures/map/trial_chambers",
    "textures/map/abandoned_camp",
    "textures/map/ancient_city",
    "textures/map/mineshaft",
    "textures/map/desert_pyramid",
    "textures/map/warm_ocean_ruins",
];

/// Which source artwork a map decoration type samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapDecorationArt {
    /// A tile in [`MAP_ICONS_TEXTURE_IDENTIFIER`], laid out in row-major 4x4 order.
    Atlas { tile: u8 },
    /// One of [`MAP_STRUCTURE_TEXTURE_IDENTIFIERS`].
    Standalone(&'static str),
}

/// Resolves a Bedrock map decoration type to its source texture, skipping `NoDraw` and unknown ids.
#[must_use]
pub fn map_decoration_art(image_type: i8) -> Option<MapDecorationArt> {
    match image_type {
        0..=15 => Some(MapDecorationArt::Atlas {
            tile: image_type as u8,
        }),
        17..=29 => Some(MapDecorationArt::Standalone(
            MAP_STRUCTURE_TEXTURE_IDENTIFIERS[(image_type - 17) as usize],
        )),
        _ => None,
    }
}

/// Shared equipment images retained alongside authored attachable textures.
pub fn shared_equipment_textures() -> impl Iterator<Item = &'static str> {
    GLINT_TEXTURE_IDENTIFIERS
        .into_iter()
        .chain([
            MAP_BACKGROUND_TEXTURE_IDENTIFIER,
            MAP_ICONS_TEXTURE_IDENTIFIER,
        ])
        .chain(MAP_STRUCTURE_TEXTURE_IDENTIFIERS)
}

pub const BED_GEOMETRY_IDENTIFIER: &str = "geometry.bed";
pub const CAPE_GEOMETRY_IDENTIFIER: &str = "geometry.cape";
pub const ELYTRA_GEOMETRY_IDENTIFIER: &str = "geometry.elytra";
pub const LEGACY_ENTITY_GEOMETRY_PATH: &str = "models/mobs.json";

pub(super) fn validate_symbol_source(kind: EntityAssetKind, path: &str) -> Result<(), AssetError> {
    let matches = match kind {
        EntityAssetKind::Entity => path.starts_with("entity/") && path.ends_with(".json"),
        EntityAssetKind::Attachable => path.starts_with("attachables/") && path.ends_with(".json"),
        EntityAssetKind::Geometry => {
            (path.starts_with("models/entity/") && path.ends_with(".json"))
                || path == LEGACY_ENTITY_GEOMETRY_PATH
        }
        EntityAssetKind::Animation => path.starts_with("animations/") && path.ends_with(".json"),
        EntityAssetKind::AnimationController => {
            path.starts_with("animation_controllers/") && path.ends_with(".json")
        }
        EntityAssetKind::RenderController => {
            path.starts_with("render_controllers/") && path.ends_with(".json")
        }
        EntityAssetKind::Texture => {
            !path.contains([':', '\0']) && (path.ends_with(".png") || path.ends_with(".tga"))
        }
    };
    if matches {
        Ok(())
    } else {
        Err(invalid("entity symbol kind does not match its source path"))
    }
}

pub(super) fn validate_relative_path(path: &str) -> Result<(), AssetError> {
    if path.is_empty()
        || path.len() > MAX_ENTITY_ASSET_PATH_BYTES
        || path.starts_with('/')
        || path.contains('\\')
        || path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(invalid("entity source path is unsafe or exceeds its bound"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declared_rasters_keep_the_relative_source_boundary() {
        for path in [
            "textures/entity/skin.png",
            "artwork/ui/label.tga",
            "models/label.png",
        ] {
            assert!(validate_relative_path(path).is_ok());
            assert!(validate_symbol_source(EntityAssetKind::Texture, path).is_ok());
        }
        for path in [
            "/label.png",
            "../label.png",
            "artwork/../label.png",
            "C:/label.png",
            "artwork\\label.png",
            "label\0.png",
        ] {
            assert!(
                validate_relative_path(path)
                    .and_then(|()| validate_symbol_source(EntityAssetKind::Texture, path))
                    .is_err(),
                "{path}"
            );
        }
        assert!(validate_symbol_source(EntityAssetKind::Texture, "artwork/label.json").is_err());
    }
}

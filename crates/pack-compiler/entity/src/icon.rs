//! Item-icon compiler: bakes the exact sprite pixels for every sprite-routed
//! item visual (and alias) the entity compilation resolves from the pinned
//! pack, deduplicated by raster source, into the bounded icon carrier.

use std::{collections::BTreeMap, path::Path};

use assets::{
    AssetError, IconEntry, IconSprite, ItemVisualDefinitionRoute, MAX_ICON_BLOCK_SHEETS,
    encode_icon_catalog_with_gui_cube_sheets,
};
use sha2::{Digest, Sha256};

use crate::entity::compile_entity_assets_with_report;

mod bake;
mod block_entity;
mod blocks;
mod carried;
mod cube;
mod model;
mod shapes;
mod shield;
mod sprites;

#[cfg(test)]
mod tests;

#[derive(Debug)]
pub struct CompiledIconCarrier {
    pub bytes: Vec<u8>,
    pub report: IconCompileReport,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IconCompileReport {
    pub source_manifest_sha256: [u8; 32],
    pub carrier_sha256: [u8; 32],
    pub sprites: usize,
    pub entries: usize,
    pub sprite_visuals: usize,
    /// Native GUI model icons, not raw model UV sheets.
    pub model_item_visuals: usize,
    pub alias_entries: usize,
    /// Vertical animation strips reduced to their first recorded frame.
    pub animation_strips: usize,
    /// Raster sources outside the flat-icon bounds, skipped and counted.
    pub skipped_oversized: usize,
    pub block_visuals: usize,
    /// Block items drawn as their flat carried texture.
    pub flat_block_visuals: usize,
    /// Non-cube 3D block items drawn from their isolated world template.
    pub model_block_visuals: usize,
    /// Carried six-face sheets reused for first-person and inventory rendering.
    pub carried_block_sheets: usize,
    pub skipped_blocks: usize,
    /// Item identifiers of block items left without an icon.
    pub unresolved_block_items: Vec<Box<str>>,
    /// Geometry, material, texture, and alpha refusals in that order.
    pub block_refusals: [usize; 4],
    pub block_registry_sha256: Option<[u8; 32]>,
    pub block_policy: Option<&'static str>,
}

pub fn compile_icon_assets(
    root: &Path,
    source_manifest: &[u8],
) -> Result<CompiledIconCarrier, AssetError> {
    compile(root, source_manifest, None)
}

/// Adds bounded ordinary opaque-cube thumbnails after all original sprites.
/// Other block presentation remains unavailable; side shading is provisional.
pub fn compile_icon_assets_with_blocks(
    root: &Path,
    source_manifest: &[u8],
    world: &assets::RuntimeAssets,
) -> Result<CompiledIconCarrier, AssetError> {
    compile(root, source_manifest, Some(world))
}

fn compile(
    root: &Path,
    source_manifest: &[u8],
    world: Option<&assets::RuntimeAssets>,
) -> Result<CompiledIconCarrier, AssetError> {
    let compilation = compile_entity_assets_with_report(root, source_manifest)?;
    let shield_icon = shield::compile(root, &compilation)?;
    let compiled = compilation.assets;
    if let Some(world) = world {
        cube::validate_world(
            world,
            compiled.source_manifest_sha256,
            compiled.block_visual_count as usize,
        )?;
    }
    let icon_blocks = world.map(|_| blocks::IconBlocks::read(root)).transpose()?;
    let mut block_plan = BTreeMap::new();
    let mut flat_plan = BTreeMap::new();
    if let (Some(world), Some(flat)) = (world, icon_blocks.as_ref()) {
        for visual in compiled.item_visuals.iter() {
            let ItemVisualDefinitionRoute::BlockItem {
                block_visual: block,
            } = visual.route
            else {
                continue;
            };
            if flat.is_flat(world, block) {
                flat_plan
                    .entry(block.0)
                    .or_insert_with(|| flat.texture_path(block));
            } else if !block_plan.contains_key(&block.0) {
                if block_plan.len() == MAX_ICON_BLOCK_SHEETS {
                    return Err(cube::invalid("block icon route count exceeds bound"));
                }
                block_plan.insert(block.0, cube::Cube::read(world, block));
            }
        }
    }
    let mut sprites: Vec<IconSprite> = Vec::new();
    let mut sprite_baker = sprites::SpriteBaker::default();
    let mut entries: Vec<IconEntry> = Vec::new();
    let mut sprite_visuals = 0usize;
    let mut model_item_visuals = 0usize;
    let mut shield_sprite = None;

    let mut visual_sprites: Vec<Option<u32>> = Vec::with_capacity(compiled.item_visuals.len());
    for visual in compiled.item_visuals.iter() {
        // Source filenames remain available even when the item draws an authored model.
        let source_sprite = match visual.route {
            ItemVisualDefinitionRoute::Sprite { texture } => sprite_baker.bake(
                root,
                &compiled,
                texture.source,
                &mut sprites,
                assets::facts::pack::rules().default_item_tint(&visual.key.identifier),
            )?,
            _ => None,
        };
        let sprite = if visual.key.identifier.as_ref() == assets::gui_item::SHIELD_IDENTIFIER {
            if let Some(icon) = shield_icon.as_ref() {
                model_item_visuals += 1;
                Some(*shield_sprite.get_or_insert_with(|| {
                    let index = sprites.len() as u32;
                    sprites.push(icon.clone());
                    index
                }))
            } else {
                None
            }
        } else {
            match visual.route {
                ItemVisualDefinitionRoute::Sprite { .. } => {
                    sprite_visuals += 1;
                    source_sprite
                }
                ItemVisualDefinitionRoute::BlockItem { .. }
                | ItemVisualDefinitionRoute::EmptyHand
                | ItemVisualDefinitionRoute::Missing => None,
            }
        };
        if let Some(sprite) = sprite {
            entries.push(IconEntry {
                identifier: visual.key.identifier.clone(),
                metadata: visual.key.metadata,
                sprite,
            });
        }
        visual_sprites.push(sprite);
    }
    for strip in &assets::icon::dial::DIAL_STRIPS {
        for (frame, sprite) in sprites::strip_frames(root, &compiled, strip.strip_path)?
            .into_iter()
            .enumerate()
        {
            entries.push(IconEntry {
                identifier: strip.frames_identifier.into(),
                metadata: frame as u32,
                sprite: sprites.len() as u32,
            });
            sprites.push(sprite);
        }
    }
    let bake::BakedBlocks {
        flat_sprites,
        model_sprites,
        block_sprites,
        block_sheets,
        gui_block_sheets,
        block_models,
    } = bake::run(
        root,
        world,
        icon_blocks.as_ref(),
        &flat_plan,
        &block_plan,
        &compiled,
        &mut sprites,
    )?;
    let mut block_visuals = 0usize;
    let mut flat_block_visuals = 0usize;
    let mut model_block_visuals = 0usize;
    let mut skipped_blocks = 0usize;
    let mut block_refusals = [0usize; 4];
    let mut unresolved_block_items = Vec::new();
    for (index, visual) in compiled.item_visuals.iter().enumerate() {
        if let ItemVisualDefinitionRoute::BlockItem {
            block_visual: block,
        } = visual.route
        {
            let flat_sprite = flat_sprites.get(&block.0);
            let model_sprite = model_sprites
                .get(&(block.0, visual.key.metadata))
                .or_else(|| model_sprites.get(&(block.0, 0)));
            flat_block_visuals += usize::from(flat_sprite.is_some());
            model_block_visuals += usize::from(model_sprite.is_some());
            if let Some(&sprite) = flat_sprite
                .or(model_sprite)
                .or_else(|| block_sprites.get(&block.0))
            {
                block_visuals += 1;
                visual_sprites[index] = Some(sprite);
                entries.push(IconEntry {
                    identifier: visual.key.identifier.clone(),
                    metadata: visual.key.metadata,
                    sprite,
                });
            } else if world.is_some() {
                skipped_blocks += 1;
                unresolved_block_items.push(visual.key.identifier.clone());
                if let Some(Err(reason)) = block_plan.get(&block.0) {
                    block_refusals[*reason as usize] += 1;
                }
            }
        }
    }
    let mut alias_entries = 0usize;
    for alias in compiled.item_visual_aliases.iter() {
        if let Some(sprite) = visual_sprites[alias.visual.0 as usize] {
            alias_entries += 1;
            entries.push(IconEntry {
                identifier: alias.key.identifier.clone(),
                metadata: alias.key.metadata,
                sprite,
            });
        }
    }
    bake_spawn_egg_sources(root, &compiled, &mut sprite_baker, &mut sprites)?;
    entries.sort_by(|a, b| {
        (a.identifier.as_ref(), a.metadata).cmp(&(b.identifier.as_ref(), b.metadata))
    });

    let source_sprites = sprite_baker
        .sources
        .iter()
        .map(|(path, sprite)| assets::icon::IconSource {
            path: path.clone(),
            sprite: *sprite,
        })
        .collect::<Vec<_>>();
    let bytes = encode_icon_catalog_with_gui_cube_sheets(
        compiled.source_manifest_sha256,
        &sprites,
        &entries,
        &block_sheets,
        &block_models,
        &source_sprites,
        &gui_block_sheets,
    )?;
    Ok(CompiledIconCarrier {
        report: IconCompileReport {
            source_manifest_sha256: compiled.source_manifest_sha256,
            carrier_sha256: Sha256::digest(&bytes).into(),
            sprites: sprites.len(),
            entries: entries.len(),
            sprite_visuals,
            model_item_visuals,
            alias_entries,
            animation_strips: sprite_baker.animation_strips,
            skipped_oversized: sprite_baker.skipped_oversized,
            block_visuals,
            flat_block_visuals,
            model_block_visuals,
            carried_block_sheets: block_sheets.len(),
            skipped_blocks,
            unresolved_block_items,
            block_refusals,
            block_registry_sha256: world.map(|world| world.provenance().block_registry_sha256),
            block_policy: world.map(|_| cube::POLICY),
        },
        bytes,
    })
}

/// Bakes the pinned legacy spawn egg variants, including the shared mask, so session icons can
/// resolve an authored `texture_index` and colour authored eggs without the pinned item atlas.
fn bake_spawn_egg_sources(
    root: &Path,
    compiled: &assets::CompiledEntityAssets,
    baker: &mut sprites::SpriteBaker,
    sprites: &mut Vec<IconSprite>,
) -> Result<(), AssetError> {
    for path in assets::icon::spawn_egg_atlas().textures() {
        let Some(source) = source_index(compiled, path) else {
            continue;
        };
        baker.bake(root, compiled, source, sprites, None)?;
    }
    Ok(())
}

/// Finds the compiled raster a generated atlas path names without assuming one image extension.
fn source_index(compiled: &assets::CompiledEntityAssets, stem: &str) -> Option<u32> {
    let index = compiled.sources.iter().position(|source| {
        source
            .path
            .strip_suffix(".png")
            .or_else(|| source.path.strip_suffix(".tga"))
            == Some(stem)
    })?;
    u32::try_from(index).ok()
}

/// A 3D inventory thumbnail of state `visual` of a session block overlay; `None` when it has no
/// drawable geometry or needs a biome tint.
#[must_use]
pub fn overlay_block_icon(
    overlay: &assets::BlockOverlay,
    visual: usize,
    base: Option<&assets::RuntimeAssets>,
) -> Option<IconSprite> {
    model::Model::overlay(overlay, visual, base, None)
        .ok()
        .map(|model| model.raster())
}

/// The inventory thumbnail of `world`'s state `visual` with its current textures, as the icon
/// carrier baked it; `None` when it has no drawable geometry or needs a biome tint.
#[must_use]
pub fn world_block_icon(
    world: &assets::RuntimeAssets,
    visual: assets::BlockVisualId,
) -> Option<IconSprite> {
    let kind = assets::pinned_block_identity(visual.0)
        .map(|(name, _)| assets::facts::block_render_fact(name).kind)
        .unwrap_or_default();
    model::Model::read(world, visual, kind)
        .ok()
        .map(|model| model.raster())
}

/// Draws a carried cube from six overlay-local materials without changing its world binding.
#[must_use]
pub fn overlay_cube_icon(
    overlay: &assets::BlockOverlay,
    faces: [u32; 6],
    base: Option<&assets::RuntimeAssets>,
) -> Option<IconSprite> {
    model::Model::overlay_cube(overlay, faces, base)
        .ok()
        .map(|model| model.raster())
}

/// Draws a block thumbnail with explicit carried colours for its biome-tinted materials.
/// Each material is prepared once and shared by its faces. Unresolved tints and unsupported
/// material operations still reject the thumbnail.
#[must_use]
pub fn overlay_block_icon_with_tint(
    overlay: &assets::BlockOverlay,
    visual: usize,
    base: Option<&assets::RuntimeAssets>,
    tint: &dyn Fn(u32) -> Option<[u8; 3]>,
) -> Option<IconSprite> {
    model::Model::overlay(overlay, visual, base, Some(tint))
        .ok()
        .map(|model| model.raster())
}

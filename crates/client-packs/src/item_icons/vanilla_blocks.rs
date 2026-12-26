//! Carried vanilla block bindings published through the existing session icon consumers.

use super::{BlockIcons, MAX_SESSION_ICONS};
use assets::{
    IconBlockModel, ItemVisualDefinitionRoute, RuntimeAssets, RuntimeEntityAssets,
    RuntimeIconCatalog, VisualKind,
};
use block_overlay::CompiledBlockOverlay;
use client_ui::ui_runtime::presentation::SessionIcon;
use std::{
    collections::BTreeMap,
    sync::{Arc, OnceLock},
};

struct Route {
    identifier: Arc<str>,
    metadata: u32,
    visual: u32,
}
static ROUTES: OnceLock<Vec<Route>> = OnceLock::new();
/// The startup thumbnails drawn from a world state's geometry.
static MODELS: OnceLock<Vec<IconBlockModel>> = OnceLock::new();

/// Retains item-to-block identities from the same immutable item carrier as sprite routes, and
/// the thumbnails of a matching icon carrier.
pub(super) fn install(entities: &RuntimeEntityAssets, icons: &RuntimeIconCatalog) {
    if icons.source_manifest_sha256() == entities.source_manifest_sha256() {
        let _ = MODELS.set(redrawable_models(icons));
    }
    let _ = ROUTES.set(
        entities
            .item_visuals()
            .iter()
            .filter_map(|item| {
                let ItemVisualDefinitionRoute::BlockItem { block_visual } = item.route else {
                    return None;
                };
                Some(Route {
                    identifier: Arc::from(item.key.identifier.as_ref()),
                    metadata: item.key.metadata,
                    visual: block_visual.0,
                })
            })
            .collect(),
    );
}

/// The thumbnails a world model can redraw. A block with a GUI sheet has slot-only art, such as
/// the chiseled bookshelf's front, which its world model turns away from the icon camera.
fn redrawable_models(icons: &RuntimeIconCatalog) -> Vec<IconBlockModel> {
    let gui_only = icons.gui_block_sheets();
    icons
        .block_models()
        .iter()
        .filter(|model| {
            gui_only
                .binary_search_by_key(&model.visual.0, |sheet| sheet.visual.0)
                .is_err()
        })
        .copied()
        .collect()
}

/// Adds changed carried thumbnails and cube sheets while retaining their metadata indices.
pub(crate) fn append(
    base: &RuntimeAssets,
    compiled: &CompiledBlockOverlay,
    icons: &mut BlockIcons,
) {
    let Some(routes) = ROUTES.get() else {
        return;
    };
    append_routes(base, compiled, icons, routes);
}

/// Prepares the supplied carrier routes without changing the installed process-wide inventory.
fn append_routes(
    base: &RuntimeAssets,
    compiled: &CompiledBlockOverlay,
    icons: &mut BlockIcons,
    routes: &[Route],
) {
    for route in routes {
        if icons.icons.len() >= MAX_SESSION_ICONS && icons.block_sheets.len() >= MAX_SESSION_ICONS {
            break;
        }
        let Ok(index) = compiled
            .vanilla_carried
            .binary_search_by_key(&route.visual, |entry| entry.visual)
        else {
            continue;
        };
        let carried = &compiled.vanilla_carried[index];
        let faces = carried.faces;
        let block = base.resolve(assets::NetworkIdMode::Sequential, route.visual);
        if block.kind() != VisualKind::Cube {
            continue;
        }
        if icons.icons.len() < MAX_SESSION_ICONS
            && let Some(sprite) =
                pack_entity_compiler::overlay_cube_icon(&compiled.overlay, faces, None)
        {
            icons.icons.push(session_icon(route, sprite));
        }
        if icons.block_sheets.len() < MAX_SESSION_ICONS
            && let Some(sheet) =
                render_model::equipment::blocks::overlay_face_sheet(&compiled.overlay, faces, None)
        {
            icons.block_sheets.push(session_icon(route, sheet));
            let flags = faces.iter().fold(0, |flags, &id| {
                flags | compiled.overlay.materials[id as usize].flags
            });
            icons
                .block_material_flags
                .insert(Arc::clone(&route.identifier), flags);
        }
    }
}

/// Redraws the startup thumbnails of shaped blocks, such as carpets, slabs and stairs, whose
/// textures `world` replaced.
pub(crate) fn append_thumbnails(world: &RuntimeAssets, icons: &mut BlockIcons) {
    if let Some(models) = MODELS.get() {
        icons.thumbnails = thumbnails(world, models);
    }
}

/// The redrawn thumbnails among `models`, by startup sprite.
fn thumbnails(world: &RuntimeAssets, models: &[IconBlockModel]) -> BTreeMap<u32, SessionIcon> {
    models
        .iter()
        .filter(|model| world.is_retextured(model.visual))
        .filter_map(|model| {
            let sprite = pack_entity_compiler::world_block_icon(world, model.visual)?;
            let name = assets::pinned_block_identity(model.visual.0).map_or("", |(name, _)| name);
            Some((model.sprite, icon(name.into(), 0, sprite)))
        })
        .collect()
}

/// Shares the route's identifier and metadata across the thumbnail and carried sheet.
fn session_icon(route: &Route, sprite: assets::IconSprite) -> SessionIcon {
    icon(Arc::clone(&route.identifier), route.metadata, sprite)
}

fn icon(identifier: Arc<str>, metadata: u32, sprite: assets::IconSprite) -> SessionIcon {
    SessionIcon {
        identifier,
        metadata,
        width: u32::from(sprite.width),
        height: u32::from(sprite.height),
        rgba8: sprite.rgba8.to_vec().into_boxed_slice(),
    }
}

#[cfg(test)]
mod tests;

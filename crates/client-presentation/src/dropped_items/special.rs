//! Admits dedicated item geometry from the currently installed block-entity artwork.

use super::*;
use render_model::block_entity::PreparedHeldBlockModels;

/// Resolves a legacy color aux item to its flattened sibling unless a palette block takes precedence.
pub(super) fn identifier<'a>(identifier: &'a str, identity: &assets::ItemStackIdentity) -> &'a str {
    if identity.block_runtime_id == 0 {
        assets::facts::legacy_color_variant(identifier, identity.metadata).unwrap_or(identifier)
    } else {
        identifier
    }
}

/// Keys a dedicated startup model by its source after earlier artwork routes were refused.
pub(super) fn model<'a>(
    source: Option<&'a PreparedHeldBlockModels>,
    identifier: &str,
) -> Option<(ModelKey, DroppedItemShape, &'a DroppedItemBlock)> {
    let source = source?;
    let (rig, shape, model) = source.dropped_model(identifier)?;
    Some((
        ModelKey::HeldBlock {
            artwork: source.identity(),
            rig,
        },
        shape,
        model,
    ))
}

/// Resolves an actor's carried block, using dedicated block-entity geometry when the terrain
/// carrier has no drawable model. Ordinary cubes keep composed carried faces unless retextured.
pub(super) fn carried_block_model(
    cache: &mut ModelCache,
    icons: &UiPresentationRuntime,
    assets: &RuntimeAssets,
    held_models: Option<&PreparedHeldBlockModels>,
    mode: NetworkIdMode,
    id: u32,
) -> Option<u32> {
    let visual = prepared_block_visual(Some((mode, id)), Some(assets));
    let startup_art =
        visual.is_some_and(|visual| !assets.is_retextured(assets::BlockVisualId(visual)));
    let terrain = if startup_art {
        DroppedItemPublisher::carried_block_model(cache, icons, assets, mode, id)
            .or_else(|| DroppedItemPublisher::block_model(cache, assets, mode, id))
    } else {
        DroppedItemPublisher::block_model(cache, assets, mode, id)
            .or_else(|| DroppedItemPublisher::carried_block_model(cache, icons, assets, mode, id))
    };
    terrain.or_else(|| {
        let (identifier, _) = assets::pinned_block_identity(visual?)?;
        let (key, _, block) = model(held_models, identifier)?;
        cache.model(
            key,
            || {
                render_model::dropped_item::ItemModelCost::from_model(&DroppedItemModel::Block(
                    block.clone(),
                ))
            },
            || Some(DroppedItemModel::Block(block.clone())),
        )
    })
}

/// Places `model` in its holder: a shield takes its display adjustment, and blocks take the
/// holder's block pose where it has one.
pub(super) fn held_rows(
    model: &DroppedItemModel,
    placement: &render_model::StaticItemPlacement,
) -> [[f32; 4]; 3] {
    let rows = placement.world_from_item;
    match model {
        DroppedItemModel::Block(_)
            if placement.identifier.as_ref() == assets::gui_item::SHIELD_IDENTIFIER =>
        {
            render_model::equipment::shield::framed_transform(rows)
        }
        DroppedItemModel::Block(_) | DroppedItemModel::Cube(_) => {
            placement.world_from_block.unwrap_or(rows)
        }
        _ => rows,
    }
}

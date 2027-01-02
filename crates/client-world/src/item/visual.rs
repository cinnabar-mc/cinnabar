use std::ops::Range;

use assets::{
    BlockVisualId, ItemVisualDefinitionRoute, ItemVisualId, ItemVisualKey, ItemVisualRoute,
    RuntimeEntityAssets,
};

use super::{CanonicalItemRegistryRecord, ItemStateStore};

#[cfg(test)]
#[path = "visual_route_tests.rs"]
mod tests;

#[cfg(test)]
thread_local! {
    /// Identifier searches over the whole visual tables, for cost tests.
    static TABLE_SEARCHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// One identifier's entries in the sorted visual and alias tables of the assets it was located
/// in; meaningless with any other assets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VisualVariants {
    visuals: Range<usize>,
    aliases: Range<usize>,
}

impl VisualVariants {
    /// Finds the identifier's entries, so later lookups compare only metadata.
    pub(super) fn locate(identifier: &str, assets: Option<&RuntimeEntityAssets>) -> Self {
        #[cfg(test)]
        TABLE_SEARCHES.set(TABLE_SEARCHES.get() + 1);
        assets.map_or(
            Self {
                visuals: 0..0,
                aliases: 0..0,
            },
            |assets| Self {
                visuals: span(assets.item_visuals(), identifier, |visual| &visual.key),
                aliases: span(assets.item_visual_aliases(), identifier, |alias| &alias.key),
            },
        )
    }

    /// The route compiled for exactly this metadata value.
    fn exact(&self, assets: &RuntimeEntityAssets, metadata: u32) -> Option<ItemVisualRoute> {
        let visuals = &assets.item_visuals()[self.visuals.clone()];
        if let Ok(offset) = visuals.binary_search_by_key(&metadata, |visual| visual.key.metadata) {
            return Some(match visuals[offset].route {
                ItemVisualDefinitionRoute::Sprite { .. } => {
                    ItemVisualRoute::Compiled(ItemVisualId((self.visuals.start + offset) as u32))
                }
                ItemVisualDefinitionRoute::BlockItem { block_visual } => {
                    ItemVisualRoute::BlockItem(BlockVisualId(block_visual.0))
                }
                ItemVisualDefinitionRoute::EmptyHand => ItemVisualRoute::EmptyHand,
                ItemVisualDefinitionRoute::Missing => ItemVisualRoute::Missing,
            });
        }
        let aliases = &assets.item_visual_aliases()[self.aliases.clone()];
        aliases
            .binary_search_by_key(&metadata, |alias| alias.key.metadata)
            .ok()
            .map(|offset| ItemVisualRoute::Compiled(aliases[offset].visual))
    }

    /// Resolves an exact visual, using the base block only when aux cannot select a state.
    /// Sprite items keep their metadata-specific visual rules.
    fn route(
        &self,
        assets: &RuntimeEntityAssets,
        identifier: &str,
        metadata: u32,
        block_runtime_id: i32,
    ) -> ItemVisualRoute {
        self.exact(assets, metadata)
            .or_else(|| {
                (metadata != 0 && block_runtime_id == 0)
                    .then(|| self.exact(assets, 0))
                    .flatten()
                    .filter(|route| {
                        matches!(route, ItemVisualRoute::BlockItem(_))
                            && !assets::facts::block_item_has_aux_states(identifier)
                    })
            })
            .unwrap_or(ItemVisualRoute::Missing)
    }
}

/// The contiguous entries of a key-sorted table that share an identifier.
fn span<T>(table: &[T], identifier: &str, key: impl Fn(&T) -> &ItemVisualKey) -> Range<usize> {
    let start = table.partition_point(|entry| key(entry).identifier.as_ref() < identifier);
    let len = table[start..]
        .iter()
        .take_while(|entry| key(entry).identifier.as_ref() == identifier)
        .count();
    start..start + len
}

impl ItemStateStore {
    /// Visual route for an item identifier with no stack context (e.g. the TNT block).
    pub(crate) fn visual_for_identifier(&self, identifier: &str) -> ItemVisualRoute {
        self.resolve_visual(identifier, 0, 0)
    }

    /// Resolves a visual by name, searching the compiled tables for the identifier.
    pub(crate) fn resolve_visual(
        &self,
        identifier: &str,
        metadata: u32,
        block_runtime_id: i32,
    ) -> ItemVisualRoute {
        if block_runtime_id == 0
            && let Some(variant) = assets::facts::legacy_color_variant(identifier, metadata)
        {
            return self.resolve_visual(variant, 0, block_runtime_id);
        }
        let Some(assets) = self.assets.as_deref() else {
            return ItemVisualRoute::Missing;
        };
        VisualVariants::locate(identifier, Some(assets)).route(
            assets,
            identifier,
            metadata,
            block_runtime_id,
        )
    }

    /// Resolves a registered item's visual from the entries located at registry admission.
    pub(super) fn record_visual(
        &self,
        record: &CanonicalItemRegistryRecord,
        metadata: u32,
        block_runtime_id: i32,
    ) -> ItemVisualRoute {
        if block_runtime_id == 0
            && let Some(sibling) = assets::facts::legacy_color_sibling(&record.identifier, metadata)
        {
            if let Some(sibling_record) = self.registry.get(&sibling.network_id)
                && sibling_record.identifier.as_ref() == sibling.identifier
                && let Some(assets) = self.assets.as_deref()
            {
                return sibling_record.visuals.route(
                    assets,
                    sibling.identifier,
                    0,
                    block_runtime_id,
                );
            }
            return self.resolve_visual(sibling.identifier, 0, block_runtime_id);
        }
        self.assets
            .as_deref()
            .map_or(ItemVisualRoute::Missing, |assets| {
                record
                    .visuals
                    .route(assets, &record.identifier, metadata, block_runtime_id)
            })
    }
}

/// Keeps compiled item visuals authoritative, including sprites for items that place blocks.
/// A retained block identity supplies geometry only when no compiled visual resolves.
pub(super) fn classify_retained_block(
    route: ItemVisualRoute,
    block_runtime_id: i32,
) -> ItemVisualRoute {
    if block_runtime_id == 0
        || matches!(
            route,
            ItemVisualRoute::Compiled(_) | ItemVisualRoute::BlockItem(_)
        )
    {
        return route;
    }
    ItemVisualRoute::RetainedBlock { block_runtime_id }
}

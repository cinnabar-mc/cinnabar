use super::*;
use std::sync::Arc;

use protocol::NetworkItemStack;
use sha2::{Digest, Sha256};

use assets::{ItemTextureReference, ItemVisualAlias, ItemVisualDefinition};

#[test]
fn sprite_items_keep_their_visual_when_the_stack_carries_a_placed_block() {
    let sprite = ItemVisualRoute::Compiled(ItemVisualId(7));
    for block_runtime_id in [1, i32::MIN] {
        assert_eq!(classify_retained_block(sprite, block_runtime_id), sprite);
    }
    let block = ItemVisualRoute::BlockItem(BlockVisualId(3));
    assert_eq!(classify_retained_block(block, 1), block);
    assert_eq!(
        classify_retained_block(ItemVisualRoute::Missing, i32::MIN),
        ItemVisualRoute::RetainedBlock {
            block_runtime_id: i32::MIN,
        }
    );
}

const TERRACOTTA: &str = "minecraft:blue_terracotta";

/// Builds a one-item catalog; see [`catalog_assets`].
fn item_assets(
    identifier: &str,
    visuals: &[(u32, ItemVisualDefinitionRoute)],
    aliases: &[(u32, u32)],
) -> Arc<RuntimeEntityAssets> {
    let visuals: Vec<_> = visuals
        .iter()
        .map(|&(metadata, route)| (identifier, metadata, route))
        .collect();
    let aliases: Vec<_> = aliases
        .iter()
        .map(|&(metadata, visual)| (identifier, metadata, visual))
        .collect();
    catalog_assets(&visuals, &aliases)
}

/// Builds a small catalog from key-sorted rows, mapping alias keys to dense visual indices.
/// Sprite routes share one synthetic raster source.
fn catalog_assets(
    visuals: &[(&str, u32, ItemVisualDefinitionRoute)],
    aliases: &[(&str, u32, u32)],
) -> Arc<RuntimeEntityAssets> {
    let mut compiled = assets::carriers::startup::test_carriers::synthetic_entity_assets(1);
    let mut sources = compiled.sources.into_vec();
    let raster_source = sources.len() as u32;
    sources.push(assets::EntityAssetSource {
        path: "textures/items/fixture.png".into(),
        ..sources[0].clone()
    });
    compiled.sources = sources.into();
    compiled.block_visual_count = visuals
        .iter()
        .filter_map(|(_, _, route)| match route {
            ItemVisualDefinitionRoute::BlockItem { block_visual } => Some(block_visual.0 + 1),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    compiled.item_visuals = visuals
        .iter()
        .map(|&(identifier, metadata, route)| ItemVisualDefinition {
            key: ItemVisualKey {
                identifier: identifier.into(),
                metadata,
            },
            source: 0,
            route: match route {
                ItemVisualDefinitionRoute::Sprite { texture } => {
                    ItemVisualDefinitionRoute::Sprite {
                        texture: ItemTextureReference {
                            source: raster_source,
                            ..texture
                        },
                    }
                }
                route => route,
            },
            grip: assets::item::grip::ItemGrip::Unresolved,
            glint: assets::item::glint::ItemGlint::Unresolved,
            fuel: assets::item::fuel::ItemFuel::Unresolved,
            armour: assets::item::armour::ItemArmour::Unresolved,
            durability: assets::item::durability::ItemDurability::Unresolved,
            first_person: assets::ItemDisplayTransform::identity(),
            third_person: assets::ItemDisplayTransform::identity(),
            dropped: assets::ItemDisplayTransform::identity(),
        })
        .collect();
    compiled.item_visual_aliases = aliases
        .iter()
        .map(|&(identifier, metadata, visual)| ItemVisualAlias {
            key: ItemVisualKey {
                identifier: identifier.into(),
                metadata,
            },
            visual: ItemVisualId(visual),
        })
        .collect();
    Arc::new(RuntimeEntityAssets::from_compiled(compiled.with_unresolved_item_use()).unwrap())
}

/// Servers may still send a flattened block item with its legacy colour as the aux value;
/// the item keeps drawing the block it places instead of an unresolved route.
#[test]
fn legacy_aux_values_without_retained_blocks_draw_the_base_block() {
    let store = ItemStateStore::with_assets(item_assets(
        TERRACOTTA,
        &[(
            0,
            ItemVisualDefinitionRoute::BlockItem {
                block_visual: BlockVisualId(0),
            },
        )],
        &[],
    ));
    let network_id = protocol::vanilla_item_registry()
        .iter()
        .find(|entry| entry.identifier.as_ref() == TERRACOTTA)
        .unwrap()
        .network_id;
    for metadata in [0, 11] {
        let stack = NetworkItemStack {
            network_id,
            metadata,
            stack_network_id: -1,
            count: 64,
            nbt_digest: Sha256::digest([]).into(),
            block_runtime_id: 0,
            extra_data: Arc::from([]),
        };
        assert_eq!(
            store.canonicalize(&stack).unwrap().visual,
            ItemVisualRoute::BlockItem(BlockVisualId(0)),
            "aux {metadata} without a retained block"
        );
    }
}

/// A missing route cannot use the base block when aux selects another block state.
#[test]
fn legacy_aux_values_with_state_selection_keep_the_unresolved_route() {
    for identifier in ["minecraft:stone", "minecraft:dirt", "minecraft:oak_stairs"] {
        let store = ItemStateStore::with_assets(item_assets(
            identifier,
            &[(
                0,
                ItemVisualDefinitionRoute::BlockItem {
                    block_visual: BlockVisualId(0),
                },
            )],
            &[],
        ));
        assert_eq!(
            store.resolve_visual(identifier, 1, 0),
            ItemVisualRoute::Missing,
            "{identifier} aux 1 needs a state-specific route"
        );
    }
}

/// Missing metadata routes must keep the block identity supplied by the stack.
#[test]
fn legacy_aux_values_preserve_a_retained_block() {
    let identifier = "minecraft:oak_log";
    let store = ItemStateStore::with_assets(item_assets(
        identifier,
        &[(
            0,
            ItemVisualDefinitionRoute::BlockItem {
                block_visual: BlockVisualId(0),
            },
        )],
        &[],
    ));
    let network_id = protocol::vanilla_item_registry()
        .iter()
        .find(|entry| entry.identifier.as_ref() == identifier)
        .unwrap()
        .network_id;
    for block_runtime_id in [1, i32::MIN] {
        let stack = NetworkItemStack {
            network_id,
            metadata: 1,
            stack_network_id: -1,
            count: 1,
            nbt_digest: Sha256::digest([]).into(),
            block_runtime_id,
            extra_data: Arc::from([]),
        };
        assert_eq!(
            store.canonicalize(&stack).unwrap().visual,
            ItemVisualRoute::RetainedBlock { block_runtime_id },
        );
    }
}

#[test]
fn legacy_block_fallback_does_not_select_a_base_sprite() {
    let identifier = "minecraft:arrow";
    let store = ItemStateStore::with_assets(item_assets(
        identifier,
        &[(
            0,
            ItemVisualDefinitionRoute::Sprite {
                texture: ItemTextureReference {
                    source: 0,
                    variant: 0,
                },
            },
        )],
        &[],
    ));
    assert_eq!(
        store.resolve_visual(identifier, 0, 0),
        ItemVisualRoute::Compiled(ItemVisualId(0))
    );
    assert_eq!(
        store.resolve_visual(identifier, 65, 0),
        ItemVisualRoute::Missing
    );
}

#[test]
fn exact_alias_keeps_priority_over_a_base_block_visual() {
    let store = ItemStateStore::with_assets(item_assets(
        TERRACOTTA,
        &[
            (
                0,
                ItemVisualDefinitionRoute::BlockItem {
                    block_visual: BlockVisualId(0),
                },
            ),
            (
                2,
                ItemVisualDefinitionRoute::Sprite {
                    texture: ItemTextureReference {
                        source: 0,
                        variant: 0,
                    },
                },
            ),
        ],
        &[(11, 1)],
    ));
    assert_eq!(
        store.resolve_visual(TERRACOTTA, 11, 0),
        ItemVisualRoute::Compiled(ItemVisualId(1))
    );
}

const ARROW: &str = "minecraft:arrow";
const BOW: &str = "minecraft:bow";
const OAK_LOG: &str = "minecraft:oak_log";

const SPRITE: ItemVisualDefinitionRoute = ItemVisualDefinitionRoute::Sprite {
    texture: ItemTextureReference {
        source: 0,
        variant: 0,
    },
};

/// A placed-block route.
const fn block(block_visual: u32) -> ItemVisualDefinitionRoute {
    ItemVisualDefinitionRoute::BlockItem {
        block_visual: BlockVisualId(block_visual),
    }
}

/// The network id the retail registry gives an identifier.
fn retail_id(identifier: &str) -> i32 {
    protocol::vanilla_item_registry()
        .iter()
        .find(|entry| entry.identifier.as_ref() == identifier)
        .unwrap()
        .network_id
}

/// One item of the given id and metadata without NBT.
fn plain_stack(network_id: i32, metadata: u32, block_runtime_id: i32) -> NetworkItemStack {
    NetworkItemStack {
        network_id,
        metadata,
        count: 1,
        block_runtime_id,
        ..Default::default()
    }
}

/// Resolves a visual by searching the whole tables for the full key.
fn full_key_visual(
    assets: &RuntimeEntityAssets,
    identifier: &str,
    metadata: u32,
    block_runtime_id: i32,
) -> ItemVisualRoute {
    let exact = |metadata| {
        let key = ItemVisualKey {
            identifier: identifier.into(),
            metadata,
        };
        let visuals = assets.item_visuals();
        if let Ok(index) = visuals.binary_search_by(|visual| visual.key.cmp(&key)) {
            return Some(match visuals[index].route {
                ItemVisualDefinitionRoute::Sprite { .. } => {
                    ItemVisualRoute::Compiled(ItemVisualId(index as u32))
                }
                ItemVisualDefinitionRoute::BlockItem { block_visual } => {
                    ItemVisualRoute::BlockItem(block_visual)
                }
                ItemVisualDefinitionRoute::EmptyHand => ItemVisualRoute::EmptyHand,
                ItemVisualDefinitionRoute::Missing => ItemVisualRoute::Missing,
            });
        }
        let aliases = assets.item_visual_aliases();
        aliases
            .binary_search_by(|alias| alias.key.cmp(&key))
            .ok()
            .map(|index| ItemVisualRoute::Compiled(aliases[index].visual))
    };
    exact(metadata)
        .or_else(|| {
            (metadata != 0
                && block_runtime_id == 0
                && !assets::facts::block_item_has_aux_states(identifier))
            .then(|| exact(0))
            .flatten()
            .filter(|route| matches!(route, ItemVisualRoute::BlockItem(_)))
        })
        .unwrap_or(ItemVisualRoute::Missing)
}

/// Checks that each id in `names` has that identifier and the full-key visual, by stack and by name.
fn assert_matches_full_key_search(
    store: &ItemStateStore,
    assets: &RuntimeEntityAssets,
    names: &[(i32, &str)],
) {
    for &(network_id, identifier) in names {
        for metadata in [0, 1, 2, 5, 11, 65, u32::MAX] {
            for block_runtime_id in [0, 1, i32::MIN] {
                let expected = full_key_visual(assets, identifier, metadata, block_runtime_id);
                let context = format!("{identifier}:{metadata} block {block_runtime_id}");
                let item = store
                    .canonicalize(&plain_stack(network_id, metadata, block_runtime_id))
                    .unwrap();
                assert_eq!(item.identifier.as_deref(), Some(identifier), "{context}");
                assert_eq!(
                    item.visual,
                    classify_retained_block(expected, block_runtime_id),
                    "{context}"
                );
                assert_eq!(
                    store.resolve_visual(identifier, metadata, block_runtime_id),
                    expected,
                    "{context}"
                );
            }
        }
    }
}

/// Entries located for one registry or pack must not survive into the next one.
#[test]
fn located_visuals_match_a_full_key_search_across_registry_and_pack_changes() {
    let first = catalog_assets(
        &[
            (ARROW, 0, SPRITE),
            (ARROW, 2, SPRITE),
            (TERRACOTTA, 0, block(0)),
            (TERRACOTTA, 2, SPRITE),
            (OAK_LOG, 0, block(1)),
            (OAK_LOG, 1, block(2)),
        ],
        &[(ARROW, 5, 1), (TERRACOTTA, 11, 3), (BOW, 0, 0)],
    );
    // Every surviving item sits at a different index than in the first pack.
    let second = catalog_assets(
        &[
            ("custom:tool", 0, SPRITE),
            (TERRACOTTA, 0, block(0)),
            (BOW, 0, SPRITE),
            (OAK_LOG, 0, SPRITE),
        ],
        &[(ARROW, 0, 2)],
    );
    let [arrow, terracotta, bow, oak_log] = [ARROW, TERRACOTTA, BOW, OAK_LOG].map(retail_id);
    let retail = [
        (arrow, ARROW),
        (terracotta, TERRACOTTA),
        (bow, BOW),
        (oak_log, OAK_LOG),
    ];
    let custom = 10_001;
    // A server may give the same ids to other items and add its own.
    let mut entries = protocol::vanilla_item_registry().to_vec();
    for entry in &mut entries {
        if entry.network_id == arrow {
            entry.network_id = oak_log;
        } else if entry.network_id == oak_log {
            entry.network_id = arrow;
        }
    }
    let mut tool = entries[0].clone();
    tool.network_id = custom;
    tool.identifier = Arc::from("custom:tool");
    entries.push(tool);
    let renumbered = [
        (oak_log, ARROW),
        (terracotta, TERRACOTTA),
        (bow, BOW),
        (arrow, OAK_LOG),
        (custom, "custom:tool"),
    ];

    for assets in [first, second] {
        // Sessions and pack changes build a new store.
        let mut store = ItemStateStore::with_assets(Arc::clone(&assets));
        assert_matches_full_key_search(&store, &assets, &retail);
        assert!(store.apply_registry(protocol::ItemRegistryEvent {
            entries: entries.clone().into(),
        }));
        assert_matches_full_key_search(&store, &assets, &renumbered);
        assert!(store.apply_registry(protocol::ItemRegistryEvent {
            entries: protocol::vanilla_item_registry(),
        }));
        assert_matches_full_key_search(&store, &assets, &retail);
        let removed = store.canonicalize(&plain_stack(custom, 0, 0)).unwrap();
        assert_eq!(
            (removed.identifier, removed.visual),
            (None, ItemVisualRoute::Missing)
        );
    }
}

#[test]
fn legacy_color_aux_selects_the_flattened_sibling_visual() {
    let white = "minecraft:white_stained_glass_pane";
    let magenta = "minecraft:magenta_stained_glass_pane";
    let mut store = ItemStateStore::with_assets(catalog_assets(
        &[(magenta, 0, block(1)), (white, 0, block(0))],
        &[],
    ));
    assert_eq!(
        store.resolve_visual(white, 0, 0),
        ItemVisualRoute::BlockItem(BlockVisualId(0))
    );
    assert_eq!(
        store.resolve_visual(white, 2, 0),
        ItemVisualRoute::BlockItem(BlockVisualId(1))
    );
    assert!(store.apply_registry(protocol::ItemRegistryEvent {
        entries: protocol::vanilla_item_registry(),
    }));
    assert_eq!(
        store
            .canonicalize(&plain_stack(retail_id(white), 2, 0))
            .unwrap()
            .visual,
        ItemVisualRoute::BlockItem(BlockVisualId(1))
    );
    assert_eq!(
        store
            .canonicalize(&plain_stack(retail_id(white), 2, 7))
            .unwrap()
            .visual,
        ItemVisualRoute::RetainedBlock {
            block_runtime_id: 7
        }
    );
}

/// The UI canonicalizes its stacks every frame, so that must not search by identifier again.
#[test]
fn canonicalizing_a_stack_never_searches_the_tables_by_identifier() {
    let white = "minecraft:white_stained_glass_pane";
    let magenta = "minecraft:magenta_stained_glass_pane";
    let mut store = ItemStateStore::with_assets(catalog_assets(
        &[
            (ARROW, 0, SPRITE),
            (TERRACOTTA, 0, block(0)),
            (magenta, 0, block(1)),
            (white, 0, block(0)),
        ],
        &[(ARROW, 5, 0)],
    ));
    let stacks = [
        (ARROW, 0),
        (ARROW, 5),
        (ARROW, 65),
        (TERRACOTTA, 11),
        (white, 2),
    ]
    .map(|(identifier, metadata)| plain_stack(retail_id(identifier), metadata, 0));
    let admitted = TABLE_SEARCHES.get();
    for _ in 0..100 {
        for stack in &stacks {
            store.canonicalize(stack).unwrap();
        }
    }
    assert_eq!(TABLE_SEARCHES.get(), admitted);

    store.resolve_visual(ARROW, 0, 0);
    assert_eq!(TABLE_SEARCHES.get(), admitted + 1, "a lookup by name");
    assert!(store.apply_registry(protocol::ItemRegistryEvent {
        entries: protocol::vanilla_item_registry(),
    }));
    assert!(TABLE_SEARCHES.get() > admitted + 1, "a new registry");
}

/// Stacks without NBT skip hashing but keep the digest check.
#[test]
fn stacks_without_nbt_still_need_the_empty_digest() {
    let store = ItemStateStore::diagnostic();
    let mut stack = plain_stack(retail_id(ARROW), 0, 0);
    let digest: [u8; 32] = Sha256::digest([]).into();
    assert_eq!(stack.nbt_digest, digest);
    assert!(store.canonicalize(&stack).is_some());
    stack.nbt_digest[0] ^= 1;
    assert!(store.canonicalize(&stack).is_none());
}

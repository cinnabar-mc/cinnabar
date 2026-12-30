//! The startup facts StartGame and its item registry establish before play.

use std::sync::Arc;

use bedrock_protocol_1_26_70::{
    enums::LevelGeneratorType,
    packets::{ItemRegistry, StartGame},
};

use crate::{
    BaseGameVersion, CLASSIC_OVERWORLD_RANGE, CustomBlocks, DeathRules, DimensionRange,
    GameModeUpdate, HudRules, InventoryAuthority, ItemComponents, ItemRegistryEvent,
    LEGACY_OVERWORLD_RANGE, MODERN_OVERWORLD_RANGE, PlayerGameMode, WorldBootstrap,
    WorldEnvironmentBootstrap, WorldPacketError,
    item::{normalize_item_registry, with_block_items},
};

/// Pack negotiation, StartGame and item registry facts for one session, read once at login.
/// `Default` is an otherwise empty StartGame with an empty registry.
#[derive(Clone, Debug)]
pub struct GameData {
    pub world: WorldBootstrap,
    /// The server-provided level display name, independent of its identity.
    pub level_name: Arc<str>,
    /// Initial local-player pitch and yaw in degrees, as supplied by the server.
    pub player_rotation: [f32; 2],
    /// Network NBT describing the player's synchronized properties in index order.
    pub player_property_data: Arc<[u8]>,
    pub environment: WorldEnvironmentBootstrap,
    pub settings: StartupSettings,
    /// The pack stack has its own experiments and version, independent of level settings.
    pub pack_metadata: Option<Arc<bridge::PackMetadata>>,
    pub items: StartupItems,
    /// StartGame's custom block definitions; malformed ones are skipped.
    pub custom_blocks: CustomBlocks,
    /// Every block definition StartGame carried, including vanilla and skipped ones.
    pub block_definition_count: usize,
    /// Cache candidate from the seed, level ID and name. Terrain probes establish a match.
    pub level_identity: Option<u64>,
}

/// StartGame's session settings and world rules.
#[derive(Clone, Debug, PartialEq)]
pub struct StartupSettings {
    /// The level's base game version as sent; [`crate::BaseGameVersion::parse`]
    /// resolves the effective version that version-gated behavior reads.
    pub base_game_version: String,
    /// Level experiment names and enabled states in packet order, including unknown names.
    pub experiments: Box<[(Arc<str>, bool)]>,
    /// The level's independent history flag, even if every toggle is currently off.
    pub experiments_previously_used: bool,
    /// The block-breaking negotiation, separate from authority over any one block.
    pub server_authoritative_block_breaking: bool,
    /// The retained prediction window, in ticks.
    pub rewind_history_size: i32,
    pub hardcore: bool,
    pub inventory_authority: InventoryAuthority,
    pub hud_rules: HudRules,
    pub death_rules: DeathRules,
    pub crafting_rules: crate::CraftingRules,
    pub player_game_mode: PlayerGameMode,
    /// The world default, which a later level-default sentinel resolves against.
    pub world_default_game_mode: GameModeUpdate,
    /// Whether the player follows the level default rather than a personal mode.
    pub player_game_mode_uses_world_default: bool,
    /// The overworld range StartGame's generator selects; a server overworld definition
    /// replaces it.
    pub overworld_range: DimensionRange,
}

impl StartupSettings {
    /// Only the current level toggle enables off-hand use, independently of pack or world history.
    pub fn offhand_parity(&self) -> bool {
        self.experiments
            .iter()
            .rev()
            .find(|(name, _)| &**name == "offhand_parity")
            .is_some_and(|(_, enabled)| *enabled)
    }
}

/// The StartGame item registry and the facts its component data declares.
#[derive(Clone, Debug)]
pub struct StartupItems {
    /// The admitted registry, or why normalization rejected it.
    pub registry: Result<ItemRegistryEvent, WorldPacketError>,
    /// Every registry identifier in registry order, admitted or not.
    pub identifiers: Box<[Arc<str>]>,
    /// Components retained by the admitted registry after duplicate entries are coalesced.
    pub components: Box<[(Arc<str>, ItemComponents)]>,
    /// `(identifier, item_texture key)` for each admitted item that names or implies an icon.
    pub icon_keys: Box<[(Arc<str>, Arc<str>)]>,
}

impl GameData {
    /// Reads every startup fact from the decoded StartGame and item registry.
    pub(crate) fn from_wire(start_game: &StartGame, item_registry: &ItemRegistry) -> Self {
        let movement = &start_game.movement_settings;
        let base_game_version = start_game
            .settings
            .base_game_version
            .to_string_lossy()
            .into_owned();
        Self {
            world: WorldBootstrap::from_start_game(start_game),
            level_name: Arc::from(start_game.level_name.to_string_lossy()),
            player_rotation: start_game.rotation.to_array(),
            player_property_data: Arc::from(start_game.player_property_data.0.as_ref()),
            environment: WorldEnvironmentBootstrap::from_start_game(start_game),
            pack_metadata: None,
            settings: StartupSettings {
                base_game_version: base_game_version.clone(),
                experiments: start_game
                    .settings
                    .experiments
                    .toggles
                    .iter()
                    .map(|toggle| (Arc::from(toggle.name.to_string_lossy()), toggle.enabled))
                    .collect(),
                experiments_previously_used: start_game
                    .settings
                    .experiments
                    .experiments_ever_toggled,
                server_authoritative_block_breaking: movement.server_authoritative_block_breaking,
                rewind_history_size: movement.rewind_history_size.0,
                hardcore: start_game.settings.is_hardcore,
                inventory_authority: if start_game.enable_item_stack_net_manager {
                    InventoryAuthority::Server
                } else {
                    InventoryAuthority::Client
                },
                hud_rules: HudRules::from_start_game(start_game),
                death_rules: DeathRules::from_start_game(start_game),
                crafting_rules: crate::CraftingRules::from_start_game(start_game),
                player_game_mode: PlayerGameMode::from_start_game(start_game),
                world_default_game_mode: PlayerGameMode::world_default_update_from_start_game(
                    start_game,
                ),
                player_game_mode_uses_world_default: PlayerGameMode::bootstrap_uses_world_default(
                    start_game,
                ),
                overworld_range: generator_overworld_range(
                    start_game.settings.generator_type,
                    BaseGameVersion::parse(&base_game_version),
                ),
            },
            items: StartupItems::from_wire(&with_block_items(item_registry, start_game)),
            custom_blocks: CustomBlocks::from_start_game(start_game),
            block_definition_count: start_game.block_properties.len(),
            level_identity: Some(level_identity(start_game)),
        }
    }
}

/// The level base game version that introduced the modern overworld height.
const CAVES_AND_CLIFFS_VERSION: [u16; 3] = [1, 18, 0];

/// The overworld range vanilla derives from the level generator when no overworld
/// dimension is defined. Legacy ("Old") worlds keep the 128-block Pocket Edition
/// height and unrecognised generators use 0..256. Overworld, Flat and Void use the
/// modern range unless the level's base game version predates 1.18.0, which keeps
/// the classic 256-block overworld; any version keeps the modern range.
fn generator_overworld_range(
    generator: LevelGeneratorType,
    base_game_version: BaseGameVersion,
) -> DimensionRange {
    match generator {
        LevelGeneratorType::Legacy => LEGACY_OVERWORLD_RANGE,
        LevelGeneratorType::Overworld | LevelGeneratorType::Flat | LevelGeneratorType::Void => {
            match base_game_version.version() {
                Some(version) if version < CAVES_AND_CLIFFS_VERSION => CLASSIC_OVERWORLD_RANGE,
                _ => MODERN_OVERWORLD_RANGE,
            }
        }
        LevelGeneratorType::Nether
        | LevelGeneratorType::TheEnd
        | LevelGeneratorType::Undefined
        | LevelGeneratorType::Unknown(_) => CLASSIC_OVERWORLD_RANGE,
    }
}

/// Length-framed so the seed, ID and name cannot run into one another.
fn level_identity(start_game: &StartGame) -> u64 {
    let mut bytes = start_game.settings.seed.0.to_le_bytes().to_vec();
    for text in [&start_game.level_id, &start_game.level_name] {
        bytes.extend_from_slice(&(text.len() as u64).to_le_bytes());
        bytes.extend_from_slice(text.as_bytes());
    }
    xxhash_rust::xxh64::xxh64(&bytes, 0)
}

impl Default for GameData {
    fn default() -> Self {
        Self::from_wire(&StartGame::default(), &ItemRegistry::default())
    }
}

impl StartupItems {
    fn from_wire(registry: &ItemRegistry) -> Self {
        let normalized = normalize_item_registry(registry.clone()).map_err(WorldPacketError::from);
        let components = normalized
            .as_ref()
            .map(|registry| {
                registry
                    .entries
                    .iter()
                    .filter_map(|entry| {
                        Some((
                            Arc::clone(&entry.identifier),
                            entry.components.as_deref()?.clone(),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let icon_keys = normalized
            .as_ref()
            .map(crate::item::item_icon_keys)
            .unwrap_or_default();
        Self {
            registry: normalized,
            identifiers: registry
                .item_data
                .iter()
                .map(|item| Arc::from(item.item_name.to_string_lossy()))
                .collect(),
            components,
            icon_keys,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ItemPacketError, WorldWireError};
    use bedrock_protocol_1_26_70::types::ItemData;
    use bedrock_protocol_1_26_70::wire;

    #[test]
    fn startup_preserves_player_schema_and_independent_experiment_history() {
        use bedrock_protocol_1_26_70::types::LevelExperimentToggle;
        let schema = b"\x0a\x00\x09\x0aproperties\x0a\x00\x00";
        let mut start = StartGame {
            player_property_data: wire::NetworkNbt(bytes::Bytes::from_static(schema)),
            ..Default::default()
        };
        start.settings.experiments.toggles = vec![
            LevelExperimentToggle {
                name: "future_toggle".into(),
                enabled: false,
            },
            LevelExperimentToggle {
                name: "another_toggle".into(),
                enabled: true,
            },
        ];
        let data = GameData::from_wire(&start, &ItemRegistry::default());
        assert_eq!(&*data.player_property_data, schema);
        assert_eq!(
            &*data.settings.experiments,
            &[
                (Arc::from("future_toggle"), false),
                (Arc::from("another_toggle"), true)
            ]
        );
        assert!(!data.settings.experiments_previously_used);
        start.settings.experiments.toggles.clear();
        start.settings.experiments.experiments_ever_toggled = true;
        let settings = GameData::from_wire(&start, &ItemRegistry::default()).settings;
        assert!(settings.experiments.is_empty());
        assert!(settings.experiments_previously_used);
    }

    /// The display label is retained independently from the optional hashed identity.
    #[test]
    fn level_name_survives_bootstrap_without_a_level_id() {
        let start = StartGame {
            level_name: "Example World".into(),
            ..Default::default()
        };
        let data = GameData::from_wire(&start, &ItemRegistry::default());
        assert_eq!(&*data.level_name, "Example World");
        assert!(data.level_identity.is_some());
        assert!(GameData::default().level_name.is_empty());
    }

    fn registry(items: &[(&str, i16)]) -> ItemRegistry {
        ItemRegistry {
            item_data: items
                .iter()
                .map(|(name, id)| ItemData {
                    item_name: (*name).into(),
                    item_id: wire::I16LE(*id),
                    ..Default::default()
                })
                .collect(),
        }
    }

    /// Far terrain separates worlds by this; framing keeps "ab"+"c" apart from "a"+"bc".
    #[test]
    fn level_identity_follows_seed_id_and_name() {
        let identity = |seed, id: &str, name: &str| {
            let mut start_game = StartGame::default();
            start_game.settings.seed = wire::U64LE(seed);
            start_game.level_id = id.into();
            start_game.level_name = name.into();
            GameData::from_wire(&start_game, &ItemRegistry::default()).level_identity
        };
        let base = identity(1, "ab", "c");
        assert_eq!(base, identity(1, "ab", "c"));
        assert_ne!(base, identity(2, "ab", "c"));
        assert_ne!(base, identity(1, "a", "bc"));
        assert_ne!(base, identity(1, "ab", "d"));
    }

    /// The empty ID still frames a stable candidate for terrain probes.
    #[test]
    fn lod_empty_level_id_preserves_seed_and_name() {
        let mut start = StartGame::default();
        let key = |start: &StartGame| {
            GameData::from_wire(start, &ItemRegistry::default())
                .level_identity
                .unwrap()
        };
        let empty = key(&start);
        assert_eq!(empty, key(&StartGame::default()));
        start.settings.seed = wire::U64LE(42);
        let seeded = key(&start);
        assert_ne!(empty, seeded);
        start.level_name = "Shared world name".into();
        assert_ne!(seeded, key(&start));
    }

    /// Old Pocket Edition worlds report the Legacy generator and only 128 blocks of height.
    #[test]
    fn start_game_generator_selects_the_undefined_overworld_range() {
        let range = |raw: i32| {
            let mut start_game = StartGame::default();
            start_game.settings.generator_type = LevelGeneratorType::from(raw);
            GameData::from_wire(&start_game, &ItemRegistry::default())
                .settings
                .overworld_range
        };
        assert_eq!(range(0), LEGACY_OVERWORLD_RANGE);
        assert_eq!(LEGACY_OVERWORLD_RANGE.sub_chunk_count, 8);
        for modern in [1, 2, 5] {
            assert_eq!(range(modern), MODERN_OVERWORLD_RANGE, "generator {modern}");
        }
        for classic in [3, 4, 6, 99, -1] {
            assert_eq!(
                range(classic),
                CLASSIC_OVERWORLD_RANGE,
                "generator {classic}"
            );
        }
    }

    /// Levels whose base game version predates 1.18.0 keep the classic overworld
    /// height, which matches the server's sub-chunk bounds. Any version keeps the
    /// generator's modern range.
    #[test]
    fn pre_caves_and_cliffs_base_game_version_uses_the_classic_overworld_range() {
        let range = |raw: i32, version: &str| {
            let mut start_game = StartGame::default();
            start_game.settings.generator_type = LevelGeneratorType::from(raw);
            start_game.settings.base_game_version = version.into();
            GameData::from_wire(&start_game, &ItemRegistry::default())
                .settings
                .overworld_range
        };
        for modern in [1, 2, 5] {
            assert_eq!(
                range(modern, "1.16.100"),
                CLASSIC_OVERWORLD_RANGE,
                "generator {modern}"
            );
            assert_eq!(range(modern, "1.17.41"), CLASSIC_OVERWORLD_RANGE);
            assert_eq!(range(modern, "1.18.0"), MODERN_OVERWORLD_RANGE);
            assert_eq!(range(modern, "1.20.10"), MODERN_OVERWORLD_RANGE);
            assert_eq!(range(modern, "*"), MODERN_OVERWORLD_RANGE);
        }
        assert_eq!(range(0, "1.16.100"), LEGACY_OVERWORLD_RANGE);
        assert_eq!(range(3, "1.16.100"), CLASSIC_OVERWORLD_RANGE);
    }

    #[test]
    fn startup_retains_the_server_player_rotation() {
        let start_game = StartGame {
            rotation: [27.5, -123.0].into(),
            ..Default::default()
        };
        let data = GameData::from_wire(&start_game, &ItemRegistry::default());
        assert_eq!(data.player_rotation, [27.5, -123.0]);
    }

    #[test]
    fn item_stack_net_manager_selects_server_inventory_authority() {
        let mut start_game = StartGame::default();
        let client = GameData::from_wire(&start_game, &ItemRegistry::default());
        assert_eq!(
            client.settings.inventory_authority,
            InventoryAuthority::Client
        );
        start_game.enable_item_stack_net_manager = true;
        let server = GameData::from_wire(&start_game, &ItemRegistry::default());
        assert_eq!(
            server.settings.inventory_authority,
            InventoryAuthority::Server
        );
    }

    #[test]
    fn registry_is_normalized_from_the_captured_packet() {
        let items = StartupItems::from_wire(&registry(&[("minecraft:apple", 878)]));
        let registry = items.registry.expect("normalized registry");
        assert_eq!(registry.entries.len(), 1);
        assert_eq!(registry.entries[0].identifier.as_ref(), "minecraft:apple");
        assert_eq!(registry.entries[0].network_id, 878);
        assert_eq!(&*items.identifiers, [Arc::<str>::from("minecraft:apple")]);
    }

    /// One component item whose icon differs from the item's short name.
    fn component_item(icon: &str) -> ItemData {
        let mut data = vec![10, 0, 10, 10];
        data.extend_from_slice(b"components");
        data.extend_from_slice(&[8, 14]);
        data.extend_from_slice(b"minecraft:icon");
        data.push(u8::try_from(icon.len()).unwrap());
        data.extend_from_slice(icon.as_bytes());
        data.extend_from_slice(&[0, 0]);
        ItemData {
            item_name: "test:sword".into(),
            item_id: wire::I16LE(5),
            is_component_based: true,
            item_component_data: wire::NetworkNbt(bytes::Bytes::from(data)),
            ..Default::default()
        }
    }

    #[test]
    fn duplicate_empty_items_preserve_admitted_icon_and_components_in_either_order() {
        let populated = component_item("custom_blade");
        let empty = ItemData {
            item_component_data: wire::NetworkNbt(bytes::Bytes::from_static(&[10, 0, 0])),
            ..populated.clone()
        };
        for item_data in [
            vec![populated.clone(), empty.clone()],
            vec![empty, populated],
        ] {
            let items = StartupItems::from_wire(&ItemRegistry { item_data });
            let registry = items.registry.as_ref().expect("compatible duplicates");
            assert_eq!(registry.entries.len(), 1);
            assert_eq!(
                items.icon_keys.as_ref(),
                &[(Arc::from("test:sword"), Arc::from("custom_blade"))]
            );
            assert_eq!(items.components.len(), 1);
            assert_eq!(items.components[0].0.as_ref(), "test:sword");
            assert_eq!(items.components[0].1.icon.as_deref(), Some("custom_blade"));
            assert_eq!(
                Some(&items.components[0].1),
                registry.entries[0].components.as_deref()
            );
        }
    }

    #[test]
    fn a_later_declaration_of_the_same_item_supplies_its_presentation_facts() {
        let first = component_item("custom_blade");
        let second = component_item("other_blade");
        let items = StartupItems::from_wire(&ItemRegistry {
            item_data: vec![first, second],
        });
        let registry = items
            .registry
            .as_ref()
            .expect("repeated items keep the registry");
        assert_eq!(registry.entries.len(), 1);
        assert_eq!(
            items.icon_keys.as_ref(),
            &[(Arc::from("test:sword"), Arc::from("other_blade"))]
        );
        assert_eq!(items.components.len(), 1);
    }

    /// Icon compilation keeps the last key per identifier, so a guess must not follow the icon.
    #[test]
    fn an_iconless_alias_does_not_replace_the_declared_icon_of_its_identifier() {
        let declared = component_item("custom_blade");
        let iconless = ItemData {
            item_id: wire::I16LE(6),
            item_component_data: wire::NetworkNbt(bytes::Bytes::from_static(&[10, 0, 0])),
            ..declared.clone()
        };
        for item_data in [
            vec![declared.clone(), iconless.clone()],
            vec![iconless, declared],
        ] {
            let items = StartupItems::from_wire(&ItemRegistry { item_data });
            assert_eq!(items.registry.as_ref().unwrap().entries.len(), 2);
            assert_eq!(
                items.icon_keys.as_ref(),
                &[(Arc::from("test:sword"), Arc::from("custom_blade"))]
            );
        }
    }

    #[test]
    fn a_reused_registry_id_belongs_to_the_later_item() {
        let items =
            StartupItems::from_wire(&registry(&[("minecraft:stick", 5), ("minecraft:stone", 5)]));
        let registry = items
            .registry
            .as_ref()
            .expect("reused IDs keep the registry");
        assert_eq!(registry.entries.len(), 1);
        assert_eq!(registry.entries[0].identifier.as_ref(), "minecraft:stone");
        assert_eq!(registry.entries[0].network_id, 5);
    }

    #[test]
    fn malformed_registry_nbt_is_a_typed_wire_failure() {
        let mut packet = registry(&[("minecraft:apple", 878)]);
        packet.item_data[0].item_component_data.0 = bytes::Bytes::from_static(&[0xff]);
        assert!(matches!(
            StartupItems::from_wire(&packet).registry,
            Err(WorldPacketError::Wire(WorldWireError::Item(
                ItemPacketError::InvalidItemNbt
            )))
        ));
    }
}

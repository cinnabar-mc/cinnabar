//! Original negotiated inventory and wire-decoded recipe for the overlapping-input capture.

use std::sync::Arc;

use inventory::inventory_ledger::{PERSONAL_INVENTORY_WINDOW_TYPE, PLAYER_INVENTORY_SLOT_COUNT};
use player_state::PlayerState;
use protocol::{
    ContainerIdentity, ContainerOpenEvent, InventoryAuthority, InventoryContentEvent,
    InventoryEvent, InventorySlotEvent, ItemComponents, ItemRegistryEntry, ItemRegistryEvent,
    ItemRegistryVersion, NetworkItemStack, PlayerGameMode, SlotIdentity,
    test_support::recipes::{CraftingDataFixture, IngredientFixture, OutputFixture, RecipeFixture},
};

pub const LOG: i32 = 6;
pub const PLANKS: i32 = 7;
pub const FURNACE: i32 = 9;
pub const BUNDLE: i32 = 10;
/// The inventory slot [`bundle_player`] keeps its bundle in, and the id of its contents.
pub const BUNDLE_SLOT: u8 = 12;
const BUNDLE_ID: u32 = 7;
const LOG_NAME: &str = "minecraft:oak_log";
const TAG: &str = "test:wood";
const OTHER_TAG: &str = "test:other";

pub struct Item {
    pub id: i32,
    identifier: &'static str,
    pub label: &'static str,
    pub color: [u8; 3],
    tags: &'static [&'static str],
}

/// One source for registry facts, item names and the original palette's item order.
pub const ITEMS: [Item; 5] = [
    Item {
        id: LOG,
        identifier: LOG_NAME,
        label: "Fixture log",
        color: [139, 91, 52],
        tags: &[TAG],
    },
    Item {
        id: PLANKS,
        identifier: "minecraft:oak_planks",
        label: "Fixture planks",
        color: [211, 171, 105],
        tags: &[TAG, OTHER_TAG],
    },
    Item {
        id: 8,
        identifier: "minecraft:cobblestone",
        label: "Fixture stone",
        color: [101, 101, 101],
        tags: &[OTHER_TAG],
    },
    Item {
        id: FURNACE,
        identifier: "minecraft:furnace",
        label: "Fixture result",
        color: [118, 135, 148],
        tags: &[],
    },
    Item {
        id: BUNDLE,
        identifier: "minecraft:bundle",
        label: "Fixture bundle",
        color: [166, 94, 46],
        tags: &[],
    },
];

/// Admits fixture facts through the owning session, then acknowledges its personal-open request.
pub fn player(block_identity: i32) -> Result<PlayerState, String> {
    let mut player = PlayerState::new(1);
    player
        .facts
        .publish_player_game_mode(PlayerGameMode::Survival);
    let registry = ItemRegistryEvent {
        entries: ITEMS
            .iter()
            .map(|item| ItemRegistryEntry {
                identifier: item.identifier.into(),
                network_id: item.id,
                component_based: false,
                version: ItemRegistryVersion::None,
                components: (item.id == BUNDLE).then(|| {
                    Arc::new(ItemComponents {
                        storage_container: true,
                        ..ItemComponents::default()
                    })
                }),
                component_digest: [0; 32],
                negotiated_max_stack_size: Some(64),
                canonical_empty_component_data: item.id != BUNDLE,
                item_tags: item.tags.iter().map(|tag| Arc::from(*tag)).collect(),
            })
            .collect(),
    };
    if !player.inventory.publish_bootstrap_inventory(
        Some(registry),
        InventoryEvent::Authority(InventoryAuthority::Server),
    ) {
        return Err("craft fixture bootstrap was refused".into());
    }
    let mut slots = vec![NetworkItemStack::empty(); PLAYER_INVENTORY_SLOT_COUNT];
    for (offset, network_id) in [LOG, PLANKS].into_iter().enumerate() {
        slots[usize::from(protocol::HOTBAR_SLOT_COUNT) + offset] = NetworkItemStack {
            network_id,
            stack_network_id: 101 + offset as i32,
            count: 1,
            ..NetworkItemStack::empty()
        };
    }
    let mut recipe = RecipeFixture::shapeless(
        "test:overlap",
        vec![
            IngredientFixture::tagged(TAG),
            IngredientFixture::named(LOG_NAME, 0),
        ],
        vec![OutputFixture {
            block_runtime_id: block_identity,
            ..OutputFixture::new(FURNACE, 1)
        }],
    );
    recipe.net_id = 77;
    for (sequence, event) in [
        InventoryEvent::Content(InventoryContentEvent {
            container: ContainerIdentity::window(0),
            slots: slots.into(),
            storage_item: NetworkItemStack::empty(),
        }),
        InventoryEvent::Recipes(CraftingDataFixture::clearing(vec![recipe]).update()),
    ]
    .into_iter()
    .enumerate()
    {
        player
            .inventory
            .enqueue_inventory_event(1, sequence as u64 + 1, event)
            .map_err(|error| error.to_string())?;
    }
    player
        .inventory
        .synchronize_crafting_frontier(1, Some((1, 0, Some(2))));
    player.inventory.drain_pending_inventory();
    if player
        .inventory
        .book_recipes(false, false, 0, usize::MAX)
        .len()
        != 1
    {
        return Err("craft fixture recipe was not committed".into());
    }
    let ledger = player.inventory.ledger_mut();
    if !ledger.request_personal_open(42) || !ledger.mark_transport_enqueued(0) {
        return Err("craft fixture personal-open request was refused".into());
    }
    player
        .inventory
        .enqueue_inventory_event(
            1,
            3,
            InventoryEvent::Open(ContainerOpenEvent {
                container: ContainerIdentity::window(2),
                window_type: PERSONAL_INVENTORY_WINDOW_TYPE,
                position: [0, 64, 0],
                runtime_entity_id: -1,
            }),
        )
        .map_err(|error| error.to_string())?;
    player
        .inventory
        .synchronize_crafting_frontier(1, Some((1, 0, Some(3))));
    player.inventory.drain_pending_inventory();
    Ok(player)
}

/// [`player`] with a bundle in [`BUNDLE_SLOT`] that holds `stacks` stacks of one to eight items; 15 fill it.
pub fn bundle_player(stacks: u16) -> Result<PlayerState, String> {
    let mut player = player(0)?;
    let mut extra_data = vec![255, 255, 1, 10, 0, 0, 3, 9, 0];
    extra_data.extend(b"bundle_id");
    extra_data.extend(BUNDLE_ID.to_le_bytes());
    extra_data.push(0);
    let bundle = NetworkItemStack {
        network_id: BUNDLE,
        stack_network_id: 201,
        count: 1,
        extra_data: extra_data.into(),
        ..NetworkItemStack::empty()
    };
    let contents = (0..stacks)
        .map(|index| NetworkItemStack {
            network_id: ITEMS[usize::from(index) % 4].id,
            stack_network_id: 300 + i32::from(index),
            count: index % 8 + 1,
            ..NetworkItemStack::empty()
        })
        .collect();
    let ledger = player.inventory.ledger_mut();
    ledger.apply(&InventoryEvent::Slot(InventorySlotEvent {
        identity: SlotIdentity {
            container: ContainerIdentity::window(0),
            slot: BUNDLE_SLOT.into(),
        },
        stack: bundle.clone(),
        storage_item: None,
    }));
    ledger.apply(&InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity {
            window_id: Some(protocol::DYNAMIC_STORAGE_WINDOW_ID),
            slot_type: Some(protocol::CONTAINER_NAME_DYNAMIC),
            dynamic_id: Some(BUNDLE_ID),
        },
        slots: contents,
        storage_item: bundle,
    }));
    Ok(player)
}

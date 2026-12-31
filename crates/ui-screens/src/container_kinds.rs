//! Which vanilla screen each container window opens, and which inventory cell
//! each index of that screen's item collections addresses. Storage cells are the
//! window's own; UI cells (anvil, enchanting, stonecutter, …) live in the
//! personal UI inventory, as the ledger keeps them. Collection names follow the
//! 26.30 `ui/*_screen.json` templates.

use assets::entity::mount::{MountBody, MountEquipment, MountSlots};
use protocol::WindowKind;

use crate::container_actions::InventoryCellHit;

/// One cell a collection index addresses.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Cell {
    Storage(u16),
    /// A personal UI-inventory slot.
    Ui(u8),
    /// The screen's created output.
    Output,
}

impl Cell {
    pub const fn hit(self) -> InventoryCellHit {
        match self {
            Self::Storage(slot) => InventoryCellHit::Storage(slot),
            Self::Ui(slot) => InventoryCellHit::Craft(slot),
            Self::Output => InventoryCellHit::CraftOutput,
        }
    }
}

/// One container window's screen and cell collections.
#[derive(Debug, PartialEq, Eq)]
pub struct ContainerKind {
    pub screen: &'static str,
    pub title_key: &'static str,
    /// `(collection, cells)` in collection-index order.
    pub collections: &'static [(&'static str, &'static [Cell])],
    /// Screen variables the controller sets.
    pub flags: &'static [&'static str],
}

const fn storage_run<const N: usize>(first: u16) -> [Cell; N] {
    let mut cells = [Cell::Storage(0); N];
    let mut index = 0;
    while index < N {
        cells[index] = Cell::Storage(first + index as u16);
        index += 1;
    }
    cells
}

const STORAGE_CELLS: [Cell; protocol::MAX_GENERIC_STORAGE_SLOTS] = storage_run(0);
const VIRTUAL_CONTAINER_CELLS: [Cell; protocol::MAX_VIRTUAL_CONTAINER_SLOTS] = storage_run(0);
const NINE: [Cell; 9] = storage_run(0);
const FIVE: [Cell; 5] = storage_run(0);
/// The largest chest a mount carries; smaller ones show a prefix.
pub const MOUNT_CHEST: [Cell; 15] = storage_run(2);

const fn kind(
    screen: &'static str,
    title_key: &'static str,
    collections: &'static [(&'static str, &'static [Cell])],
) -> ContainerKind {
    ContainerKind {
        screen,
        title_key,
        collections,
        flags: &[],
    }
}

const CHEST_CELLS: &[(&str, &[Cell])] = &[("container_items", &STORAGE_CELLS)];
const SMALL_CHEST: ContainerKind = kind("chest.small_chest_screen", "container.chest", CHEST_CELLS);
const LARGE_CHEST: ContainerKind = kind(
    "chest.large_chest_screen",
    "container.chestDouble",
    CHEST_CELLS,
);
const BARREL: ContainerKind = kind("chest.barrel_screen", "container.barrel", CHEST_CELLS);
const SHULKER_BOX: ContainerKind = kind(
    "chest.shulker_box_screen",
    "container.shulkerbox",
    CHEST_CELLS,
);
const ENDER_CHEST: ContainerKind = kind(
    "chest.ender_chest_screen",
    "container.enderchest",
    CHEST_CELLS,
);

const FURNACE_CELLS: &[(&str, &[Cell])] = &[
    ("furnace_ingredient_items", &[Cell::Storage(0)]),
    ("furnace_fuel_items", &[Cell::Storage(1)]),
    ("furnace_output_items", &[Cell::Storage(2)]),
];

/// A chest-like storage window by its cell count and the block entity it opened
/// (`id` of its NBT), as the client picks the chest, barrel, shulker or ender screen.
pub fn storage_kind(slots: usize, block_entity: Option<&str>) -> &'static ContainerKind {
    match (slots, block_entity) {
        (54, _) => &LARGE_CHEST,
        (_, Some("Barrel")) => &BARREL,
        (_, Some("ShulkerBox")) => &SHULKER_BOX,
        (_, Some("EnderChest")) => &ENDER_CHEST,
        _ => &SMALL_CHEST,
    }
}

/// The chest screen a storage window paints. A `cc_custom*` title always takes
/// the small chest screen: its variables route each pack custom menu's
/// `$screen_content`, while the slot-count screens only exclude the prefix.
pub fn storage_kind_for_title(
    slots: usize,
    block_entity: Option<&str>,
    title: Option<&str>,
) -> &'static ContainerKind {
    match title {
        Some(title) if title.starts_with("cc_custom*") => &SMALL_CHEST,
        _ => storage_kind(slots, block_entity),
    }
}

/// Container lengths supported by the retained storage cells and server layouts.
pub fn supported_storage_slots(slots: usize) -> bool {
    matches!(WindowKind::Storage.open_cells(), Some(protocol::OpenCells::Generic(lengths)) if lengths.contains(&slots))
}

/// The vanilla screen of a station window, `None` for kinds drawn elsewhere.
pub fn window_kind(kind: WindowKind) -> Option<&'static ContainerKind> {
    const FURNACE: ContainerKind =
        self::kind("furnace.furnace_screen", "container.furnace", FURNACE_CELLS);
    const BLAST_FURNACE: ContainerKind = self::kind(
        "blast_furnace.blast_furnace_screen",
        "tile.blast_furnace.name",
        FURNACE_CELLS,
    );
    const SMOKER: ContainerKind =
        self::kind("smoker.smoker_screen", "tile.smoker.name", FURNACE_CELLS);
    const BREWING: ContainerKind = self::kind(
        "brewing_stand.brewing_stand_screen",
        "container.brewing",
        &[
            ("brewing_input_item", &[Cell::Storage(0)]),
            (
                "brewing_result_items",
                &[Cell::Storage(1), Cell::Storage(2), Cell::Storage(3)],
            ),
            ("brewing_fuel_item", &[Cell::Storage(4)]),
        ],
    );
    const ANVIL: ContainerKind = self::kind(
        "anvil.anvil_screen",
        "container.repair",
        &[
            ("anvil_input_items", &[Cell::Ui(1)]),
            ("anvil_material_items", &[Cell::Ui(2)]),
            ("anvil_result_items", &[Cell::Output]),
        ],
    );
    const ENCHANTING: ContainerKind = self::kind(
        "enchanting.enchanting_screen",
        "container.enchant",
        &[
            ("enchanting_input_items", &[Cell::Ui(14)]),
            ("enchanting_lapis_items", &[Cell::Ui(15)]),
        ],
    );
    const GRINDSTONE: ContainerKind = self::kind(
        "grindstone.grindstone_screen",
        "container.grindstone_title",
        &[
            ("grindstone_input_items", &[Cell::Ui(16)]),
            ("grindstone_additional_items", &[Cell::Ui(17)]),
            ("grindstone_result_items", &[Cell::Output]),
        ],
    );
    const LOOM: ContainerKind = self::kind(
        "loom.loom_screen",
        "container.loom",
        &[
            ("loom_input_items", &[Cell::Ui(9)]),
            ("loom_dye_items", &[Cell::Ui(10)]),
            ("loom_material_items", &[Cell::Ui(11)]),
            ("loom_result_items", &[Cell::Output]),
        ],
    );
    // 26.30 draws the template-slot table through `$use_smithing_table_2_ui`.
    const SMITHING: ContainerKind = ContainerKind {
        flags: &["use_smithing_table_2_ui"],
        ..self::kind(
            "smithing_table.smithing_table_screen",
            "container.smithing_table",
            &[
                ("smithing_table_template_items", &[Cell::Ui(53)]),
                ("smithing_table_input_items", &[Cell::Ui(51)]),
                ("smithing_table_material_items", &[Cell::Ui(52)]),
                ("smithing_table_result_items", &[Cell::Output]),
            ],
        )
    };
    const CARTOGRAPHY: ContainerKind = self::kind(
        "cartography.cartography_screen",
        "container.cartography_table",
        &[
            ("cartography_input_items", &[Cell::Ui(12)]),
            ("cartography_additional_items", &[Cell::Ui(13)]),
            ("cartography_result_items", &[Cell::Output]),
        ],
    );
    const STONECUTTER: ContainerKind = self::kind(
        "stonecutter.stonecutter_screen",
        "container.stonecutter",
        &[
            ("stonecutter_input_items", &[Cell::Ui(3)]),
            ("stonecutter_result_items", &[Cell::Output]),
        ],
    );
    const BEACON: ContainerKind = self::kind(
        "beacon.beacon_screen",
        "container.beacon",
        &[("beacon_payment_items", &[Cell::Ui(27)])],
    );
    const HOPPER: ContainerKind = self::kind(
        "redstone.hopper_screen",
        "container.hopper",
        &[("container_items", &FIVE)],
    );
    const DISPENSER: ContainerKind = self::kind(
        "redstone.dispenser_screen",
        "container.dispenser",
        &[("container_items", &NINE)],
    );
    const DROPPER: ContainerKind = self::kind(
        "redstone.dropper_screen",
        "container.dropper",
        &[("container_items", &NINE)],
    );
    const CRAFTER: ContainerKind = self::kind(
        "redstone.crafter_screen",
        "container.crafter",
        &[("container_items", &NINE)],
    );
    const VIRTUAL_CONTAINER: ContainerKind = self::kind(
        json_ui::vanilla::Reference::VirtualContainerVirtualContainerScreen.as_str(),
        "container.chest",
        &[(
            json_ui::vanilla::Collection::VirtualContainerItems.as_str(),
            &VIRTUAL_CONTAINER_CELLS,
        )],
    );
    Some(match kind {
        WindowKind::Trade { modern } => crate::trading::kind(modern),
        WindowKind::VirtualContainer => &VIRTUAL_CONTAINER,
        WindowKind::Furnace => &FURNACE,
        WindowKind::BlastFurnace => &BLAST_FURNACE,
        WindowKind::Smoker => &SMOKER,
        WindowKind::Brewing => &BREWING,
        WindowKind::Anvil => &ANVIL,
        WindowKind::Enchanting => &ENCHANTING,
        WindowKind::Grindstone => &GRINDSTONE,
        WindowKind::Loom => &LOOM,
        WindowKind::Smithing => &SMITHING,
        WindowKind::Cartography => &CARTOGRAPHY,
        WindowKind::Stonecutter => &STONECUTTER,
        WindowKind::Beacon => &BEACON,
        WindowKind::Hopper => &HOPPER,
        WindowKind::Dispenser => &DISPENSER,
        WindowKind::Dropper => &DROPPER,
        WindowKind::Crafter => &CRAFTER,
        WindowKind::Horse => mount_kind(MountEquipment::Unresolved),
        WindowKind::Storage | WindowKind::Workbench | WindowKind::Lectern => return None,
    })
}

/// The horse screen addressing only the equip slots `slots` has.
pub fn mount_kind(equipment: MountEquipment) -> &'static ContainerKind {
    const fn horse(equip: &'static [(&'static str, &'static [Cell])]) -> ContainerKind {
        kind("horse.horse_screen", "entity.horse.name", equip)
    }
    const BOTH: ContainerKind = horse(&[
        ("horse_equip_items", &[Cell::Storage(0), Cell::Storage(1)]),
        ("container_items", &MOUNT_CHEST),
    ]);
    const SADDLE: ContainerKind = horse(&[
        ("horse_equip_items", &[Cell::Storage(0)]),
        ("container_items", &MOUNT_CHEST),
    ]);
    const BODY: ContainerKind = horse(&[
        ("horse_equip_items", &[Cell::Storage(1)]),
        ("container_items", &MOUNT_CHEST),
    ]);
    const BARE: ContainerKind = horse(&[("container_items", &MOUNT_CHEST)]);
    let slots = equipment.slots().unwrap_or(MountSlots::EMPTY);
    match (slots.saddle, slots.body == MountBody::None) {
        (true, false) => &BOTH,
        (true, true) => &SADDLE,
        (false, false) => &BODY,
        (false, true) => &BARE,
    }
}

impl ContainerKind {
    /// The cell `index` of `collection` addresses, if it belongs here.
    pub fn cell(&self, collection: &str, index: usize) -> Option<Cell> {
        self.collections
            .iter()
            .find(|(name, _)| *name == collection)
            .and_then(|(_, cells)| cells.get(index).copied())
    }
}

#[cfg(test)]
mod mount_tests {
    use super::*;

    #[test]
    fn unresolved_mount_has_no_guessed_horse_equipment_cells() {
        let unresolved = MountEquipment::Unresolved;
        assert_eq!(unresolved.slots(), None);
        let layout = mount_kind(unresolved);
        assert_eq!(layout.cell("horse_equip_items", 0), None);
        assert_eq!(layout.cell("horse_equip_items", 1), None);
        assert_eq!(layout.cell("container_items", 0), Some(Cell::Storage(2)));
    }

    #[test]
    fn admitted_body_only_layout_addresses_the_body_slot() {
        let equipment = MountEquipment::Equippable(MountSlots {
            saddle: false,
            body: MountBody::Carpet,
        });
        let layout = mount_kind(equipment);
        assert_eq!(layout.cell("horse_equip_items", 0), Some(Cell::Storage(1)));
        assert_eq!(layout.cell("horse_equip_items", 1), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATIONS: [WindowKind; 18] = [
        WindowKind::Furnace,
        WindowKind::BlastFurnace,
        WindowKind::Smoker,
        WindowKind::Enchanting,
        WindowKind::Brewing,
        WindowKind::Anvil,
        WindowKind::Dispenser,
        WindowKind::Dropper,
        WindowKind::Hopper,
        WindowKind::Horse,
        WindowKind::Beacon,
        WindowKind::Loom,
        WindowKind::Grindstone,
        WindowKind::Stonecutter,
        WindowKind::Cartography,
        WindowKind::Smithing,
        WindowKind::Crafter,
        WindowKind::VirtualContainer,
    ];

    #[test]
    fn storage_windows_pick_the_chest_by_slot_count() {
        assert_eq!(storage_kind(27, None).screen, "chest.small_chest_screen");
        assert_eq!(storage_kind(54, None).screen, "chest.large_chest_screen");
        assert_eq!(
            storage_kind(27, Some("Barrel")).screen,
            "chest.barrel_screen"
        );
    }

    #[test]
    fn custom_menu_titles_take_the_dispatching_chest_screen() {
        for title in [
            "cc_custom*duels_casualCasual Duels",
            "cc_custom*generic_9x6Generic Chest",
        ] {
            assert_eq!(
                storage_kind_for_title(54, None, Some(title)).screen,
                "chest.small_chest_screen"
            );
            assert_eq!(
                storage_kind_for_title(27, Some("Barrel"), Some(title)).screen,
                "chest.small_chest_screen"
            );
        }
        assert_eq!(
            storage_kind_for_title(54, None, Some("Casual Duels")).screen,
            "chest.large_chest_screen"
        );
        assert_eq!(
            storage_kind_for_title(54, None, None).screen,
            "chest.large_chest_screen"
        );
    }

    #[test]
    fn server_chest_menu_rows_map_only_authoritative_cells() {
        let Some(protocol::OpenCells::Generic(lengths)) = WindowKind::Storage.open_cells() else {
            panic!("storage cell contract");
        };
        for &slots in lengths {
            assert!(supported_storage_slots(slots));
            let kind = storage_kind(slots, None);
            for index in 0..slots {
                assert_eq!(
                    kind.cell("container_items", index),
                    Some(Cell::Storage(index as u16))
                );
            }
            assert_eq!(
                kind.cell("container_items", protocol::MAX_GENERIC_STORAGE_SLOTS),
                None
            );
            assert_eq!(kind.screen == "chest.large_chest_screen", slots == 54);
        }
        for slots in [0, protocol::MAX_GENERIC_STORAGE_SLOTS + 1, usize::MAX] {
            assert!(!supported_storage_slots(slots));
        }
    }

    // Every station routes to an allow-listed screen and addresses each cell once.
    #[test]
    fn stations_route_to_engine_screens_with_unique_cells() {
        for kind in STATIONS {
            let station = window_kind(kind).unwrap_or_else(|| panic!("{kind:?}"));
            assert!(
                json_ui::is_engine_screen(station.screen),
                "{}",
                station.screen
            );
            let cells: Vec<Cell> = station
                .collections
                .iter()
                .flat_map(|(_, cells)| cells.iter().copied())
                .collect();
            for (index, cell) in cells.iter().enumerate() {
                assert!(!cells[..index].contains(cell), "{kind:?} repeats {cell:?}");
            }
        }
    }

    #[test]
    fn collections_address_their_cells_in_order() {
        let furnace = window_kind(WindowKind::Furnace).unwrap();
        assert_eq!(
            furnace.cell("furnace_fuel_items", 0),
            Some(Cell::Storage(1))
        );
        assert_eq!(furnace.cell("furnace_output_items", 1), None);
        let anvil = window_kind(WindowKind::Anvil).unwrap();
        assert_eq!(anvil.cell("anvil_result_items", 0), Some(Cell::Output));
        assert_eq!(
            anvil.cell("anvil_material_items", 0).map(Cell::hit),
            Some(InventoryCellHit::Craft(2))
        );
    }

    #[test]
    fn hopper_screen_uses_the_container_name() {
        assert_eq!(
            window_kind(WindowKind::Hopper).unwrap().title_key,
            "container.hopper"
        );
    }
}

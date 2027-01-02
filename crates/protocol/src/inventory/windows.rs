//! Vanilla window types and how each screen's cells are addressed on the wire.
//!
//! Two backings exist: a window's own inventory (furnace, hopper, chest, ...)
//! whose cells follow content order, and the personal UI inventory (anvil,
//! enchanting table, ...) whose cells sit at fixed UI slots.

use protocol_ids::{ContainerName, WindowType};

use super::container_policy::CONTAINER_NAME_CREATED_OUTPUT;
use super::request::StackRequestContainer;

/// Unspecified type used by client closes and acknowledgements for absent windows.
pub const NO_CONTAINER_WINDOW_TYPE: i8 = -9;
pub const WINDOW_TYPE_CONTAINER: i8 = WindowType::Container.wire_value();
/// The command block editor: an unmanaged window with no slots, opened over a block or a minecart.
pub const WINDOW_TYPE_COMMAND_BLOCK: i8 = WindowType::CommandBlock.wire_value();
pub const WINDOW_TYPE_WORKBENCH: i8 = WindowType::Workbench.wire_value();
pub const WINDOW_TYPE_FURNACE: i8 = WindowType::Furnace.wire_value();
pub const WINDOW_TYPE_ENCHANTMENT: i8 = WindowType::Enchantment.wire_value();
pub const WINDOW_TYPE_BREWING_STAND: i8 = WindowType::BrewingStand.wire_value();
pub const WINDOW_TYPE_ANVIL: i8 = WindowType::Anvil.wire_value();
pub const WINDOW_TYPE_DISPENSER: i8 = WindowType::Dispenser.wire_value();
pub const WINDOW_TYPE_DROPPER: i8 = WindowType::Dropper.wire_value();
pub const WINDOW_TYPE_HOPPER: i8 = WindowType::Hopper.wire_value();
pub const WINDOW_TYPE_CART_CHEST: i8 = WindowType::CartChest.wire_value();
pub const WINDOW_TYPE_CART_HOPPER: i8 = WindowType::CartHopper.wire_value();
pub const WINDOW_TYPE_HORSE: i8 = WindowType::Horse.wire_value();
pub const WINDOW_TYPE_BEACON: i8 = WindowType::Beacon.wire_value();
pub const WINDOW_TYPE_LOOM: i8 = WindowType::Loom.wire_value();
pub const WINDOW_TYPE_LECTERN: i8 = WindowType::Lectern.wire_value();
pub const WINDOW_TYPE_GRINDSTONE: i8 = WindowType::Grindstone.wire_value();
pub const WINDOW_TYPE_BLAST_FURNACE: i8 = WindowType::BlastFurnace.wire_value();
pub const WINDOW_TYPE_SMOKER: i8 = WindowType::Smoker.wire_value();
pub const WINDOW_TYPE_STONECUTTER: i8 = WindowType::Stonecutter.wire_value();
pub const WINDOW_TYPE_CARTOGRAPHY: i8 = WindowType::Cartography.wire_value();
pub const WINDOW_TYPE_SMITHING_TABLE: i8 = WindowType::SmithingTable.wire_value();
pub const WINDOW_TYPE_CHEST_BOAT: i8 = WindowType::ChestBoat.wire_value();
pub const WINDOW_TYPE_CRAFTER: i8 = WindowType::Crafter.wire_value();
pub const WINDOW_TYPE_TRADE: i8 = WindowType::Trade.wire_value();
pub const WINDOW_TYPE_VIRTUAL_CONTAINER: i8 = WindowType::VirtualContainer.wire_value();

/// Fixed UI inventory cells used by each trading screen's two inputs.
pub const MODERN_TRADE_SLOTS: [u8; 2] = [4, 5];
pub const LEGACY_TRADE_SLOTS: [u8; 2] = [6, 7];

const NAME_ANVIL_INPUT: u8 = ContainerName::AnvilInput.wire_value();
const NAME_ANVIL_MATERIAL: u8 = ContainerName::AnvilMaterial.wire_value();
const NAME_SMITHING_INPUT: u8 = ContainerName::SmithingTableInput.wire_value();
const NAME_SMITHING_MATERIAL: u8 = ContainerName::SmithingTableMaterial.wire_value();
const NAME_BEACON_PAYMENT: u8 = ContainerName::BeaconPayment.wire_value();
const NAME_BREWING_INPUT: u8 = ContainerName::BrewingStandInput.wire_value();
const NAME_BREWING_RESULT: u8 = ContainerName::BrewingStandResult.wire_value();
const NAME_BREWING_FUEL: u8 = ContainerName::BrewingStandFuel.wire_value();
const NAME_CRAFTING_INPUT: u8 = ContainerName::CraftingInput.wire_value();
const NAME_ENCHANTING_INPUT: u8 = ContainerName::EnchantingInput.wire_value();
const NAME_ENCHANTING_MATERIAL: u8 = ContainerName::EnchantingMaterial.wire_value();
const NAME_FURNACE_FUEL: u8 = ContainerName::FurnaceFuel.wire_value();
const NAME_FURNACE_INGREDIENT: u8 = ContainerName::FurnaceIngredient.wire_value();
const NAME_FURNACE_RESULT: u8 = ContainerName::FurnaceResult.wire_value();
const NAME_HORSE_EQUIP: u8 = ContainerName::HorseEquip.wire_value();
const NAME_SHULKER_BOX: u8 = ContainerName::ShulkerBox.wire_value();
const NAME_LOOM_INPUT: u8 = ContainerName::LoomInput.wire_value();
const NAME_LOOM_DYE: u8 = ContainerName::LoomDye.wire_value();
const NAME_LOOM_MATERIAL: u8 = ContainerName::LoomMaterial.wire_value();
const NAME_BLAST_FURNACE_INGREDIENT: u8 = ContainerName::BlastFurnaceIngredient.wire_value();
const NAME_SMOKER_INGREDIENT: u8 = ContainerName::SmokerIngredient.wire_value();
const NAME_GRINDSTONE_INPUT: u8 = ContainerName::GrindstoneInput.wire_value();
const NAME_GRINDSTONE_ADDITIONAL: u8 = ContainerName::GrindstoneAdditional.wire_value();
const NAME_STONECUTTER_INPUT: u8 = ContainerName::StonecutterInput.wire_value();
const NAME_CARTOGRAPHY_INPUT: u8 = ContainerName::CartographyInput.wire_value();
const NAME_CARTOGRAPHY_ADDITIONAL: u8 = ContainerName::CartographyAdditional.wire_value();
const NAME_BARREL: u8 = ContainerName::Barrel.wire_value();
const NAME_SMITHING_TEMPLATE: u8 = ContainerName::SmithingTableTemplate.wire_value();
const NAME_CRAFTER: u8 = ContainerName::CrafterLevelEntity.wire_value();
const NAME_VIRTUAL_CONTAINER: u8 = super::address::CONTAINER_NAME_VIRTUAL_CONTAINER;

/// Result-preview container names; each shows the screen's output at UI slot 50.
const RESULT_PREVIEW_NAMES: [u8; 9] = [
    ContainerName::AnvilResultPreview.wire_value(),
    ContainerName::SmithingTableResultPreview.wire_value(),
    ContainerName::CraftingOutputPreview.wire_value(),
    ContainerName::LoomResultPreview.wire_value(),
    ContainerName::GrindstoneResultPreview.wire_value(),
    ContainerName::StonecutterResultPreview.wire_value(),
    ContainerName::CartographyResultPreview.wire_value(),
    ContainerName::TradeResultPreview.wire_value(),
    ContainerName::TradeTwoResultPreview.wire_value(),
];

/// Slots of the personal UI inventory (cursor, inputs, grids, output) in the target version.
pub const UI_SLOT_COUNT: usize = 57;
/// Slots of that inventory in earlier versions, which other server software still sends.
const EARLIER_UI_SLOT_COUNT: usize = 54;
// Contents of any other length are dropped, so a stale count hides every UI restatement.
const _: () = assert!(
    crate::PROTOCOL_VERSION == 2259,
    "check UI_SLOT_COUNT against the UI window contents the new server version sends"
);

/// Whether contents of `len` slots restate the whole personal UI inventory.
#[must_use]
pub const fn is_complete_ui_content(len: usize) -> bool {
    matches!(len, UI_SLOT_COUNT | EARLIER_UI_SLOT_COUNT)
}

/// Retained storage cells. Native sizes an actor's chest from a synced int and no cap on it has
/// been identified, so this bound is an implementation limit, not a verified parity limit.
pub const MAX_GENERIC_STORAGE_SLOTS: usize = 1024;

/// Derives every nonempty container length that the retained slot address can represent.
const fn generic_storage_lengths() -> [usize; MAX_GENERIC_STORAGE_SLOTS] {
    let mut lengths = [0; MAX_GENERIC_STORAGE_SLOTS];
    let mut index = 0;
    while index < lengths.len() {
        lengths[index] = index + 1;
        index += 1;
    }
    lengths
}

const GENERIC_STORAGE_LENGTHS: [usize; MAX_GENERIC_STORAGE_SLOTS] = generic_storage_lengths();

/// Mount cells are addressed by one byte, like every named window's.
const MOUNT_LENGTHS: &[usize] = GENERIC_STORAGE_LENGTHS
    .as_slice()
    .split_at(u8::MAX as usize + 1)
    .0;

const VIRTUAL_CONTAINER_LENGTHS: &[usize] = GENERIC_STORAGE_LENGTHS
    .as_slice()
    .split_at(super::MAX_VIRTUAL_CONTAINER_SLOTS)
    .0;

/// The screen a container window opens.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum WindowKind {
    /// Chest-like generic storage (chest, barrel, shulker box, ender chest, minecart, boat).
    Storage,
    Workbench,
    Furnace,
    BlastFurnace,
    Smoker,
    Enchanting,
    Brewing,
    Anvil,
    Dispenser,
    Dropper,
    Hopper,
    /// Equipment precedes the storage cells in the same actor inventory.
    Horse(HorseEquipment),
    Beacon,
    Loom,
    Grindstone,
    Stonecutter,
    Cartography,
    Smithing,
    Crafter,
    Lectern,
    Trade {
        modern: bool,
    },
    /// Server-managed virtual container (`VirtualContainerOpen`, 1..=54 cells).
    VirtualContainer,
}

/// The equipment rules a mount announced. Their count, not their slot numbers, places the
/// chest: one rule leaves storage at cell 1 even when it names slot 1, as a llama's carpet does.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum HorseEquipment {
    None,
    /// `role` is the rule's slot number: `0` saddle, `1` armor or decor.
    One {
        role: u8,
    },
    Two,
}

impl HorseEquipment {
    /// The leading cells equipment occupies; storage follows.
    #[must_use]
    pub const fn slots(self) -> u8 {
        match self {
            Self::None => 0,
            Self::One { .. } => 1,
            Self::Two => 2,
        }
    }
}

/// One run of a window's own cells that share a container name.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct WindowSegment {
    pub name: u8,
    pub first: u8,
    /// `0` runs to the last cell.
    pub count: u8,
}

/// How a window's own inventory is laid out.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum OpenCells {
    /// Chest-like: any listed length, requests name the level-entity container.
    Generic(&'static [usize]),
    /// Fixed named runs; content must be one of the listed lengths.
    Named {
        lengths: &'static [usize],
        segments: &'static [WindowSegment],
    },
}

const fn seg(name: u8, first: u8, count: u8) -> WindowSegment {
    WindowSegment { name, first, count }
}

const FURNACE_SEGMENTS: [WindowSegment; 3] = [
    seg(NAME_FURNACE_INGREDIENT, 0, 1),
    seg(NAME_FURNACE_FUEL, 1, 1),
    seg(NAME_FURNACE_RESULT, 2, 1),
];
const BLAST_SEGMENTS: [WindowSegment; 3] = [
    seg(NAME_BLAST_FURNACE_INGREDIENT, 0, 1),
    seg(NAME_FURNACE_FUEL, 1, 1),
    seg(NAME_FURNACE_RESULT, 2, 1),
];
const SMOKER_SEGMENTS: [WindowSegment; 3] = [
    seg(NAME_SMOKER_INGREDIENT, 0, 1),
    seg(NAME_FURNACE_FUEL, 1, 1),
    seg(NAME_FURNACE_RESULT, 2, 1),
];
const BREWING_SEGMENTS: [WindowSegment; 3] = [
    seg(NAME_BREWING_INPUT, 0, 1),
    seg(NAME_BREWING_RESULT, 1, 3),
    seg(NAME_BREWING_FUEL, 4, 1),
];
const fn horse_segments<const N: u8>() -> [WindowSegment; 2] {
    [
        seg(NAME_HORSE_EQUIP, 0, N),
        seg(ContainerName::LevelEntity.wire_value(), N, 0),
    ]
}
const BARE_HORSE_SEGMENTS: [WindowSegment; 1] =
    [seg(ContainerName::LevelEntity.wire_value(), 0, 0)];
const ONE_RULE_HORSE_SEGMENTS: [WindowSegment; 2] = horse_segments::<1>();
const TWO_RULE_HORSE_SEGMENTS: [WindowSegment; 2] = horse_segments::<2>();
const CRAFTER_SEGMENTS: [WindowSegment; 1] = [seg(NAME_CRAFTER, 0, 0)];
const VIRTUAL_CONTAINER_SEGMENTS: [WindowSegment; 1] = [seg(
    NAME_VIRTUAL_CONTAINER,
    0,
    super::MAX_VIRTUAL_CONTAINER_SLOTS as u8,
)];

impl WindowKind {
    /// The screen for a `ContainerOpen` window type; `None` for types with no screen here.
    #[must_use]
    pub const fn from_window_type(window_type: i8) -> Option<Self> {
        Some(match window_type {
            WINDOW_TYPE_CONTAINER | WINDOW_TYPE_CART_CHEST | WINDOW_TYPE_CHEST_BOAT => {
                Self::Storage
            }
            WINDOW_TYPE_WORKBENCH => Self::Workbench,
            WINDOW_TYPE_FURNACE => Self::Furnace,
            WINDOW_TYPE_BLAST_FURNACE => Self::BlastFurnace,
            WINDOW_TYPE_SMOKER => Self::Smoker,
            WINDOW_TYPE_ENCHANTMENT => Self::Enchanting,
            WINDOW_TYPE_BREWING_STAND => Self::Brewing,
            WINDOW_TYPE_ANVIL => Self::Anvil,
            WINDOW_TYPE_DISPENSER => Self::Dispenser,
            WINDOW_TYPE_DROPPER => Self::Dropper,
            WINDOW_TYPE_HOPPER | WINDOW_TYPE_CART_HOPPER => Self::Hopper,
            WINDOW_TYPE_HORSE => Self::Horse(HorseEquipment::Two),
            WINDOW_TYPE_BEACON => Self::Beacon,
            WINDOW_TYPE_LOOM => Self::Loom,
            WINDOW_TYPE_GRINDSTONE => Self::Grindstone,
            WINDOW_TYPE_STONECUTTER => Self::Stonecutter,
            WINDOW_TYPE_CARTOGRAPHY => Self::Cartography,
            WINDOW_TYPE_SMITHING_TABLE => Self::Smithing,
            WINDOW_TYPE_CRAFTER => Self::Crafter,
            WINDOW_TYPE_LECTERN => Self::Lectern,
            WINDOW_TYPE_TRADE => Self::Trade { modern: true },
            _ => return None,
        })
    }

    /// The window's own cells, or `None` when its cells live in the UI inventory.
    #[must_use]
    pub const fn open_cells(self) -> Option<OpenCells> {
        Some(match self {
            // Server menus can use non-row sizes and cells beyond the vanilla chest grids.
            Self::Storage => OpenCells::Generic(&GENERIC_STORAGE_LENGTHS),
            Self::Dispenser | Self::Dropper => OpenCells::Generic(&[9]),
            Self::Hopper => OpenCells::Generic(&[5]),
            Self::Furnace => OpenCells::Named {
                lengths: &[3],
                segments: &FURNACE_SEGMENTS,
            },
            Self::BlastFurnace => OpenCells::Named {
                lengths: &[3],
                segments: &BLAST_SEGMENTS,
            },
            Self::Smoker => OpenCells::Named {
                lengths: &[3],
                segments: &SMOKER_SEGMENTS,
            },
            Self::Brewing => OpenCells::Named {
                lengths: &[5],
                segments: &BREWING_SEGMENTS,
            },
            // The mount's metadata, not the content length, decides how much chest is shown.
            Self::Horse(equipment) => OpenCells::Named {
                lengths: match equipment {
                    HorseEquipment::None | HorseEquipment::One { .. } => MOUNT_LENGTHS,
                    HorseEquipment::Two => MOUNT_LENGTHS.split_at(1).1,
                },
                segments: match equipment {
                    HorseEquipment::None => &BARE_HORSE_SEGMENTS,
                    HorseEquipment::One { .. } => &ONE_RULE_HORSE_SEGMENTS,
                    HorseEquipment::Two => &TWO_RULE_HORSE_SEGMENTS,
                },
            },
            Self::Crafter => OpenCells::Named {
                lengths: &[9],
                segments: &CRAFTER_SEGMENTS,
            },
            Self::VirtualContainer => OpenCells::Named {
                lengths: VIRTUAL_CONTAINER_LENGTHS,
                segments: &VIRTUAL_CONTAINER_SEGMENTS,
            },
            Self::Workbench
            | Self::Enchanting
            | Self::Anvil
            | Self::Beacon
            | Self::Loom
            | Self::Grindstone
            | Self::Stonecutter
            | Self::Cartography
            | Self::Smithing
            | Self::Lectern => return None,
            Self::Trade { .. } => return None,
        })
    }

    /// Whether the window keeps its cells in the personal UI inventory.
    #[must_use]
    pub const fn is_ui_backed(self) -> bool {
        self.open_cells().is_none()
    }

    /// Lengths an `InventoryContent` for this window's own cells may have.
    #[must_use]
    pub const fn content_lengths(self) -> &'static [usize] {
        match self.open_cells() {
            Some(OpenCells::Generic(lengths) | OpenCells::Named { lengths, .. }) => lengths,
            None => &[],
        }
    }
}

/// The container name and cell a request for `cell` of an open window names. `content_name` is the name the window's content arrived under, so a
/// barrel or shulker box echoes its own name instead of the level-entity one.
#[must_use]
pub fn open_cell_request(
    kind: WindowKind,
    cell: u16,
    dynamic_id: Option<u32>,
    content_name: Option<u8>,
) -> Option<(StackRequestContainer, u16)> {
    match kind.open_cells()? {
        OpenCells::Generic(_) => Some(match content_name {
            Some(name @ (NAME_SHULKER_BOX | NAME_BARREL)) => {
                (StackRequestContainer::OpenWindow { name, dynamic_id }, cell)
            }
            _ => (StackRequestContainer::LevelEntity { dynamic_id }, cell),
        }),
        OpenCells::Named { segments, .. } => {
            let cell = u8::try_from(cell).ok()?;
            let segment = segment_of_cell(segments, cell)?;
            let container = if segment.name == super::address::CONTAINER_NAME_LEVEL_ENTITY {
                StackRequestContainer::LevelEntity { dynamic_id }
            } else {
                StackRequestContainer::OpenWindow {
                    name: segment.name,
                    dynamic_id: None,
                }
            };
            Some((container, u16::from(cell)))
        }
    }
}

fn segment_of_cell(segments: &[WindowSegment], cell: u8) -> Option<WindowSegment> {
    segments
        .iter()
        .rev()
        .find(|segment| cell >= segment.first)
        .copied()
        .filter(|segment| segment.count == 0 || cell < segment.first + segment.count)
}

/// The first open-window cell a named run starts at, for content or slot
/// updates addressed by `name`; `None` when the window has no such run.
#[must_use]
pub fn open_name_first_cell(kind: WindowKind, name: u8) -> Option<u8> {
    match kind.open_cells()? {
        OpenCells::Generic(_) => matches!(
            name,
            super::address::CONTAINER_NAME_LEVEL_ENTITY | NAME_SHULKER_BOX | NAME_BARREL
        )
        .then_some(0),
        OpenCells::Named { segments, .. } => segments
            .iter()
            .find(|segment| segment.name == name)
            .map(|segment| segment.first),
    }
}

/// Whether `name` is a chest-like container name that maps onto generic storage.
#[must_use]
pub const fn is_chest_like_name(name: u8) -> bool {
    matches!(name, NAME_SHULKER_BOX | NAME_BARREL)
}

/// Whether `name` addresses a cell of a named open window.
#[must_use]
pub const fn is_open_window_name(name: u8) -> bool {
    matches!(
        name,
        NAME_BREWING_INPUT
            | NAME_BREWING_RESULT
            | NAME_BREWING_FUEL
            | NAME_FURNACE_FUEL
            | NAME_FURNACE_INGREDIENT
            | NAME_FURNACE_RESULT
            | NAME_HORSE_EQUIP
            | NAME_BLAST_FURNACE_INGREDIENT
            | NAME_SMOKER_INGREDIENT
            | NAME_CRAFTER
            | NAME_VIRTUAL_CONTAINER
    )
}

/// The container name vanilla gives UI inventory slot `slot`, or `None` for a
/// slot no screen uses.
#[must_use]
pub const fn ui_slot_container_name(slot: u8) -> Option<u8> {
    Some(match slot {
        1 => NAME_ANVIL_INPUT,
        2 => NAME_ANVIL_MATERIAL,
        3 => NAME_STONECUTTER_INPUT,
        slot if slot == MODERN_TRADE_SLOTS[0] => ContainerName::TradeTwoIngredientOne.wire_value(),
        slot if slot == MODERN_TRADE_SLOTS[1] => ContainerName::TradeTwoIngredientTwo.wire_value(),
        slot if slot == LEGACY_TRADE_SLOTS[0] => ContainerName::TradeIngredientOne.wire_value(),
        slot if slot == LEGACY_TRADE_SLOTS[1] => ContainerName::TradeIngredientTwo.wire_value(),
        9 => NAME_LOOM_INPUT,
        10 => NAME_LOOM_DYE,
        11 => NAME_LOOM_MATERIAL,
        12 => NAME_CARTOGRAPHY_INPUT,
        13 => NAME_CARTOGRAPHY_ADDITIONAL,
        14 => NAME_ENCHANTING_INPUT,
        15 => NAME_ENCHANTING_MATERIAL,
        16 => NAME_GRINDSTONE_INPUT,
        17 => NAME_GRINDSTONE_ADDITIONAL,
        27 => NAME_BEACON_PAYMENT,
        28..=40 => NAME_CRAFTING_INPUT,
        50 => CONTAINER_NAME_CREATED_OUTPUT,
        51 => NAME_SMITHING_INPUT,
        52 => NAME_SMITHING_MATERIAL,
        53 => NAME_SMITHING_TEMPLATE,
        _ => return None,
    })
}

/// Whether `name` is a result-preview container that mirrors UI slot 50.
#[must_use]
pub fn is_result_preview_name(name: u8) -> bool {
    RESULT_PREVIEW_NAMES.contains(&name)
}

/// The UI slot a named UI container addresses at `slot`, or `None` when the
/// name and slot disagree.
#[must_use]
pub fn ui_slot_for_name(name: u8, slot: u16) -> Option<u8> {
    let slot = u8::try_from(slot).ok()?;
    (ui_slot_container_name(slot)? == name).then_some(slot)
}

/// The request container for UI inventory slot `slot`.
#[must_use]
pub fn ui_slot_request_container(slot: u8) -> Option<StackRequestContainer> {
    Some(match ui_slot_container_name(slot)? {
        NAME_CRAFTING_INPUT => StackRequestContainer::CraftingInput,
        CONTAINER_NAME_CREATED_OUTPUT => StackRequestContainer::CreatedOutput,
        name => StackRequestContainer::OpenWindow {
            name,
            dynamic_id: None,
        },
    })
}

#[cfg(test)]
mod tests {
    use bedrock_protocol_1_26_70::enums::ContainerEnumName as Name;

    use super::*;

    fn code(name: Name) -> u8 {
        name.to_raw()
    }

    /// Every hard-coded container name matches the pinned protocol enum.
    #[test]
    fn container_name_codes_match_the_protocol_enum() {
        let pairs = [
            (NAME_ANVIL_INPUT, Name::AnvilInputContainer),
            (NAME_ANVIL_MATERIAL, Name::AnvilMaterialContainer),
            (NAME_SMITHING_INPUT, Name::SmithingTableInputContainer),
            (NAME_SMITHING_MATERIAL, Name::SmithingTableMaterialContainer),
            (NAME_BEACON_PAYMENT, Name::BeaconPaymentContainer),
            (NAME_BREWING_INPUT, Name::BrewingStandInputContainer),
            (NAME_BREWING_RESULT, Name::BrewingStandResultContainer),
            (NAME_BREWING_FUEL, Name::BrewingStandFuelContainer),
            (NAME_CRAFTING_INPUT, Name::CraftingInputContainer),
            (NAME_ENCHANTING_INPUT, Name::EnchantingInputContainer),
            (NAME_ENCHANTING_MATERIAL, Name::EnchantingMaterialContainer),
            (NAME_FURNACE_FUEL, Name::FurnaceFuelContainer),
            (NAME_FURNACE_INGREDIENT, Name::FurnaceIngredientContainer),
            (NAME_FURNACE_RESULT, Name::FurnaceResultContainer),
            (NAME_HORSE_EQUIP, Name::HorseEquipContainer),
            (NAME_SHULKER_BOX, Name::ShulkerBoxContainer),
            (NAME_LOOM_INPUT, Name::LoomInputContainer),
            (NAME_LOOM_DYE, Name::LoomDyeContainer),
            (NAME_LOOM_MATERIAL, Name::LoomMaterialContainer),
            (
                NAME_BLAST_FURNACE_INGREDIENT,
                Name::BlastFurnaceIngredientContainer,
            ),
            (NAME_SMOKER_INGREDIENT, Name::SmokerIngredientContainer),
            (NAME_GRINDSTONE_INPUT, Name::GrindstoneInputContainer),
            (
                NAME_GRINDSTONE_ADDITIONAL,
                Name::GrindstoneAdditionalContainer,
            ),
            (NAME_STONECUTTER_INPUT, Name::StonecutterInputContainer),
            (NAME_CARTOGRAPHY_INPUT, Name::CartographyInputContainer),
            (
                NAME_CARTOGRAPHY_ADDITIONAL,
                Name::CartographyAdditionalContainer,
            ),
            (NAME_BARREL, Name::BarrelContainer),
            (NAME_SMITHING_TEMPLATE, Name::SmithingTableTemplateContainer),
            (NAME_CRAFTER, Name::CrafterLevelEntityContainer),
            (NAME_VIRTUAL_CONTAINER, Name::VirtualContainer),
            (2, Name::AnvilResultPreviewContainer),
            (5, Name::SmithingTableResultPreviewContainer),
            (14, Name::CraftingOutputPreviewContainer),
            (44, Name::LoomResultPreviewContainer),
            (52, Name::GrindstoneResultPreviewContainer),
            (54, Name::StonecutterResultPreviewContainer),
            (57, Name::CartographyResultPreviewContainer),
            (33, Name::TradeResultPreviewContainer),
        ];
        for (expected, name) in pairs {
            assert_eq!(code(name), expected);
        }
    }

    #[test]
    fn every_ui_slot_name_round_trips() {
        for slot in 0..UI_SLOT_COUNT as u8 {
            if let Some(name) = ui_slot_container_name(slot) {
                assert_eq!(ui_slot_for_name(name, u16::from(slot)), Some(slot));
            }
        }
        assert_eq!(ui_slot_for_name(0, 2), None);
    }

    #[test]
    fn named_windows_address_their_segments() {
        let (container, slot) =
            open_cell_request(WindowKind::Furnace, 1, None, None).expect("fuel cell");
        assert_eq!(
            container,
            StackRequestContainer::OpenWindow {
                name: NAME_FURNACE_FUEL,
                dynamic_id: None
            }
        );
        assert_eq!(slot, 1);
        assert!(open_cell_request(WindowKind::Furnace, 3, None, None).is_none());
        let (brew, _) = open_cell_request(WindowKind::Brewing, 3, None, None).expect("bottle");
        assert_eq!(
            brew,
            StackRequestContainer::OpenWindow {
                name: NAME_BREWING_RESULT,
                dynamic_id: None
            }
        );
        let (horse, _) =
            open_cell_request(WindowKind::Horse(HorseEquipment::Two), 9, Some(4), None)
                .expect("chest");
        assert_eq!(
            horse,
            StackRequestContainer::LevelEntity {
                dynamic_id: Some(4)
            }
        );
    }

    #[test]
    fn mount_storage_requests_start_after_the_equipment_rules() {
        for (equipment, slots) in [
            (HorseEquipment::None, 0),
            (HorseEquipment::One { role: 1 }, 1),
            (HorseEquipment::Two, 2),
        ] {
            assert_eq!(equipment.slots(), slots);
            for cell in 0..9 {
                let (container, slot) =
                    open_cell_request(WindowKind::Horse(equipment), cell, None, None).unwrap();
                assert_eq!(slot, cell);
                let storage = container == StackRequestContainer::LevelEntity { dynamic_id: None };
                assert_eq!(storage, cell >= u16::from(slots), "{equipment:?}: {cell}");
            }
        }
    }

    #[test]
    fn generic_cells_past_one_byte_keep_their_cell() {
        let (_, slot) = open_cell_request(WindowKind::Storage, 508, None, None).unwrap();
        assert_eq!(slot, 508);
        assert!(open_cell_request(WindowKind::Furnace, 256, None, None).is_none());
    }

    #[test]
    fn generic_windows_echo_barrel_and_shulker_names() {
        let (container, _) =
            open_cell_request(WindowKind::Storage, 2, None, Some(NAME_BARREL)).expect("cell");
        assert_eq!(
            container,
            StackRequestContainer::OpenWindow {
                name: NAME_BARREL,
                dynamic_id: None
            }
        );
        let (container, _) = open_cell_request(WindowKind::Hopper, 2, Some(1), None).expect("cell");
        assert_eq!(
            container,
            StackRequestContainer::LevelEntity {
                dynamic_id: Some(1)
            }
        );
    }

    #[test]
    fn window_types_classify() {
        assert_eq!(WindowKind::from_window_type(0), Some(WindowKind::Storage));
        assert_eq!(WindowKind::from_window_type(2), Some(WindowKind::Furnace));
        assert_eq!(WindowKind::from_window_type(-1), None);
        assert!(WindowKind::Anvil.is_ui_backed());
        assert!(!WindowKind::Hopper.is_ui_backed());
    }

    #[test]
    fn windowless_responses_project_named_containers_onto_screen_cells() {
        use super::super::ContainerIdentity;
        use super::super::address::{CanonicalCell, project_container_cell};
        let at = |name: u8, dynamic_id: Option<u32>| ContainerIdentity {
            window_id: None,
            slot_type: Some(name),
            dynamic_id,
        };
        assert_eq!(
            project_container_cell(&at(NAME_ANVIL_MATERIAL, None), 2),
            Some(CanonicalCell::UiSlot(2))
        );
        assert_eq!(
            project_container_cell(&at(NAME_ANVIL_MATERIAL, None), 1),
            None
        );
        assert_eq!(
            project_container_cell(&at(2, None), 50),
            Some(CanonicalCell::CreatedOutput)
        );
        assert_eq!(
            project_container_cell(&at(NAME_FURNACE_FUEL, None), 0),
            Some(CanonicalCell::WindowSlot { name: 24, slot: 0 })
        );
        assert_eq!(
            project_container_cell(&at(NAME_BARREL, Some(3)), 4),
            Some(CanonicalCell::GenericStorage {
                dynamic_id: Some(3),
                slot: 4
            })
        );
        assert_eq!(
            project_container_cell(&at(NAME_VIRTUAL_CONTAINER, None), 12),
            Some(CanonicalCell::WindowSlot {
                name: NAME_VIRTUAL_CONTAINER,
                slot: 12,
            })
        );
        let (virtual_container, slot) =
            open_cell_request(WindowKind::VirtualContainer, 53, None, None).expect("last slot");
        assert_eq!(
            virtual_container,
            StackRequestContainer::OpenWindow {
                name: NAME_VIRTUAL_CONTAINER,
                dynamic_id: None,
            }
        );
        assert_eq!(slot, 53);
        assert!(open_cell_request(WindowKind::VirtualContainer, 54, None, None).is_none());
        assert_eq!(
            WindowKind::from_window_type(WINDOW_TYPE_VIRTUAL_CONTAINER),
            None
        );
    }
}

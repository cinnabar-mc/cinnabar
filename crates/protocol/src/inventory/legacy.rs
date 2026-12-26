use bedrock_protocol_1_26_70::enums::{
    ContainerEnumName, InventorySourceInventorySourceFlags as Flags,
    InventorySourceType as SourceType,
};
use bedrock_protocol_1_26_70::packets::InventoryTransaction;
use bedrock_protocol_1_26_70::types::{
    InventoryAction, InventorySource, InventoryTransactionData, InventoryTransactionPacketData,
    ItemStackLegacyRequestID, LegacySetSlot,
};
use bedrock_protocol_1_26_70::wire;
use std::sync::atomic::{AtomicI32, Ordering};

use super::{InventoryPacketError, MAX_CONTAINER_SLOTS, VerifiedNetworkItemStack};

/// One process-wide namespace for drops, placements and air-use transactions.
static LEGACY_REQUEST_IDS: AtomicI32 = AtomicI32::new(FIRST_LEGACY_REQUEST_ID);
const FIRST_LEGACY_REQUEST_ID: i32 = -4;

/// Reserves a unique negative even transaction id, or refuses when the counter cannot advance.
/// Unsent transactions consume their reservation too, so retries never reuse another owner's id.
pub fn next_legacy_request_id() -> Option<i32> {
    allocate_legacy_request_id(&LEGACY_REQUEST_IDS)
}

/// Advances a legacy counter without wrapping into a previously allocated id.
fn allocate_legacy_request_id(counter: &AtomicI32) -> Option<i32> {
    counter
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_sub(2))
        .ok()
}

/// A normal transaction's inventory write, or the leg that balances an item entering or leaving.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum NormalInventorySource {
    Container(i8),
    World {
        randomly: bool,
    },
    /// The creative catalog; its slot is [`CREATIVE_DELETE_SLOT`] or [`CREATIVE_CREATE_SLOT`].
    Creative,
    /// An ingredient a craft uses up or an extra result it gives back; its slot is the grid cell.
    CraftingIngredient,
    /// The main result of a craft, always in slot 0.
    CraftingResult,
}

/// The pseudo-windows that balance a craft, under the source type no real window uses.
const CRAFTING_INGREDIENT_WINDOW_ID: i8 = -5;
const CRAFTING_RESULT_WINDOW_ID: i8 = -4;

/// The creative catalog slot a deleted item goes into.
pub const CREATIVE_DELETE_SLOT: u32 = 0;
/// The creative catalog slot a created item comes out of.
pub const CREATIVE_CREATE_SLOT: u32 = 1;

#[derive(Debug, Clone)]
pub struct NormalInventoryChange {
    pub source: NormalInventorySource,
    pub slot: u32,
    pub from: VerifiedNetworkItemStack,
    pub to: VerifiedNetworkItemStack,
}

/// Whether `id` can name a legacy transaction; the native client numbers them negative and even,
/// apart from the odd item stack request ids.
#[must_use]
pub const fn is_legacy_request_id(id: i32) -> bool {
    id < -1 && id & 1 == 0
}

/// Serializes exact old/new descriptors without stack or request identifiers.
pub fn normal_inventory_transaction_packet(
    changes: Vec<NormalInventoryChange>,
) -> Result<crate::Packet, InventoryPacketError> {
    normal_transaction(changes).map(crate::Packet::new)
}

/// A drop from player inventory `slot` with no window open, which the native client sends as a
/// normal transaction even when the server owns the inventory. A remainder stamped with
/// `legacy_request_id` asks the server to restate that slot; an emptied slot carries none.
pub fn inventory_drop_transaction_packet(
    slot: u8,
    legacy_request_id: Option<i32>,
    changes: Vec<NormalInventoryChange>,
) -> Result<crate::Packet, InventoryPacketError> {
    let mut transaction = normal_transaction(changes)?;
    if let Some(id) = legacy_request_id {
        if !is_legacy_request_id(id) {
            return Err(InventoryPacketError::InvalidLegacyRequestId(id));
        }
        transaction.legacy_request_id = ItemStackLegacyRequestID(id);
        transaction.legacy_set_item_slots = Some(vec![LegacySetSlot {
            container_enum: ContainerEnumName::InventoryContainer,
            slots: vec![slot].into(),
        }]);
    }
    Ok(crate::Packet::new(transaction))
}

fn normal_transaction(
    changes: Vec<NormalInventoryChange>,
) -> Result<InventoryTransaction, InventoryPacketError> {
    if changes.is_empty() || changes.len() > MAX_CONTAINER_SLOTS {
        return Err(InventoryPacketError::InvalidNormalTransactionActionCount(
            changes.len(),
        ));
    }
    let actions = changes
        .into_iter()
        .map(|change| {
            let source = match change.source {
                NormalInventorySource::Container(window_id) => InventorySource {
                    source_type: SourceType::ContainerInventory,
                    container_id: Some(wire::I8(window_id)),
                    bit_flags: None,
                },
                NormalInventorySource::World { randomly } => InventorySource {
                    source_type: SourceType::WorldInteraction,
                    container_id: None,
                    bit_flags: Some(if randomly {
                        Flags::WorldInteractionRandom
                    } else {
                        Flags::NoFlag
                    }),
                },
                NormalInventorySource::Creative => InventorySource {
                    source_type: SourceType::CreativeInventory,
                    container_id: None,
                    bit_flags: None,
                },
                NormalInventorySource::CraftingIngredient => {
                    crafting_source(CRAFTING_INGREDIENT_WINDOW_ID)
                }
                NormalInventorySource::CraftingResult => crafting_source(CRAFTING_RESULT_WINDOW_ID),
            };
            Ok(InventoryAction {
                source,
                slot: wire::VarUInt(change.slot),
                from_item: change.from.into_transaction_vendor_item()?,
                to_item: change.to.into_transaction_vendor_item()?,
            })
        })
        .collect::<Result<_, InventoryPacketError>>()?;
    Ok(InventoryTransaction {
        transaction: InventoryTransactionPacketData::NormalTransactionData {
            actions: InventoryTransactionData { actions },
        },
        ..Default::default()
    })
}

fn crafting_source(window_id: i8) -> InventorySource {
    InventorySource {
        source_type: SourceType::NonImplementedFeatureTodo,
        container_id: Some(wire::I8(window_id)),
        bit_flags: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stack with a server id, so an omitted id on the wire is observable.
    fn identified(count: u16, stack_network_id: i32) -> VerifiedNetworkItemStack {
        let extra: std::sync::Arc<[u8]> = std::sync::Arc::from([0x0a, 0x00, 0x00]);
        let digest = <sha2::Sha256 as sha2::Digest>::digest(&extra).into();
        let stack = crate::NetworkItemStack {
            network_id: 321,
            metadata: 0,
            stack_network_id,
            count,
            nbt_digest: digest,
            block_runtime_id: 0,
            extra_data: extra,
        };
        VerifiedNetworkItemStack::try_new(stack, digest).unwrap()
    }

    /// A drop's world and container actions decode with full contents and no stack ids.
    #[test]
    fn drop_actions_omit_stack_ids_on_the_wire() {
        let empty = crate::NetworkItemStack::empty();
        let changes = vec![
            NormalInventoryChange {
                source: NormalInventorySource::World { randomly: false },
                slot: 0,
                from: VerifiedNetworkItemStack::try_new(empty.clone(), empty.nbt_digest).unwrap(),
                to: identified(1, 91),
            },
            NormalInventoryChange {
                source: NormalInventorySource::Container(0),
                slot: 2,
                from: identified(5, 91),
                to: identified(4, -6),
            },
        ];
        let packet = inventory_drop_transaction_packet(2, Some(-6), changes).unwrap();
        let mut decoded = crate::decode_batch(crate::encode(&packet).unwrap()).unwrap();
        let bedrock_protocol_1_26_70::packets::Packet::InventoryTransaction(packet) =
            *decoded.remove(0).data
        else {
            panic!("expected inventory transaction");
        };
        assert_eq!(packet.legacy_request_id.0, -6);
        let InventoryTransactionPacketData::NormalTransactionData { actions } = packet.transaction
        else {
            panic!("expected normal transaction");
        };
        let counts: Vec<_> = actions
            .actions
            .iter()
            .map(|action| (action.from_item.stack_size.0, action.to_item.stack_size.0))
            .collect();
        assert_eq!(counts, [(0, 1), (5, 4)]);
        for action in &actions.actions {
            assert_eq!(action.from_item.net_id_variant, None);
            assert_eq!(action.to_item.net_id_variant, None);
        }
    }

    /// A creative leg names neither a window nor world flags, which would shift the slot after it.
    #[test]
    fn creative_actions_carry_only_their_slot_on_the_wire() {
        let empty = crate::NetworkItemStack::empty();
        let empty = VerifiedNetworkItemStack::try_new(empty.clone(), empty.nbt_digest).unwrap();
        let packet = normal_inventory_transaction_packet(vec![
            NormalInventoryChange {
                source: NormalInventorySource::Creative,
                slot: CREATIVE_CREATE_SLOT,
                from: identified(64, 91),
                to: empty.clone(),
            },
            NormalInventoryChange {
                source: NormalInventorySource::Creative,
                slot: CREATIVE_DELETE_SLOT,
                from: empty,
                to: identified(3, 91),
            },
        ])
        .unwrap();
        let mut decoded = crate::decode_batch(crate::encode(&packet).unwrap()).unwrap();
        let bedrock_protocol_1_26_70::packets::Packet::InventoryTransaction(packet) =
            *decoded.remove(0).data
        else {
            panic!("expected inventory transaction");
        };
        let InventoryTransactionPacketData::NormalTransactionData { actions } = packet.transaction
        else {
            panic!("expected normal transaction");
        };
        for action in &actions.actions {
            assert_eq!(action.source.source_type, SourceType::CreativeInventory);
            assert_eq!(action.source.container_id, None);
            assert_eq!(action.source.bit_flags, None);
        }
        let legs: Vec<_> = actions
            .actions
            .iter()
            .map(|action| {
                (
                    action.slot.0,
                    action.from_item.stack_size.0,
                    action.to_item.stack_size.0,
                )
            })
            .collect();
        assert_eq!(legs, [(1, 64, 0), (0, 0, 3)]);
    }

    /// Crafting legs name their pseudo-window, which servers tell results from ingredients by, and
    /// follow the container and world legs they balance.
    #[test]
    fn crafting_actions_carry_their_pseudo_window_after_real_sources_on_the_wire() {
        let empty = crate::NetworkItemStack::empty();
        let empty = VerifiedNetworkItemStack::try_new(empty.clone(), empty.nbt_digest).unwrap();
        let packet = normal_inventory_transaction_packet(vec![
            NormalInventoryChange {
                source: NormalInventorySource::Container(124),
                slot: 40,
                from: identified(2, 91),
                to: empty.clone(),
            },
            NormalInventoryChange {
                source: NormalInventorySource::World { randomly: false },
                slot: 0,
                from: empty.clone(),
                to: identified(4, 91),
            },
            NormalInventoryChange {
                source: NormalInventorySource::CraftingIngredient,
                slot: 8,
                from: empty.clone(),
                to: identified(2, 91),
            },
            NormalInventoryChange {
                source: NormalInventorySource::CraftingResult,
                slot: 0,
                from: identified(4, 91),
                to: empty,
            },
        ])
        .unwrap();
        let mut decoded = crate::decode_batch(crate::encode(&packet).unwrap()).unwrap();
        let bedrock_protocol_1_26_70::packets::Packet::InventoryTransaction(packet) =
            *decoded.remove(0).data
        else {
            panic!("expected inventory transaction");
        };
        let InventoryTransactionPacketData::NormalTransactionData { actions } = packet.transaction
        else {
            panic!("expected normal transaction");
        };
        let legs: Vec<_> = actions
            .actions
            .iter()
            .map(|action| {
                let source_type = action.source.source_type.to_raw();
                assert_eq!(action.source.bit_flags.is_some(), source_type == 2);
                assert_eq!(action.from_item.net_id_variant, None);
                assert_eq!(action.to_item.net_id_variant, None);
                (
                    source_type,
                    action.source.container_id.map(|id| id.0),
                    action.slot.0,
                    action.from_item.stack_size.0,
                    action.to_item.stack_size.0,
                )
            })
            .collect();
        assert_eq!(
            legs,
            [
                (0, Some(124), 40, 2, 0),
                (2, None, 0, 0, 4),
                (99_999, Some(-5), 8, 0, 2),
                (99_999, Some(-4), 0, 4, 0),
            ]
        );
    }

    #[test]
    fn legacy_ids_are_even_and_never_reused_at_exhaustion() {
        let counter = AtomicI32::new(FIRST_LEGACY_REQUEST_ID);
        assert!(is_legacy_request_id(FIRST_LEGACY_REQUEST_ID));
        assert_eq!(
            allocate_legacy_request_id(&counter),
            Some(FIRST_LEGACY_REQUEST_ID)
        );
        assert_eq!(
            allocate_legacy_request_id(&counter),
            Some(FIRST_LEGACY_REQUEST_ID - 2)
        );
        counter.store(i32::MIN + 2, Ordering::Relaxed);
        assert_eq!(allocate_legacy_request_id(&counter), Some(i32::MIN + 2));
        assert_eq!(allocate_legacy_request_id(&counter), None);
        assert_eq!(allocate_legacy_request_id(&counter), None);
    }
}

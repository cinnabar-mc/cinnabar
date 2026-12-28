//! The server's creative inventory catalog.

use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

use bedrock_protocol_1_26_70::enums::CreativeItemCategory as Category;
use bedrock_protocol_1_26_70::packets::CreativeContent;

use super::{InventoryEvent, InventoryPacketError, make_stack};
use crate::item::{ItemRegistryEntry, NetworkItemStack};

/// Budget for both normalized record arrays. Names and stack data are bounded by the wire batch.
const MAX_CREATIVE_RECORD_BYTES: usize = 16 * 1024 * 1024;
/// Most items that fit when the catalog has no groups.
pub const MAX_CREATIVE_ITEMS: usize = MAX_CREATIVE_RECORD_BYTES / size_of::<CreativeItem>();
/// Most groups that fit when the catalog has no items.
pub const MAX_CREATIVE_GROUPS: usize = MAX_CREATIVE_RECORD_BYTES / size_of::<CreativeGroup>();

#[derive(Debug, Clone, Copy, Eq, Hash, PartialEq)]
pub enum CreativeCategory {
    Construction,
    Nature,
    Equipment,
    Items,
    CommandOnly,
    Unknown(u8),
}

impl CreativeCategory {
    /// Converts the legacy `item_properties.creative_category` value to the
    /// category used by the CreativeContent packet.
    #[must_use]
    pub const fn from_legacy_value(value: u8) -> Self {
        match value {
            1 => Self::Construction,
            2 => Self::Nature,
            3 => Self::Equipment,
            4 => Self::Items,
            5 => Self::CommandOnly,
            value => Self::Unknown(value),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CreativeGroup {
    pub category: CreativeCategory,
    pub name: Arc<str>,
    /// The item a collapsed named group shows; `None` when absent or malformed.
    pub icon: Option<NetworkItemStack>,
}

impl CreativeGroup {
    /// Whether the group lacks a name or an icon item, so its items list without a group head.
    #[must_use]
    pub fn is_anonymous(&self) -> bool {
        self.name.is_empty() || self.icon.as_ref().is_none_or(NetworkItemStack::is_empty)
    }

    /// Whether the group can fold behind a head: it has a name and an icon item in `registry`.
    #[must_use]
    pub fn has_head(&self, registry: &BTreeMap<i32, ItemRegistryEntry>) -> bool {
        !self.is_anonymous()
            && self
                .icon
                .as_ref()
                .is_some_and(|icon| registry.contains_key(&icon.network_id))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreativeItem {
    pub creative_network_id: u32,
    /// The advertised stack; servers commonly advertise a count of one.
    pub stack: NetworkItemStack,
    pub group: u32,
}

/// One complete creative publication; it replaces any earlier one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreativeContentEvent {
    pub groups: Arc<[CreativeGroup]>,
    /// Sorted by creative network id.
    pub items: Arc<[CreativeItem]>,
    /// Well-formed entries that were not retained (empty or duplicate ids).
    pub skipped: usize,
}

impl CreativeContentEvent {
    #[must_use]
    pub fn item(&self, creative_network_id: u32) -> Option<&CreativeItem> {
        let index = self
            .items
            .binary_search_by_key(&creative_network_id, |item| item.creative_network_id)
            .ok()?;
        self.items.get(index)
    }
}

/// The count of a catalog entry or group icon. Vanilla clamps the signed wire value to `1..=64`,
/// so a server that sends zero still lists the item.
fn catalog_count(wire: u16) -> u16 {
    wire.cast_signed().clamp(1, 64).cast_unsigned()
}

/// Normalizes a creative publication. Oversized catalogs are refused as a
/// whole; odd entries are skipped and counted.
pub fn normalize_creative_content(
    packet: CreativeContent,
) -> Result<Option<InventoryEvent>, InventoryPacketError> {
    let item_bytes = packet
        .entries
        .len()
        .saturating_mul(size_of::<CreativeItem>());
    let group_bytes = packet
        .groups
        .len()
        .saturating_mul(size_of::<CreativeGroup>());
    if item_bytes.saturating_add(group_bytes) > MAX_CREATIVE_RECORD_BYTES {
        tracing::warn!(
            items = packet.entries.len(),
            groups = packet.groups.len(),
            "creative catalog exceeds the record budget"
        );
        return Ok(None);
    }
    let mut named_groups = HashMap::new();
    let mut group_indices = Vec::with_capacity(packet.groups.len());
    let mut groups = Vec::with_capacity(packet.groups.len());
    for group in packet.groups {
        let group = CreativeGroup {
            category: match group.creative_category {
                Category::Construction => CreativeCategory::Construction,
                Category::Nature => CreativeCategory::Nature,
                Category::Equipment => CreativeCategory::Equipment,
                Category::Items => CreativeCategory::Items,
                Category::ItemCommandOnly => CreativeCategory::CommandOnly,
                Category::Unknown(code) => CreativeCategory::Unknown(code),
            },
            name: Arc::from(group.name.to_string_lossy()),
            icon: make_stack(
                group.group_icon_item.id.0,
                i32::from_ne_bytes(group.group_icon_item.aux_value.0.to_ne_bytes()),
                -1,
                catalog_count(group.group_icon_item.stack_size.0),
                group.group_icon_item.block_runtime_id.0,
                &group.group_icon_item.user_data_buffer,
            )
            .ok(),
        };
        let index = if group.is_anonymous() {
            // Anonymous groups delimit catalog order and may intentionally recur.
            groups.push(group);
            groups.len() - 1
        } else {
            // A repeat with another icon is a separate group.
            *named_groups.entry(group).or_insert_with_key(|group| {
                groups.push(group.clone());
                groups.len() - 1
            })
        };
        group_indices.push(u32::try_from(index).expect("creative group index fits in u32"));
    }
    drop(named_groups);
    let mut skipped = 0;
    let mut items = Vec::with_capacity(packet.entries.len());
    for entry in packet.entries {
        let item = entry.item_instance;
        let Ok(stack) = make_stack(
            item.id.0,
            i32::from_ne_bytes(item.aux_value.0.to_ne_bytes()),
            -1,
            catalog_count(item.stack_size.0),
            item.block_runtime_id.0,
            &item.user_data_buffer,
        ) else {
            skipped += 1;
            continue;
        };
        let group = usize::try_from(entry.group_index.0)
            .ok()
            .and_then(|index| group_indices.get(index).copied())
            .unwrap_or(entry.group_index.0);
        items.push(CreativeItem {
            creative_network_id: entry.creative_net_id.0,
            stack,
            group,
        });
    }
    items.sort_by_key(|item| item.creative_network_id);
    let before = items.len();
    items.dedup_by_key(|item| item.creative_network_id);
    skipped += before - items.len();
    Ok(Some(InventoryEvent::Creative(CreativeContentEvent {
        groups: groups.into(),
        items: Arc::from(items),
        skipped,
    })))
}

#[cfg(test)]
mod tests {
    use bedrock_protocol_1_26_70::types::{
        CreativeGroupInfo, CreativeItemEntry, CreativeItemNetID,
        NetworkItemInstanceDescriptorSerializedData,
    };
    use bedrock_protocol_1_26_70::wire;

    use super::*;

    fn entry_in_group(id: u32, network_id: i32, group: u32) -> CreativeItemEntry {
        CreativeItemEntry {
            creative_net_id: CreativeItemNetID(id),
            item_instance: NetworkItemInstanceDescriptorSerializedData {
                id: wire::ZigZag32(network_id),
                stack_size: wire::U16LE(1),
                aux_value: wire::VarUInt(0),
                block_runtime_id: wire::ZigZag32(0),
                user_data_buffer: bytes::Bytes::new(),
            },
            group_index: wire::VarUInt(group),
        }
    }

    fn entry(id: u32, network_id: i32) -> CreativeItemEntry {
        entry_in_group(id, network_id, 0)
    }

    /// A group whose icon is one item `icon`; network id 0 is the empty item.
    fn group(category: Category, name: &str, icon: i32) -> CreativeGroupInfo {
        CreativeGroupInfo {
            creative_category: category,
            name: name.into(),
            group_icon_item: entry(0, icon).item_instance,
        }
    }

    /// Entries sort by id; empty items and duplicate ids are skipped, not fatal.
    #[test]
    fn creative_catalog_is_sorted_and_lenient_about_odd_entries() {
        let packet = CreativeContent {
            groups: vec![CreativeGroupInfo {
                creative_category: Category::Construction,
                name: "itemGroup.name.planks".into(),
                ..Default::default()
            }],
            entries: vec![entry(9, 5), entry(2, 1), entry(4, 0), entry(9, 6)],
        };
        let Some(InventoryEvent::Creative(catalog)) = normalize_creative_content(packet).unwrap()
        else {
            panic!("a creative publication");
        };
        assert_eq!(catalog.items.len(), 2);
        assert_eq!(catalog.skipped, 2);
        assert_eq!(catalog.item(9).unwrap().stack.network_id, 5);
        assert_eq!(catalog.item(2).unwrap().stack.count, 1);
        assert!(catalog.item(4).is_none());
        assert_eq!(catalog.groups[0].category, CreativeCategory::Construction);
    }

    #[test]
    fn large_pack_creative_catalog_preserves_tail_items_and_group_indices() {
        let packet = CreativeContent {
            groups: (0..=4096).map(|_| group(Category::Items, "", 0)).collect(),
            entries: (1..=16_385)
                .rev()
                .map(|id| entry_in_group(id, 1, 4096))
                .collect(),
        };
        let Some(InventoryEvent::Creative(catalog)) = normalize_creative_content(packet).unwrap()
        else {
            panic!("missing large creative catalog");
        };
        assert_eq!(catalog.groups.len(), 4097);
        assert_eq!(catalog.items.len(), 16_385);
        assert_eq!(catalog.skipped, 0);
        assert_eq!(catalog.item(16_385).unwrap().group, 4096);
        assert_eq!(catalog.item(1).unwrap().group, 4096);
    }

    #[test]
    fn oversized_creative_catalogs_are_refused_whole() {
        let packet = CreativeContent {
            groups: Vec::new(),
            entries: (0..=MAX_CREATIVE_ITEMS as u32)
                .map(|id| entry(id, 1))
                .collect(),
        };
        assert_eq!(normalize_creative_content(packet).unwrap(), None);
    }

    #[test]
    fn items_and_groups_share_the_creative_record_budget() {
        let packet = CreativeContent {
            groups: vec![group(Category::Items, "", 0); MAX_CREATIVE_GROUPS],
            entries: vec![entry(1, 1), entry(2, 1)],
        };
        assert_eq!(normalize_creative_content(packet).unwrap(), None);
    }

    #[test]
    fn duplicate_named_groups_share_one_index_and_preserve_anonymous_boundaries() {
        let packet = CreativeContent {
            groups: vec![
                group(Category::Construction, "itemGroup.name.stairs", 1),
                group(Category::Construction, "itemGroup.name.fence", 3),
                group(Category::Construction, "itemGroup.name.stairs", 1),
                group(Category::Nature, "itemGroup.name.stairs", 4),
                group(Category::Construction, "", 0),
                group(Category::Construction, "", 0),
            ],
            entries: vec![
                entry_in_group(1, 1, 0),
                entry_in_group(2, 2, 2),
                entry_in_group(3, 3, 1),
                entry_in_group(4, 4, 3),
                entry_in_group(5, 5, 4),
                entry_in_group(6, 6, 5),
            ],
        };
        let Some(InventoryEvent::Creative(catalog)) = normalize_creative_content(packet).unwrap()
        else {
            panic!("creative catalog")
        };

        assert_eq!(catalog.groups.len(), 5);
        assert_eq!(catalog.groups[0].name.as_ref(), "itemGroup.name.stairs");
        assert_eq!(catalog.groups[1].name.as_ref(), "itemGroup.name.fence");
        assert_eq!(catalog.groups[2].category, CreativeCategory::Nature);
        assert!(catalog.groups[3].name.is_empty());
        assert!(catalog.groups[4].name.is_empty());
        assert_eq!(catalog.item(1).unwrap().group, 0);
        assert_eq!(catalog.item(2).unwrap().group, 0);
        assert_eq!(catalog.item(3).unwrap().group, 1);
        assert_eq!(catalog.item(4).unwrap().group, 2);
        assert_eq!(catalog.item(5).unwrap().group, 3);
        assert_eq!(catalog.item(6).unwrap().group, 4);
    }

    /// Merging groups with other icons would drop one icon and fold the wrong items behind it.
    #[test]
    fn groups_sharing_a_name_merge_only_with_the_same_icon() {
        for icons in [[0, 1], [1, 0], [1, 2], [2, 1]] {
            let packet = CreativeContent {
                groups: icons
                    .map(|icon| group(Category::Construction, "itemGroup.name.stairs", icon))
                    .into(),
                entries: vec![entry_in_group(1, 1, 0), entry_in_group(2, 2, 1)],
            };
            let Some(InventoryEvent::Creative(catalog)) =
                normalize_creative_content(packet).unwrap()
            else {
                panic!("creative catalog")
            };

            let kept: Vec<_> = catalog
                .groups
                .iter()
                .map(|group| group.icon.as_ref().map_or(0, |icon| icon.network_id))
                .collect();
            assert_eq!(kept, icons);
            assert_eq!(catalog.item(1).unwrap().group, 0);
            assert_eq!(catalog.item(2).unwrap().group, 1);
        }
    }

    #[test]
    fn a_group_needs_a_name_and_an_icon_item_of_any_count() {
        let mut uncounted = group(Category::Construction, "itemGroup.name.wool", 1);
        uncounted.group_icon_item.stack_size = wire::U16LE(0);
        let packet = CreativeContent {
            groups: vec![
                uncounted,
                group(Category::Construction, "anon24", 0),
                group(Category::Construction, "", 1),
            ],
            entries: Vec::new(),
        };
        let Some(InventoryEvent::Creative(catalog)) = normalize_creative_content(packet).unwrap()
        else {
            panic!("creative catalog")
        };
        let anonymous: Vec<_> = catalog
            .groups
            .iter()
            .map(CreativeGroup::is_anonymous)
            .collect();
        assert_eq!(anonymous, [false, true, true]);
    }

    #[test]
    fn entry_counts_clamp_instead_of_dropping_the_item() {
        let entries = [0, 1, 64, 65, 0x8000]
            .into_iter()
            .zip(1..)
            .map(|(count, id)| {
                let mut entry = entry(id, 5);
                entry.item_instance.stack_size = wire::U16LE(count);
                entry
            })
            .collect();
        let packet = CreativeContent {
            groups: Vec::new(),
            entries,
        };
        let Some(InventoryEvent::Creative(catalog)) = normalize_creative_content(packet).unwrap()
        else {
            panic!("creative catalog")
        };
        let counts: Vec<_> = catalog.items.iter().map(|item| item.stack.count).collect();
        assert_eq!(counts, [1, 1, 64, 64, 1]);
        assert_eq!(catalog.skipped, 0);
    }
}

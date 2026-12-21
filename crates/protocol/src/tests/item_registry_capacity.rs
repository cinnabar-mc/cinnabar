use bedrock_protocol_1_26_70::enums::ItemVersion;
use bedrock_protocol_1_26_70::packets::ItemRegistry as ItemRegistryPacket;
use bedrock_protocol_1_26_70::types::ItemData;
use bedrock_protocol_1_26_70::wire::{self, NetworkNbt as Nbt};
use bytes::Bytes;
use protocol::{
    ItemActorEvent, ItemPacketError, WorldEvent, WorldPacketError, WorldWireError,
    into_world_event, vanilla_item_registry,
};
use sha2::{Digest, Sha256};

/// The canonical empty root compound; `NetworkNbt::default()` is a lone TAG_End instead.
fn empty_compound() -> Nbt {
    Nbt(Bytes::from_static(&[COMPOUND, 0, 0]))
}

const COMPOUND: u8 = 10;
const INT: u8 = 3;

fn write_var_u32(bytes: &mut Vec<u8>, mut value: u32) {
    loop {
        let mut next = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 {
            next |= 0x80;
        }
        bytes.push(next);
        if value == 0 {
            break;
        }
    }
}

fn write_name(bytes: &mut Vec<u8>, name: &str) {
    write_var_u32(bytes, name.len() as u32);
    bytes.extend_from_slice(name.as_bytes());
}

fn int_tag(name: &str, value: i32) -> Vec<u8> {
    let mut bytes = vec![INT];
    write_name(&mut bytes, name);
    write_var_u32(&mut bytes, ((value << 1) ^ (value >> 31)) as u32);
    bytes
}

fn byte_tag(name: &str, value: u8) -> Vec<u8> {
    let mut bytes = vec![1];
    write_name(&mut bytes, name);
    bytes.push(value);
    bytes
}

fn compound_tag(name: &str, entries: &[Vec<u8>]) -> Vec<u8> {
    let mut bytes = vec![COMPOUND];
    write_name(&mut bytes, name);
    for entry in entries {
        bytes.extend_from_slice(entry);
    }
    bytes.push(0);
    bytes
}

fn root_compound(entries: &[Vec<u8>]) -> Nbt {
    let mut bytes = vec![COMPOUND, 0];
    for entry in entries {
        bytes.extend_from_slice(entry);
    }
    bytes.push(0);
    Nbt(Bytes::from(bytes))
}

fn capacity_component(value: i32) -> Nbt {
    root_compound(&[compound_tag(
        "components",
        &[compound_tag(
            "item_properties",
            &[int_tag("max_stack_size", value)],
        )],
    )])
}

fn registry_entry(component_data: Nbt, component_based: bool, version: ItemVersion) -> ItemData {
    ItemData {
        item_name: "minecraft:test_item".into(),
        item_id: wire::I16LE(5),
        is_component_based: component_based,
        item_version: version,
        item_component_data: component_data,
    }
}

fn normalize(entry: ItemData) -> Result<protocol::ItemRegistryEntry, WorldPacketError> {
    let packet = ItemRegistryPacket {
        item_data: vec![entry],
    };
    let WorldEvent::ItemActor(ItemActorEvent::Registry(registry)) =
        into_world_event(protocol::Packet::new(packet), 0)?
            .expect("item registry must produce an event")
    else {
        panic!("expected item registry")
    };
    Ok(registry.entries[0].clone())
}

#[test]
fn negotiated_capacity_retains_exact_positive_int_values_and_original_digest() {
    for capacity in [1u8, 16, 64] {
        let component_data = capacity_component(i32::from(capacity));
        let original = component_data.0.clone();
        let entry = normalize(registry_entry(
            component_data,
            false,
            ItemVersion::DataDriven,
        ))
        .unwrap();

        assert_eq!(entry.negotiated_max_stack_size, Some(capacity));
        assert!(!entry.canonical_empty_component_data);
        let expected_digest: [u8; 32] = Sha256::digest(&original).into();
        assert_eq!(entry.component_digest, expected_digest);
    }
}

#[test]
fn component_data_larger_than_an_item_stack_extra_keeps_the_registry() {
    // A server sent one item with 426,071 bytes of component data; that must
    // not drop the registry and leave every custom item unresolved.
    let mut description = vec![8];
    write_name(&mut description, "description");
    let text = "x".repeat(4 * protocol::MAX_ITEM_EXTRA_BYTES);
    write_var_u32(&mut description, text.len() as u32);
    description.extend_from_slice(text.as_bytes());
    let component_data = root_compound(&[compound_tag(
        "components",
        &[
            description,
            compound_tag("item_properties", &[int_tag("max_stack_size", 16)]),
        ],
    )]);
    let original = component_data.0.clone();
    assert!(original.len() > protocol::MAX_ITEM_EXTRA_BYTES);

    let entry = normalize(registry_entry(
        component_data,
        true,
        ItemVersion::DataDriven,
    ))
    .unwrap();

    assert_eq!(entry.negotiated_max_stack_size, Some(16));
    let expected_digest: [u8; 32] = Sha256::digest(&original).into();
    assert_eq!(entry.component_digest, expected_digest);
}

#[test]
fn component_decoding_allocates_a_small_multiple_of_the_wire_size() {
    // Decoding must not cost tens of bytes per wire byte, however a server shapes
    // the data, now that component data has no size cap.
    let measure = |unused: Option<&Vec<u8>>| {
        let mut components = vec![compound_tag(
            "item_properties",
            &[int_tag("max_stack_size", 16)],
        )];
        components.extend(unused.cloned());
        let entry = registry_entry(
            root_compound(&[compound_tag("components", &components)]),
            true,
            ItemVersion::DataDriven,
        );
        let (entry, allocations) = test_alloc::measure(|| normalize(entry));
        (entry.unwrap(), allocations.bytes)
    };
    let (_, baseline) = measure(None);
    for (shape, field) in crate::nbt_tree::test_tree::amplifying_fields("test:unused", 1 << 20) {
        let (entry, bytes) = measure(Some(&field));
        assert!(entry.components.is_some(), "{shape}");
        let decoded = bytes.saturating_sub(baseline);
        assert!(
            decoded <= 3 * field.len(),
            "{shape}: {decoded} bytes allocated for {} wire bytes",
            field.len()
        );
    }
}

#[test]
fn creative_category_survives_registry_admission_with_its_typed_default() {
    for (property, expected) in [
        (int_tag("creative_category", 3), 3),
        (int_tag("creative_category", 257), 1),
        (byte_tag("creative_category", 3), 0),
    ] {
        let data = root_compound(&[compound_tag(
            "components",
            &[compound_tag("item_properties", &[property])],
        )]);
        let entry = normalize(registry_entry(data, true, ItemVersion::DataDriven)).unwrap();
        assert_eq!(entry.components.unwrap().creative_category, Some(expected));
    }
}

#[test]
fn repeated_registry_declaration_retains_its_populated_definition() {
    let builtin = "minecraft:netherite_boots";
    let mut named_empty = registry_entry(
        Nbt(compound_tag(builtin, &[]).into()),
        false,
        ItemVersion::None,
    );
    named_empty.item_name = builtin.into();
    let populated = capacity_component(16);
    let digest: [u8; 32] = Sha256::digest(&populated.0).into();
    for empty in [
        registry_entry(empty_compound(), true, ItemVersion::DataDriven),
        named_empty,
    ] {
        let populated = ItemData {
            item_component_data: populated.clone(),
            ..empty.clone()
        };
        for item_data in [
            vec![empty.clone(), populated.clone()],
            vec![populated, empty],
        ] {
            let packet = ItemRegistryPacket { item_data };
            let WorldEvent::ItemActor(ItemActorEvent::Registry(registry)) =
                into_world_event(protocol::Packet::new(packet), 0)
                    .unwrap()
                    .unwrap()
            else {
                panic!("expected item registry")
            };
            assert_eq!(registry.entries.len(), 1);
            assert_eq!(registry.entries[0].negotiated_max_stack_size, Some(16));
            assert_eq!(registry.entries[0].component_digest, digest);
            assert!(!registry.entries[0].canonical_empty_component_data);
        }
    }
}

#[test]
fn unnamed_empty_component_data_is_canonical() {
    let canonical =
        normalize(registry_entry(empty_compound(), false, ItemVersion::Legacy)).unwrap();
    assert!(canonical.canonical_empty_component_data);
    assert_eq!(canonical.negotiated_max_stack_size, None);

    let named_empty_root = normalize(registry_entry(
        Nbt(Bytes::from_static(&[COMPOUND, 1, b'x', 0])),
        false,
        ItemVersion::Legacy,
    ))
    .unwrap();
    assert!(!named_empty_root.canonical_empty_component_data);
    assert_eq!(named_empty_root.negotiated_max_stack_size, None);

    let builtins = vanilla_item_registry();
    assert!(!builtins.is_empty());
    assert!(
        builtins
            .iter()
            .all(|entry| entry.canonical_empty_component_data
                && entry.negotiated_max_stack_size.is_none())
    );
}

#[test]
fn named_empty_placeholder_requires_a_matching_unversioned_builtin() {
    let builtin = "minecraft:netherite_boots";
    let named_compound = |name, fields: &[Vec<u8>]| Nbt(compound_tag(name, fields).into());
    let mut placeholder = registry_entry(named_compound(builtin, &[]), false, ItemVersion::None);
    placeholder.item_name = builtin.into();
    let entry = normalize(placeholder.clone()).unwrap();
    let digest: [u8; 32] = Sha256::digest(&placeholder.item_component_data.0).into();
    assert!(entry.canonical_empty_component_data);
    assert_eq!(entry.component_digest, digest);
    assert!(entry.components.is_none());

    for item in [
        ItemData {
            item_component_data: named_compound("other", &[]),
            ..placeholder.clone()
        },
        ItemData {
            item_name: "test:custom".into(),
            item_component_data: named_compound("test:custom", &[]),
            ..placeholder.clone()
        },
        ItemData {
            is_component_based: true,
            ..placeholder.clone()
        },
        ItemData {
            item_version: ItemVersion::Legacy,
            ..placeholder.clone()
        },
        ItemData {
            item_version: ItemVersion::DataDriven,
            ..placeholder.clone()
        },
        ItemData {
            item_version: ItemVersion::Unknown(9),
            ..placeholder.clone()
        },
        ItemData {
            item_component_data: named_compound(builtin, &[int_tag("unrelated", 1)]),
            ..placeholder
        },
    ] {
        let entry = normalize(item).unwrap();
        assert!(!entry.canonical_empty_component_data, "{entry:?}");
    }
}

#[test]
fn only_the_exact_component_property_path_supplies_capacity() {
    let shadow = compound_tag(
        "unrelated",
        &[compound_tag(
            "components",
            &[compound_tag(
                "item_properties",
                &[int_tag("max_stack_size", 16)],
            )],
        )],
    );
    let valid = compound_tag(
        "components",
        &[compound_tag(
            "item_properties",
            &[int_tag("max_stack_size", 64), int_tag("unrelated_value", 3)],
        )],
    );
    let entry = normalize(registry_entry(
        root_compound(&[shadow, valid]),
        true,
        ItemVersion::DataDriven,
    ))
    .unwrap();
    assert_eq!(entry.negotiated_max_stack_size, Some(64));
}

#[test]
fn ambiguous_or_invalid_capacity_evidence_is_ignored_without_rejecting_registry() {
    let duplicate_ancestor = root_compound(&[
        compound_tag(
            "components",
            &[compound_tag(
                "item_properties",
                &[int_tag("max_stack_size", 64)],
            )],
        ),
        compound_tag("components", &[]),
    ]);
    let wrong_tag = root_compound(&[compound_tag(
        "components",
        &[compound_tag(
            "item_properties",
            &[byte_tag("max_stack_size", 64)],
        )],
    )]);
    let wrong_components_tag = root_compound(&[int_tag("components", 64)]);
    let wrong_properties_tag = root_compound(&[compound_tag(
        "components",
        &[int_tag("item_properties", 64)],
    )]);
    let duplicate_value = root_compound(&[compound_tag(
        "components",
        &[compound_tag(
            "item_properties",
            &[int_tag("max_stack_size", 64), int_tag("max_stack_size", 16)],
        )],
    )]);

    for component_data in [
        duplicate_ancestor,
        duplicate_value,
        wrong_tag,
        wrong_components_tag,
        wrong_properties_tag,
        capacity_component(0),
        capacity_component(-1),
        capacity_component(256),
    ] {
        let entry = normalize(registry_entry(
            component_data,
            true,
            ItemVersion::DataDriven,
        ))
        .unwrap();
        assert_eq!(entry.negotiated_max_stack_size, None);
    }
}

#[test]
fn unknown_version_and_excessive_walk_depth_do_not_supply_capacity() {
    let unknown = normalize(registry_entry(
        capacity_component(64),
        true,
        ItemVersion::Unknown(99),
    ))
    .unwrap();
    assert_eq!(unknown.negotiated_max_stack_size, None);

    let mut nested = int_tag("leaf", 1);
    for _ in 0..20 {
        nested = compound_tag("nested", &[nested]);
    }
    let deep = normalize(registry_entry(
        root_compound(&[
            compound_tag(
                "components",
                &[compound_tag(
                    "item_properties",
                    &[int_tag("max_stack_size", 64)],
                )],
            ),
            nested,
        ]),
        true,
        ItemVersion::DataDriven,
    ))
    .unwrap();
    assert_eq!(deep.negotiated_max_stack_size, None);
}

#[test]
fn malformed_registry_nbt_remains_a_wire_error() {
    let truncated = Nbt(Bytes::from_static(&[
        COMPOUND, 0, COMPOUND, 10, b'c', b'o', b'm', b'p', b'o', b'n', b'e', b'n', b't', b's',
    ]));
    let error = normalize(registry_entry(truncated, true, ItemVersion::DataDriven)).unwrap_err();
    assert!(matches!(
        error,
        WorldPacketError::Wire(WorldWireError::Item(ItemPacketError::InvalidItemNbt))
    ));
}

#[test]
fn a_repeated_network_id_goes_to_the_later_item_without_dropping_the_registry() {
    let entry = |name: &str, id: i16, data: Nbt, component_based: bool| ItemData {
        item_name: name.into(),
        item_id: wire::I16LE(id),
        is_component_based: component_based,
        item_version: ItemVersion::DataDriven,
        item_component_data: data,
    };
    // A proxy that has no ID for newer vanilla items sends them all as ID 0,
    // alongside the custom items the session depends on.
    let packet = ItemRegistryPacket {
        item_data: vec![
            entry("test:blaster", 300, empty_compound(), true),
            entry("minecraft:bundle", 0, capacity_component(1), true),
            entry("minecraft:red_wool_slab", 0, empty_compound(), false),
            entry("test:blaster", 300, capacity_component(16), true),
            entry("minecraft:stick", 5, capacity_component(64), true),
            entry("minecraft:stone", 5, empty_compound(), false),
        ],
    };
    let WorldEvent::ItemActor(ItemActorEvent::Registry(registry)) =
        into_world_event(protocol::Packet::new(packet), 0)
            .unwrap()
            .unwrap()
    else {
        panic!("expected item registry")
    };
    let by_id = |id: i32| {
        let matches = registry
            .entries
            .iter()
            .filter(|entry| entry.network_id == id)
            .collect::<Vec<_>>();
        assert_eq!(matches.len(), 1, "network ID {id} must name one item");
        matches[0]
    };
    assert_eq!(registry.entries.len(), 3);
    assert_eq!(by_id(300).identifier.as_ref(), "test:blaster");
    assert_eq!(by_id(300).negotiated_max_stack_size, Some(16));
    assert_eq!(by_id(0).identifier.as_ref(), "minecraft:red_wool_slab");
    assert_eq!(by_id(5).identifier.as_ref(), "minecraft:stone");
}

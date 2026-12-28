use super::*;

/// Some servers fill empty slots with an air item of no count and an unset stack id.
#[test]
fn a_slot_without_a_count_is_empty_and_keeps_the_rest_of_the_content() {
    let item = |id: i16, count: u16, stack_id: i32| ItemStackDescriptor {
        id: wire::I16LE(id),
        stack_size: wire::U16LE(count),
        aux_value: wire::VarUInt(0),
        net_id_variant: Some(wire::ZigZag32(stack_id)),
        block_runtime_id: wire::VarUInt(3_690_217_760),
        user_data_buffer: vec![0; 10].into(),
    };
    let event = normalize_content(InventoryContent {
        container_id: wire::VarUInt(0),
        slots: vec![item(38, 2, 13), item(-158, 0, 0), item(107, 64, 14)],
        full_container_name: Default::default(),
        storage_item: item(-158, 0, 0),
    })
    .unwrap();
    let InventoryEvent::Content(content) = event else {
        panic!("expected content event")
    };
    let counts: Vec<_> = content.slots.iter().map(|stack| stack.count).collect();
    assert_eq!(counts, [2, 0, 64]);
    assert_eq!(content.slots[1], NetworkItemStack::empty());
    assert_eq!(content.storage_item, NetworkItemStack::empty());
}

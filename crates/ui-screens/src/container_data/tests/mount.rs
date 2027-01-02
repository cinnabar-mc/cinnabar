use super::*;

#[test]
fn mount_grid_keeps_partial_columns_and_two_rule_storage_beyond_fifteen() {
    use crate::container_kinds::{Cell, mount_kind};

    let rules = HorseEquipment::Two;
    let kind = WindowKind::Horse(rules);
    let mut source = super::banner_tests::loom_fixture();
    let container = protocol::ContainerIdentity::window(8);
    let ledger = source.player.inventory.ledger_mut();
    ledger.apply(&protocol::InventoryEvent::Equip {
        container,
        actor_unique_id: 42,
        equipment: rules,
    });
    ledger.apply(&protocol::InventoryEvent::Content(
        protocol::InventoryContentEvent {
            container,
            slots: vec![protocol::NetworkItemStack::empty(); 22].into(),
            storage_item: protocol::NetworkItemStack::empty(),
        },
    ));
    let layout = mount_kind(source.screen.mount_equipment, rules);
    let capacity = layout.collections[0].1.len();
    for (declared, shown, columns) in [(1, 1, 1), (10, 10, 4), (18, 18, 6), (25, 20, 7)] {
        source.screen.mount_chest = Some(declared);
        let mut data = DataSource::new();
        station_globals(&source, &mut data, kind);
        assert_eq!(
            data.global_value("#inv_grid_dimensions"),
            Some(&Scalar::Json(serde_json::json!([columns, 3]))),
        );
        assert_eq!(
            collection_len(&source.player, Some(declared), "container_items", capacity),
            shown,
        );
        assert_eq!(
            layout.cell("container_items", shown - 1),
            Some(Cell::Storage((shown + 1) as u16)),
        );
    }
}

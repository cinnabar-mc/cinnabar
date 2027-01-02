use super::*;

#[test]
fn mount_partial_grid_column_has_no_padded_click_targets() {
    let mut source = source();
    let container = ContainerIdentity::window(4);
    let equipment = protocol::HorseEquipment::Two;
    let ledger = source.player.inventory.ledger_mut();
    ledger.apply(&InventoryEvent::Equip {
        container,
        actor_unique_id: 42,
        equipment,
    });
    ledger.apply(&InventoryEvent::Content(protocol::InventoryContentEvent {
        container,
        slots: vec![NetworkItemStack::empty(); 22].into(),
        storage_item: NetworkItemStack::empty(),
    }));

    let mut screen = ContainerScreen::default();
    let mut paint = painter();
    let inputs = Inputs::default();
    let layout = ScreenLayout::Station(crate::container_kinds::mount_kind(
        source.screen.mount_equipment,
        equipment,
    ));
    // Both sizes round to the same grid dimensions. A retained bind must still grow
    // or shrink the number of actual hit targets with the collection.
    for shown in [10, 11, 10] {
        source.screen.mount_chest = Some(shown);
        let (_, frame) = paint(&mut screen, &source, &inputs.items(), inputs.input(layout));
        let mut cells: Vec<_> = layout
            .cell_boxes(&frame)
            .filter(|(collection, ..)| *collection == "container_items")
            .map(|(_, index, _, [x, y])| (index, layout.hit(&frame, [x as f32, y as f32])))
            .collect();
        cells.sort_unstable_by_key(|(index, _)| *index);
        let expected: Vec<_> = (0..usize::from(shown))
            .map(|index| (index, Some(InventoryCellHit::Storage(index as u16 + 2))))
            .collect();
        assert_eq!(cells, expected);
    }
}

use super::*;

#[test]
fn mount_open_waits_for_a_prior_actor_and_holds_following_inventory() {
    let mut stream = stream();
    stream.commit_barrier(2).unwrap();
    stream.submit(3, movement()).unwrap();
    assert_eq!(stream.inventory_committed_through(), Some(0));

    let container = protocol::ContainerIdentity::window(4);
    let open = event(
        4,
        WorldEvent::Inventory(protocol::InventoryEvent::Equip {
            container,
            actor_unique_id: 9,
            equipment: protocol::HorseEquipment::None,
        }),
    );
    let contents = event(
        5,
        WorldEvent::Inventory(protocol::InventoryEvent::Content(
            protocol::InventoryContentEvent {
                container,
                slots: Vec::new().into(),
                storage_item: protocol::NetworkItemStack::empty(),
            },
        )),
    );
    let (sender, mut receiver) = tokio::sync::mpsc::channel(2);
    sender.try_send(open.clone()).unwrap();
    sender.try_send(contents.clone()).unwrap();
    let now = Instant::now();
    let mut drain = WorldIngressDrain::new(now + WORLD_INGRESS_DRAIN_BUDGET);
    let mut pending = VecDeque::new();

    assert_eq!(
        drain
            .next(&mut receiver, &mut pending, Some(&mut stream), || now)
            .unwrap(),
        None,
    );
    assert_eq!(
        drain
            .next(&mut receiver, &mut pending, Some(&mut stream), || now)
            .unwrap(),
        None,
    );
    assert_eq!(receiver.len(), 1);
    stream.submit(1, movement()).unwrap();
    assert_eq!(stream.inventory_committed_through(), Some(3));
    assert_eq!(
        drain
            .next(&mut receiver, &mut pending, Some(&mut stream), || now)
            .unwrap(),
        Some(open),
    );
    stream.commit(4).unwrap();
    assert_eq!(
        drain
            .next(&mut receiver, &mut pending, Some(&mut stream), || now)
            .unwrap(),
        Some(contents),
    );
}

use super::*;
use protocol::{ActorHandedness, ArmorEquipmentEvent, EquipmentEvent, NetworkItemStack};

const UNKNOWN: i32 = 30_000;

/// Makes a stack whose registry entry has not arrived yet.
fn unknown() -> NetworkItemStack {
    NetworkItemStack {
        network_id: UNKNOWN,
        count: 1,
        ..NetworkItemStack::empty()
    }
}

/// Starts a lifetime with an unresolved main hand.
fn holding(runtime: u64, unique: i64) -> ActorEvent {
    let ActorEvent::Spawn(mut actor) = spawn(runtime, unique) else {
        unreachable!()
    };
    actor.held_item = unknown();
    ActorEvent::Spawn(actor)
}

/// Builds an unresolved helmet with all other armor slots empty.
fn armor(runtime: u64) -> ArmorEquipmentEvent {
    ArmorEquipmentEvent {
        actor_runtime_id: runtime,
        helmet: unknown(),
        chestplate: Default::default(),
        leggings: Default::default(),
        boots: Default::default(),
        body: Default::default(),
    }
}

#[test]
fn a_spawn_retires_both_conflicting_lifetimes_and_keeps_unrelated_items() {
    let mut store = ActorStore::new(1, 0);
    assert!(store.item_identifier(UNKNOWN).is_none());
    for id in 1..=3 {
        let seq = 4 * id;
        assert_eq!(
            store.apply(1, seq - 3, holding(id, id as i64 * 10)),
            ActorApplyResult::Inserted
        );
        let off_hand = EquipmentEvent {
            actor_runtime_id: id,
            stack: unknown(),
            inventory_slot: -1,
            selected_slot: 0,
            window_id: 0,
            handedness: Some(ActorHandedness::Left),
        };
        store.apply_equipment(1, seq - 2, off_hand.clone());
        assert_eq!(
            store.apply_equipment(1, seq - 1, off_hand),
            ActorApplyResult::Updated
        );
        assert_eq!(
            store.apply_armor(1, seq, &armor(id)),
            ActorApplyResult::Updated
        );
    }
    let [first, second, third] = [1, 2, 3].map(|id| store.lifetime(id).unwrap());
    assert_eq!(store.pending_item_resolution_count(), 6);
    assert_eq!(store.apply(1, 13, spawn(1, 20)), ActorApplyResult::Replaced);
    for old in [first, second] {
        assert!(store.items.get(old).is_none());
        assert!(store.armor(old.runtime_id).is_none());
    }
    assert_eq!(store.pending_item_resolution_count(), 2);
    assert!(store.equipment(1).unwrap().item.identity.is_empty());
    assert!(store.equipment_in_hand(1, ActorHandedness::Left).is_none());
    assert_eq!(store.armor(3).unwrap().actor, third);

    let entry = protocol::vanilla_item_registry()
        .iter()
        .find(|entry| entry.identifier.as_ref() == "minecraft:stone")
        .unwrap()
        .clone();
    assert!(store.seed_item_registry(protocol::ItemRegistryEvent {
        entries: Arc::from([protocol::ItemRegistryEntry {
            network_id: UNKNOWN,
            ..entry
        }]),
    }));
    assert_eq!(store.pending_item_resolution_count(), 0);
    for hand in [ActorHandedness::Left, ActorHandedness::Right] {
        let equipment = store.equipment_in_hand(3, hand).unwrap();
        assert_eq!(equipment.actor, third);
        assert_eq!(
            equipment.item.identifier.as_deref(),
            Some("minecraft:stone")
        );
    }
}

#[test]
fn removal_and_resets_drop_remote_items_but_only_session_end_clears_local_armor() {
    let mut store = ActorStore::new(1, 0);
    store.exclude_remote_state_for(7);
    assert_eq!(
        store.apply_armor(1, 1, &armor(7)),
        ActorApplyResult::Updated
    );
    store.apply(1, 2, holding(7, 70));
    assert!(store.equipment(7).is_none());
    store.apply(1, 3, holding(1, 10));
    store.apply_armor(1, 4, &armor(1));
    let old = store.lifetime(1).unwrap();
    assert_eq!(store.pending_item_resolution_count(), 1);
    assert_eq!(
        store.apply(
            1,
            5,
            ActorEvent::Remove(ActorRemoveEvent {
                dimension: 0,
                unique_id: 10
            })
        ),
        ActorApplyResult::Removed
    );
    assert!(store.items.get(old).is_none());
    assert!(store.armor(1).is_none());
    assert_eq!(store.pending_item_resolution_count(), 0);
    assert_eq!(
        store.apply(1, 6, holding(1, 10)),
        ActorApplyResult::Inserted
    );
    let next = store.lifetime(1).unwrap();
    assert_ne!(old, next);
    assert_eq!(store.pending_item_resolution_count(), 1);
    assert_eq!(store.reset_dimension(1, 7, 1), ActorApplyResult::Reset);
    assert!(store.items.get(next).is_none());
    assert_eq!(store.pending_item_resolution_count(), 0);
    assert!(store.armor(7).is_some());
    store.begin_session(2, 0);
    assert!(store.armor(7).is_none());
}

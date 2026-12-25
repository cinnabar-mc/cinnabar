use super::*;

fn lifetime(runtime_id: u64, spawn_revision: u64) -> ActorLifetimeId {
    ActorLifetimeId {
        session_id: 1,
        dimension: 0,
        runtime_id,
        spawn_revision,
    }
}

fn stack(network_id: i32, extra: &[u8]) -> NetworkItemStack {
    NetworkItemStack {
        network_id,
        metadata: 0,
        stack_network_id: -1,
        count: 1,
        nbt_digest: Sha256::digest(extra).into(),
        block_runtime_id: 0,
        extra_data: Arc::from(extra),
    }
}

fn dyed_extra() -> Vec<u8> {
    let mut encoded = vec![0xff, 0xff, 0x01, 0x0a, 0x00, 0x00, 0x03];
    encoded.extend_from_slice(&11u16.to_le_bytes());
    encoded.extend_from_slice(b"customColor");
    encoded.extend_from_slice(&0x0033_66ccu32.to_le_bytes());
    encoded.push(0x00);
    encoded
}

fn event(runtime_id: u64, helmet: NetworkItemStack) -> ArmorEquipmentEvent {
    ArmorEquipmentEvent {
        actor_runtime_id: runtime_id,
        helmet,
        chestplate: NetworkItemStack::empty(),
        leggings: NetworkItemStack::empty(),
        boots: NetworkItemStack::empty(),
        body: NetworkItemStack::empty(),
    }
}

#[test]
fn armor_keeps_dye_and_drops_with_the_actor_unless_persistent() {
    let mut store = ItemStateStore::diagnostic();
    let extra = dyed_extra();
    assert!(store.apply_armor(lifetime(7, 1), 1, &event(7, stack(1, &extra))));
    assert!(store.apply_armor(lifetime(8, 1), 2, &event(8, stack(1, &extra))));
    assert_eq!(store.armor(7).unwrap().helmet.dye_rgb, Some(0x0033_66cc));
    assert!(store.armor(7).unwrap().chestplate.item.identity.is_empty());

    store.set_persistent_armor_runtime(8);
    store.remove(lifetime(7, 1));
    store.remove(lifetime(8, 1));
    assert!(store.armor(7).is_none());
    assert!(store.armor(8).is_some());
    store.clear_actor_state();
    assert!(store.armor(8).is_some());
}

#[test]
fn canonical_stack_keeps_the_charged_crossbow_projectile() {
    let mut extra = vec![0xff, 0xff, 0x01, 0x0a, 0x00, 0x00, 0x0a];
    extra.extend_from_slice(&11u16.to_le_bytes());
    extra.extend_from_slice(b"chargedItem");
    extra.push(0x08);
    extra.extend_from_slice(&4u16.to_le_bytes());
    extra.extend_from_slice(b"Name");
    extra.extend_from_slice(&15u16.to_le_bytes());
    extra.extend_from_slice(b"minecraft:arrow");
    extra.extend_from_slice(&[0x00, 0x00]);
    let store = ItemStateStore::diagnostic();
    let charged = store.canonicalize(&stack(1, &extra)).unwrap();
    assert_eq!(
        charged.charged_projectile.as_deref(),
        Some("minecraft:arrow")
    );
    let plain = store.canonicalize(&stack(1, &dyed_extra())).unwrap();
    assert_eq!(plain.charged_projectile, None);
}

#[test]
fn canonical_armor_retains_enchantment_glint() {
    let mut extra = vec![0xff, 0xff, 0x01, 0x0a, 0x00, 0x00, 0x09];
    extra.extend_from_slice(&4u16.to_le_bytes());
    extra.extend_from_slice(b"ench");
    extra.extend_from_slice(&[0x0a, 0, 0, 0, 0, 0]);
    let store = ItemStateStore::diagnostic();
    assert!(store.canonicalize(&stack(1, &extra)).unwrap().enchanted);
    assert!(
        !store
            .canonicalize(&stack(1, &dyed_extra()))
            .unwrap()
            .enchanted
    );
}

#[test]
fn canonical_armor_retains_trim_through_registry_replacement() {
    let expected = render_api::ItemTrim {
        material: "gold".into(),
        pattern: "sentry".into(),
    };
    let extra = protocol::apply_item_trim(&[], &expected).unwrap();
    let mut store = ItemStateStore::diagnostic();
    let actor = lifetime(7, 1);
    store.insert_spawn(actor, 1, stack(1, &extra));
    assert!(store.apply_armor(actor, 2, &event(7, stack(1, &extra))));
    assert!(store.apply_registry(ItemRegistryEvent {
        entries: Arc::from([])
    }));
    assert_eq!(
        store.get(actor).unwrap().item.trim.as_ref(),
        Some(&expected)
    );
    assert_eq!(
        store.armor(7).unwrap().helmet.item.trim.as_ref(),
        Some(&expected)
    );
}

#[test]
fn registry_refresh_preserves_held_and_worn_stack_metadata() {
    let mut extra = vec![0xff, 0xff, 0x01, 0x0a, 0x00, 0x00, 0x09];
    extra.extend_from_slice(&4u16.to_le_bytes());
    extra.extend_from_slice(b"ench");
    extra.extend_from_slice(&[0x0a, 0, 0, 0, 0, 0x03]);
    extra.extend_from_slice(&6u16.to_le_bytes());
    extra.extend_from_slice(b"Damage");
    extra.extend_from_slice(&7u32.to_le_bytes());
    extra.push(3);
    extra.extend_from_slice(&4u16.to_le_bytes());
    extra.extend_from_slice(b"Base");
    extra.extend_from_slice(&15i32.to_le_bytes());
    extra.push(0);
    let shield = protocol::vanilla_item_registry()
        .iter()
        .find(|item| item.identifier.as_ref() == assets::gui_item::SHIELD_IDENTIFIER)
        .unwrap()
        .network_id;
    let actor = lifetime(7, 1);
    let mut store = ItemStateStore::diagnostic();
    store.insert_spawn(actor, 1, stack(shield, &extra));
    assert!(store.apply_armor(actor, 2, &event(7, stack(shield, &extra))));
    let pattern = store
        .get(actor)
        .unwrap()
        .item
        .shield_pattern
        .clone()
        .unwrap();
    assert!(store.apply_registry(ItemRegistryEvent {
        entries: Arc::from([])
    }));
    for item in [
        &store.get(actor).unwrap().item,
        &store.armor(7).unwrap().helmet.item,
    ] {
        assert_eq!(item.damage, Some(7));
        assert_eq!(item.shield_pattern.as_deref(), Some(pattern.as_ref()));
        assert!(
            item.enchanted,
            "registry resolution must retain the stack's enchantments"
        );
    }
}

#[test]
fn registry_retains_every_numeric_alias_for_a_shared_item_identifier() {
    let entries = [101, 102, 103].map(|network_id| protocol::ItemRegistryEntry {
        identifier: Arc::from("example:menu_icon"),
        network_id,
        component_based: true,
        version: protocol::ItemRegistryVersion::DataDriven,
        components: None,
        component_digest: [0; 32],
        negotiated_max_stack_size: Some(64),
        canonical_empty_component_data: true,
        item_tags: Arc::from([]),
    });
    let mut store = ItemStateStore::diagnostic();
    assert!(store.apply_registry(ItemRegistryEvent {
        entries: Arc::from(entries)
    }));
    for network_id in [101, 102, 103] {
        let item = store.canonicalize(&stack(network_id, &[])).unwrap();
        assert_eq!(item.identifier.as_deref(), Some("example:menu_icon"));
    }
}

#[test]
fn armor_with_a_wrong_nbt_digest_is_rejected_whole() {
    let mut store = ItemStateStore::diagnostic();
    let mut bad = stack(1, &dyed_extra());
    bad.nbt_digest = [9; 32];
    assert!(!store.apply_armor(lifetime(7, 1), 1, &event(7, bad)));
    assert!(store.armor(7).is_none());
}

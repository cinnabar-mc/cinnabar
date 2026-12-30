//! Off-hand slot and player preview updates.

use super::*;

#[test]
fn offhand_preview_and_mod_visibility_remain_live() {
    let mut fixture = Fixture::default();
    let mut cache = SemanticHud::default();
    fixture.check(&mut cache);
    let event = protocol::InventoryEvent::Content(protocol::InventoryContentEvent {
        container: protocol::ContainerIdentity::window(protocol::OFFHAND_WINDOW_ID),
        slots: vec![stack(2)].into(),
        storage_item: protocol::NetworkItemStack::empty(),
    });
    fixture
        .runtime
        .enqueue_inventory_event(&mut fixture.player, 1, 1, event)
        .unwrap();
    fixture.runtime.drain_pending_inventory(&mut fixture.player);
    fixture.frame.offhand_icon = Some(IconRef {
        color_mask: None,
        page: 5,
        uv: [0, 0, 16, 16],
        glint: false,
    });
    assert!(fixture.check(&mut cache).hotbar);
    fixture.frame.paper_doll_visible = true;
    assert!(fixture.check(&mut cache).status);
    fixture.frame.player_preview = Some(IconRef {
        color_mask: None,
        page: 6,
        uv: [0, 0, 16, 16],
        glint: false,
    });
    assert_eq!(fixture.check(&mut cache), HudChanges::default());
    fixture.settings.set(SettingId::HidePaperdoll.index(), 1);
    assert!(fixture.check(&mut cache).status);
    assert!(!cache.model.paper_doll);
    fixture
        .runtime
        .session
        .gameplay_hud
        .apply_effect(protocol::ActorEffectEvent {
            dimension: 0,
            actor_runtime_id: 1,
            action: protocol::ActorEffectAction::Add,
            effect_id: 10,
            amplifier: 0,
            particles: true,
            ambient: false,
            duration_ticks: -1,
            tick: 0,
        });
    assert!(fixture.check(&mut cache).status);
    fixture.runtime.observe_presentation_tick(10, 0);
    fixture
        .runtime
        .session
        .gameplay_hud
        .apply_effect(protocol::ActorEffectEvent {
            dimension: 0,
            actor_runtime_id: 1,
            action: protocol::ActorEffectAction::Update,
            effect_id: 10,
            amplifier: 0,
            particles: true,
            ambient: false,
            duration_ticks: 2,
            tick: 10,
        });
    fixture.now = 100;
    assert!(fixture.check(&mut cache).status);
    assert!(!cache.model.effects_visible);
    fixture.now = 0;
    assert!(fixture.check(&mut cache).status);
    fixture.hide_effects = true;
    assert!(fixture.check(&mut cache).status);
    assert!(!cache.model.effects_visible);
}

/// Vanilla ignores the local player's own offhand MobEquipment. An echo carrying an empty or
/// older stack must not blank or replace the offhand frame while the inventory holds the item.
#[test]
fn stale_local_offhand_echo_keeps_the_inventory_offhand() {
    let mut fixture = Fixture::default();
    let mut cache = SemanticHud::default();
    let event = protocol::InventoryEvent::Content(protocol::InventoryContentEvent {
        container: protocol::ContainerIdentity::window(protocol::OFFHAND_WINDOW_ID),
        slots: vec![stack(1)].into(),
        storage_item: protocol::NetworkItemStack::empty(),
    });
    fixture
        .runtime
        .enqueue_inventory_event(&mut fixture.player, 1, 1, event)
        .unwrap();
    fixture.runtime.drain_pending_inventory(&mut fixture.player);
    fixture.frame.offhand_icon = Some(IconRef {
        color_mask: None,
        page: 5,
        uv: [0, 0, 16, 16],
        glint: false,
    });
    fixture.check(&mut cache);
    assert_eq!(cache.model.offhand.as_ref().map(|slot| slot.count), Some(1));
    for (sequence, echoed) in [(2, protocol::NetworkItemStack::empty()), (3, stack(3))] {
        fixture.runtime.retain_local_selected_equipment(
            &mut fixture.player,
            sequence,
            protocol::EquipmentEvent {
                actor_runtime_id: 1,
                stack: echoed,
                inventory_slot: 0,
                selected_slot: 0,
                window_id: protocol::OFFHAND_WINDOW_ID as u8,
                handedness: Some(protocol::ActorHandedness::Left),
            },
        );
        fixture.check(&mut cache);
        assert_eq!(cache.model.offhand.as_ref().map(|slot| slot.count), Some(1));
    }
}

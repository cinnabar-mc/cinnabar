//! Uses the server runs: a held button repeats their click-air with nothing predicted.

use super::*;

/// Classifies an item as a session whose registry declares it with `components`.
pub(super) fn registered_air_use(
    network_id: i32,
    identifier: &str,
    components: protocol::ItemComponents,
) -> Option<AirUse> {
    let mut world = client_world::WorldAuthority::new(
        protocol::WorldBootstrap {
            dimension: 0,
            local_player_runtime_id: 1,
            local_player_unique_id: 1,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: protocol::air_network_id(false),
            block_network_ids_are_hashes: false,
        },
        Arc::new(assets::RuntimeAssets::diagnostic()),
        None,
        [0.0; 3],
        None,
    );
    assert!(world.seed_item_registry(protocol::ItemRegistryEvent {
        entries: Arc::from([protocol::ItemRegistryEntry {
            components: Some(Arc::new(components)),
            identifier: identifier.into(),
            network_id,
            component_based: true,
            version: protocol::ItemRegistryVersion::DataDriven,
            component_digest: [0; 32],
            negotiated_max_stack_size: None,
            canonical_empty_component_data: false,
            item_tags: Arc::from([]),
        }]),
    }));
    let stack = NetworkItemStack {
        network_id,
        count: 1,
        ..NetworkItemStack::empty()
    };
    crate::item_use::selection::air_use_for_stack(&stack, &world, None)
}

/// Asserts that holding Use sends an unpredicted click-air on the press and on every re-arm,
/// even while the item's declared cooldown runs.
fn assert_repeats_while_held(identifier: &str, components: protocol::ItemComponents) {
    const ITEM: i32 = 15_000;
    let cooldown_ticks = components.use_cooldown.as_ref().map(|clock| clock.ticks);
    let air_use = registered_air_use(ITEM, identifier, components);
    let Some(AirUse::ServerRepeat {
        cooldown,
        shooter: None,
    }) = air_use
    else {
        panic!("{identifier} resolved to {air_use:?}");
    };
    assert_eq!(cooldown.map(|clock| clock.ticks), cooldown_ticks);
    assert_eq!(air_use.and_then(AirUse::cooldown), cooldown);
    let item = |tick, held| UseFrame {
        air_use,
        ..item_frame(tick, held, selection(0, ITEM), identifier)
    };
    let mut runtime = ItemUseRuntime::default();
    if let Some(cooldown) = cooldown {
        runtime.start_cooldown(cooldown, 100);
    }
    runtime.observe_press(true);
    // The 200 ms re-arm lets a held use through on every fifth tick.
    for tick in 100..=110 {
        let outcome = runtime.step(&item(tick, true));
        let expected: &[&str] = if tick % 5 == 0 { &["use"] } else { &[] };
        assert_eq!(kinds(&outcome), expected, "tick {tick}");
        assert!(!outcome.started && outcome.swung.is_none(), "tick {tick}");
    }
    assert!(runtime.take_inventory_change().is_none());
    assert!(runtime.step(&item(115, false)).packets.is_empty());
}

#[test]
fn a_held_throwable_repeats_click_air() {
    let throwable = protocol::ItemComponents {
        throwable: true,
        ..Default::default()
    };
    assert_repeats_while_held("fixture:grenade", throwable);
}

/// The server empties one stack per click-air, so a bundle that stops repeating stops emptying.
#[test]
fn a_held_bundle_repeats_click_air() {
    let bundle = protocol::ItemComponents {
        storage_container: true,
        ..Default::default()
    };
    assert_repeats_while_held("minecraft:bundle", bundle);
}

#[test]
fn a_held_goat_horn_repeats_click_air() {
    assert_repeats_while_held(assets::facts::GOAT_HORN_IDENTIFIER, Default::default());
}

/// A running cooldown blocks only local predictions, so a held use must keep reaching the server.
#[test]
fn a_held_server_repeat_on_cooldown_still_sends_click_air() {
    let throwable = protocol::ItemComponents {
        throwable: true,
        use_cooldown: Some(protocol::ItemUseCooldown {
            category: "fixture:shared".into(),
            ticks: 40,
        }),
        ..Default::default()
    };
    assert_repeats_while_held(assets::facts::ARROW_IDENTIFIER, throwable);
}

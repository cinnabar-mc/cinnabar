//! Item and block uses whose result this client predicts through the shared plan.

use super::*;
use protocol::{
    ItemComponents, ItemRegistryEntry, ItemRegistryEvent, ItemRegistryVersion, ItemSeed,
    test_support::transactions::ItemUseObservation,
};
use std::sync::Arc;

/// The item id each test holds, and the one its use can leave behind.
const HELD: i32 = 1;
const LEFT: i32 = 2;

fn entry(
    network_id: i32,
    identifier: &str,
    components: Option<ItemComponents>,
) -> ItemRegistryEntry {
    ItemRegistryEntry {
        identifier: identifier.into(),
        network_id,
        component_based: components.is_some(),
        version: if components.is_some() {
            ItemRegistryVersion::DataDriven
        } else {
            ItemRegistryVersion::Legacy
        },
        canonical_empty_component_data: components.is_none(),
        components: components.map(Arc::new),
        component_digest: [0; 32],
        negotiated_max_stack_size: None,
        item_tags: [].into(),
    }
}

/// A rig holding `count` of item [`HELD`], with `entries` as the session's item registry.
fn rig(count: u16, entries: Vec<ItemRegistryEntry>) -> Result<Rig> {
    let mut rig = Rig::new(holding(count))?;
    let registry = ItemRegistryEvent {
        entries: entries.into(),
    };
    let ledger = rig.terrain.items.player.inventory.ledger_mut();
    ledger.apply_registry(&registry);
    rig.terrain.replace_items(registry);
    Ok(rig)
}

impl Rig {
    /// The identifier of the block drawn at `position`.
    fn block(&self, position: [i32; 3]) -> Option<&str> {
        self.physics.block_identifier(
            self.terrain.authority.network_id_mode(),
            self.block_id(position)?,
        )
    }

    fn block_id(&self, position: [i32; 3]) -> Option<u32> {
        let world = &self.terrain.authority;
        sim::PaletteWorld::new(
            world.terrain(),
            self.physics.registry(world.network_id_mode()),
            world.current_dimension(),
            Default::default(),
        )
        .primary_runtime_id(position)
        .ok()
    }

    /// Presses Use looking `pitch` degrees down and returns the one block click it sends, with
    /// the id of the item it leaves in the hand. Only a failed click is followed by an air use.
    fn click(&mut self, pitch: f32) -> Result<(ItemUseObservation, Option<i32>)> {
        self.face(pitch, 0.)?;
        self.press("key.use")?;
        let sent = self.step(1)?;
        let mut clicks: Vec<_> = sent
            .iter()
            .filter_map(observe_transaction)
            .filter(|transaction| transaction.item_use().is_some())
            .collect();
        let actions: Vec<_> = clicks
            .iter()
            .filter_map(|transaction| transaction.item_use())
            .map(|used| (used.action, used.predicted_success))
            .collect();
        let expected: &[_] = match actions.first() {
            Some((_, true)) => &[(ItemUseAction::ClickBlock, true)],
            _ => &[
                (ItemUseAction::ClickBlock, false),
                (ItemUseAction::ClickAir, false),
            ],
        };
        assert_eq!(actions, expected, "{sent:?}");
        let click = clicks.remove(0);
        let left = click
            .actions
            .first()
            .map(|action| action.to_item.network_id);
        Ok((click.item_use().expect("filtered").clone(), left))
    }

    fn count(&self) -> serde_json::Value {
        self.terrain
            .items
            .held()
            .map_or(0.into(), |held| held["count"].clone())
    }
}

/// A rig holding snowballs while it looks at `identifier`, which the server was told about.
fn snowballs_at(identifier: &str) -> Result<Rig> {
    let mut rig = rig(16, vec![entry(HELD, "minecraft:snowball", None)])?;
    rig.spawn(identifier)?;
    rig.terrain.motion.rotation = [30., 0.];
    let sent = rig.step(3)?;
    let hovered: Vec<_> = sent.iter().filter_map(entity_hover).collect();
    assert!(matches!(hovered[..], [(TARGET, Some(_))]), "{hovered:?}");
    assert_eq!(rig.target().unwrap()["runtime_id"], TARGET);
    Ok(rig)
}

/// A press while walking uses the mob and the held item from one pose, and both leave before
/// the input that moves the player.
#[test]
fn a_walking_press_interacts_and_throws_from_one_pose_before_moving() -> Result<()> {
    let mut rig = snowballs_at("minecraft:cow")?;
    rig.input(InputCommand {
        hold: vec!["key.forward".into()],
        ..Default::default()
    })?;
    rig.step(2)?;
    rig.press("key.use")?;
    let sent = rig.step(1)?;
    assert_eq!(order(&sent), ["interact", "swing", "use", "input"]);
    let transactions: Vec<_> = sent.iter().filter_map(observe_transaction).collect();
    let interact = transactions[0].actor_use().expect("ordered");
    let throw = transactions[1].item_use().expect("ordered");
    assert_eq!(interact.runtime_id, TARGET);
    assert_eq!(interact.action, Some(ActorUseAction::Interact));
    assert_eq!(throw.action, ItemUseAction::ClickAir);
    assert_eq!(throw.from_position, interact.from_position);
    let input = protocol::player_auth_input_trace_sample(&sent[3]).expect("ordered");
    assert_ne!(input.position, interact.from_position, "the player walks");
    assert_eq!(rig.count(), 15);
    Ok(())
}

/// A full queue refuses only the attempt: the retry still follows its interact with the item
/// use, unless the mob keeps the press.
#[test]
fn a_press_refused_by_a_full_queue_still_uses_the_item_when_it_retries() -> Result<()> {
    for (identifier, retried) in [
        ("minecraft:cow", &["interact", "swing", "use", "input"][..]),
        ("minecraft:villager_v2", &["interact", "input"][..]),
    ] {
        let mut rig = snowballs_at(identifier)?;
        let (full, _receiver) = NetworkHandle::with_command_capacity(1);
        full.send_movement_packet(protocol::network_stack_latency_reply(1))?;
        rig.press("key.use")?;
        rig.terrain.step(&rig.physics, &full)?;
        assert_eq!(rig.count(), 16, "{identifier}");

        // The refused tick's own input leaves before the next tick runs.
        rig.terrain.motion.ticker.set_control_fence_pending(true);
        assert_eq!(order(&rig.step(1)?), ["input"], "{identifier}");
        rig.terrain.motion.ticker.set_control_fence_pending(false);
        assert_eq!(order(&rig.step(1)?), retried, "{identifier}");
        let later = rig.step(3)?;
        assert!(later.iter().all(|p| observe_transaction(p).is_none()));
    }
    Ok(())
}

/// The server's offer for a hovered mob keeps the held item, until the view leaves the mob.
#[test]
fn an_offer_for_the_hovered_mob_keeps_the_held_item() -> Result<()> {
    let mut rig = snowballs_at("minecraft:horse")?;
    rig.receive(WorldEvent::Actor(ActorEvent::Metadata(
        protocol::ActorMetadataUpdateEvent {
            dimension: 0,
            runtime_id: LOCAL_PLAYER,
            metadata: [protocol::ActorMetadata {
                key: protocol_ids::ActorDataKey::InteractText.wire_value(),
                value: protocol::ActorMetadataValue::String("action.interact.ride.horse".into()),
            }]
            .into(),
            properties: [].into(),
            tick: 0,
        },
    )))?;
    rig.press("key.use")?;
    assert_eq!(order(&rig.step(1)?), ["interact", "input"]);
    assert_eq!(rig.count(), 16);

    rig.face(-90., 0.)?;
    let away = rig.step(8)?;
    assert_eq!(away.iter().find_map(entity_hover), Some((0, None)));
    rig.face(30., 0.)?;
    rig.press("key.use")?;
    let sent = rig.step(1)?;
    assert_eq!(order(&sent), ["interact", "swing", "use", "hover", "input"]);
    Ok(())
}

/// Pouring fills the cell at once and swaps the bucket, or the server sees a client that is a
/// tick behind its own water.
#[test]
fn a_water_bucket_pours_and_leaves_an_empty_one() -> Result<()> {
    let mut rig = rig(
        1,
        vec![
            entry(HELD, "minecraft:water_bucket", None),
            entry(LEFT, "minecraft:bucket", None),
        ],
    )?;
    rig.place_stone([0, 1, 2])?;
    let (click, left) = rig.click(0.)?;
    assert_eq!((click.position, click.face), ([0, 1, 2], 2));
    assert!(click.predicted_success);
    assert_eq!(left, Some(LEFT));
    assert_eq!(rig.block([0, 1, 1]), Some("minecraft:water"));
    Ok(())
}

/// An empty bucket targets the liquid its view otherwise passes through.
#[test]
fn an_empty_bucket_scoops_the_water_in_view() -> Result<()> {
    let mut rig = rig(
        1,
        vec![
            entry(HELD, "minecraft:bucket", None),
            entry(LEFT, "minecraft:water_bucket", None),
        ],
    )?;
    rig.place("minecraft:water", [0, 1, 2])?;
    rig.place_stone([0, 1, 3])?;
    let (click, left) = rig.click(0.)?;
    assert_eq!(click.position, [0, 1, 2]);
    assert!(click.predicted_success);
    assert_eq!(left, Some(LEFT));
    assert_eq!(rig.block([0, 1, 2]), Some("minecraft:air"));
    Ok(())
}

/// A liquid-using item still opens or eats what is in front of the liquid.
#[test]
fn a_bucket_yields_to_the_clicked_blocks_own_use() -> Result<()> {
    let mut rig = rig(1, vec![entry(HELD, "minecraft:bucket", None)])?;
    rig.place("minecraft:chest", [0, 1, 2])?;
    rig.place("minecraft:water", [0, 1, 3])?;
    let (click, left) = rig.click(0.)?;
    assert_eq!(click.position, [0, 1, 2]);
    assert!(click.predicted_success);
    assert_eq!(left, None);
    assert_eq!(rig.block([0, 1, 3]), Some("minecraft:water"));
    Ok(())
}

/// The seed component that plants wheat on the top face of farmland.
fn wheat_seed_components() -> ItemComponents {
    ItemComponents {
        seed: Some(Arc::new(ItemSeed {
            crop_result: "minecraft:wheat".into(),
            plant_at: ["minecraft:farmland".into()].into(),
            plant_at_any_solid_surface: false,
            plant_at_face: 1,
        })),
        ..Default::default()
    }
}

/// Three seeds, optionally carrying the crop's block state as Dragonfly sends it.
fn wheat_seeds(with_block: bool) -> Result<Rig> {
    Ok(wheat_seed_item("minecraft:wheat_seeds", with_block)?.0)
}

/// Three items with a wheat seed component and an optional wheat block on the stack.
fn wheat_seed_item(identifier: &str, with_block: bool) -> Result<(Rig, u32)> {
    let mut rig = rig(
        3,
        vec![entry(HELD, identifier, Some(wheat_seed_components()))],
    )?;
    let held_block = if with_block { wheat_block(&rig) } else { 0 };
    rig.set_held_block(held_block);
    Ok((rig, held_block))
}

/// The runtime id of wheat's default state, as a server puts it on a seed stack.
fn wheat_block(rig: &Rig) -> u32 {
    let mode = rig.terrain.authority.network_id_mode();
    rig.physics
        .block_default_runtime_id(mode, "minecraft:wheat")
        .unwrap()
}

#[test]
fn refused_planting_never_pours_or_swaps_a_seed_bucket() -> Result<()> {
    for with_block in [true, false] {
        let mut rig = rig(
            1,
            vec![
                entry(
                    HELD,
                    "minecraft:water_bucket",
                    Some(wheat_seed_components()),
                ),
                entry(LEFT, "minecraft:bucket", None),
            ],
        )?;
        let mode = rig.terrain.authority.network_id_mode();
        let wheat = rig
            .physics
            .block_default_runtime_id(mode, "minecraft:wheat")
            .unwrap();
        let held_block = if with_block { wheat } else { 0 };
        rig.set_held_block(held_block);
        rig.place_stone([0, 0, 2])?;
        let (click, left) = rig.click(19.)?;
        assert_eq!((click.position, click.face), ([0, 0, 2], 1));
        assert!(!click.predicted_success);
        assert_eq!(left, None);
        assert_eq!(click.item.block_runtime_id, held_block);
        assert_eq!(rig.block([0, 1, 2]), Some("minecraft:air"));
        assert_eq!(rig.count(), 1);
    }
    Ok(())
}

/// Only a planted crop takes the press from an edible seed; a refused one is still eaten.
#[test]
fn an_edible_seed_is_eaten_only_when_it_does_not_plant() -> Result<()> {
    for with_block in [true, false] {
        for (ground, plants) in [("minecraft:stone", false), ("minecraft:farmland", true)] {
            let edible = ItemComponents {
                food: true,
                food_can_always_eat: Some(false),
                use_animation: Some("eat".into()),
                use_duration_ticks: Some(32),
                use_modifiers_present: true,
                use_movement_modifier_bits: Some(0.35_f64.to_bits()),
                ..wheat_seed_components()
            };
            let mut rig = rig(3, vec![entry(HELD, "minecraft:carrot", Some(edible))])?;
            let held_block = if with_block { wheat_block(&rig) } else { 0 };
            rig.set_held_block(held_block);
            assert!(
                rig.terrain.authority.item_use_profile(HELD).kind.is_some(),
                "the fixture must be edible"
            );
            let hungry = protocol::ActorAttribute {
                name: "minecraft:player.hunger".into(),
                min: 0.,
                max: 20.,
                current: 10.,
                default: None,
                modifiers: [].into(),
            };
            assert!(
                rig.terrain
                    .items
                    .player
                    .facts
                    .apply_hunger_attribute(&hungry)
            );
            rig.place(ground, [0, 0, 2])?;
            let click = if plants {
                only_block_click(&mut rig, 19.)?
            } else {
                rig.click(19.)?.0
            };
            assert_eq!(click.predicted_success, plants);
            assert_eq!(click.item.block_runtime_id, held_block);
            assert_eq!(rig.terrain.interactions.item_use.is_using(), !plants);
            assert_eq!(rig.count(), if plants { 2 } else { 3 });
        }
    }
    Ok(())
}

#[test]
fn a_seed_on_an_empty_bucket_uses_the_planting_target() -> Result<()> {
    for with_block in [true, false] {
        let (mut rig, held_block) = wheat_seed_item("minecraft:bucket", with_block)?;
        rig.place("minecraft:water", [0, 1, 1])?;
        rig.place("minecraft:farmland", [0, 0, 2])?;
        let click = only_block_click(&mut rig, 19.)?;
        assert_eq!((click.position, click.face), ([0, 0, 2], 1));
        assert!(click.predicted_success);
        assert_eq!(click.item.block_runtime_id, held_block);
        assert_eq!(rig.block([0, 1, 1]), Some("minecraft:water"));
        assert_eq!(rig.block([0, 1, 2]), Some("minecraft:wheat"));
        assert_eq!(rig.count(), 2);
    }
    Ok(())
}

/// A click that never falls through to an air transaction.
fn only_block_click(rig: &mut Rig, pitch: f32) -> Result<ItemUseObservation> {
    rig.face(pitch, 0.)?;
    rig.press("key.use")?;
    let sent = rig.step(1)?;
    let transactions: Vec<_> = sent.iter().filter_map(observe_transaction).collect();
    let uses: Vec<_> = transactions.iter().filter_map(|tx| tx.item_use()).collect();
    let [click] = uses.as_slice() else {
        panic!("expected only the block click, got {sent:?}");
    };
    assert_eq!(click.action, ItemUseAction::ClickBlock);
    Ok((*click).clone())
}

#[test]
fn seeds_plant_their_crop_on_farmland() -> Result<()> {
    for with_block in [false, true] {
        let mut rig = wheat_seeds(with_block)?;
        rig.place("minecraft:farmland", [0, 0, 2])?;
        let (click, _) = rig.click(19.)?;
        assert_eq!((click.position, click.face), ([0, 0, 2], 1));
        assert!(click.predicted_success);
        assert_eq!(rig.block([0, 1, 2]), Some("minecraft:wheat"));
        let wheat = rig.block_id([0, 1, 2]).unwrap();
        assert_eq!(
            click.item.block_runtime_id,
            if with_block { wheat } else { 0 }
        );
        assert_eq!(rig.count(), 2);
    }
    Ok(())
}

#[test]
fn sweet_berries_plant_on_grass_with_or_without_the_bush_block() -> Result<()> {
    let crop = "minecraft:sweet_berry_bush";
    let berries = entry(
        HELD,
        "minecraft:sweet_berries",
        Some(ItemComponents {
            seed: Some(Arc::new(ItemSeed {
                crop_result: crop.into(),
                plant_at: ["grass".into()].into(),
                plant_at_any_solid_surface: false,
                plant_at_face: 1,
            })),
            ..Default::default()
        }),
    );
    for with_block in [true, false] {
        let mut rig = rig(3, vec![berries.clone()])?;
        let mode = rig.terrain.authority.network_id_mode();
        let bush = rig.physics.block_default_runtime_id(mode, crop).unwrap();
        let held_block = if with_block { bush } else { 0 };
        rig.set_held_block(held_block);
        rig.place("minecraft:grass_block", [0, 0, 2])?;
        let (click, _) = rig.click(19.)?;
        assert_eq!((click.position, click.face), ([0, 0, 2], 1));
        assert!(click.predicted_success);
        assert_eq!(rig.block([0, 1, 2]), Some(crop));
        assert_eq!(click.item.block_runtime_id, held_block);
        assert_eq!(rig.count(), 2);
    }
    Ok(())
}

const GLOW_BERRY_CROP: &str = "minecraft:cave_vines";

/// Three glow berries with an optional vine block on the stack.
fn glow_berries(with_block: bool) -> Result<(Rig, u32)> {
    let berries = entry(
        HELD,
        "minecraft:glow_berries",
        Some(ItemComponents {
            seed: Some(Arc::new(ItemSeed {
                crop_result: GLOW_BERRY_CROP.into(),
                plant_at: [GLOW_BERRY_CROP.into()].into(),
                plant_at_any_solid_surface: true,
                plant_at_face: 0,
            })),
            ..Default::default()
        }),
    );
    let mut rig = rig(3, vec![berries])?;
    let mode = rig.terrain.authority.network_id_mode();
    let vine = rig
        .physics
        .block_default_runtime_id(mode, GLOW_BERRY_CROP)
        .unwrap();
    let held_block = if with_block { vine } else { 0 };
    rig.set_held_block(held_block);
    Ok((rig, held_block))
}

#[test]
fn glow_berries_plant_under_unlisted_stone_with_or_without_the_vine_block() -> Result<()> {
    for with_block in [true, false] {
        let (mut rig, held_block) = glow_berries(with_block)?;
        rig.place_stone([0, 2, 2])?;
        let (click, _) = rig.click(-13.)?;
        assert_eq!((click.position, click.face), ([0, 2, 2], 0));
        assert!(
            click.predicted_success,
            "stone ceiling should predict planting"
        );
        assert_eq!(rig.block([0, 1, 2]), Some(GLOW_BERRY_CROP));
        assert_eq!(click.item.block_runtime_id, held_block);
        assert_eq!(rig.count(), 2);
    }
    Ok(())
}

#[test]
fn a_jukebox_keeps_the_press_from_glow_berries() -> Result<()> {
    for with_block in [true, false] {
        let (mut rig, held_block) = glow_berries(with_block)?;
        rig.place("minecraft:jukebox", [0, 2, 2])?;
        let click = only_block_click(&mut rig, -13.)?;
        assert_eq!((click.position, click.face), ([0, 2, 2], 0));
        assert!(!click.predicted_success);
        assert_eq!(click.item.block_runtime_id, held_block);
        assert_eq!(rig.block([0, 1, 2]), Some("minecraft:air"));
        assert_eq!(rig.count(), 3);
    }
    Ok(())
}

#[test]
fn a_jukebox_keeps_the_press_from_a_seed_brush() -> Result<()> {
    for with_block in [true, false] {
        let (mut rig, held_block) = wheat_seed_item(assets::facts::BRUSH_IDENTIFIER, with_block)?;
        rig.place("minecraft:jukebox", [0, 0, 2])?;
        let click = only_block_click(&mut rig, 19.)?;
        assert_eq!((click.position, click.face), ([0, 0, 2], 1));
        assert!(!click.predicted_success);
        assert_eq!(click.item.block_runtime_id, held_block);
        assert!(!rig.terrain.interactions.item_use.is_using());
        assert_eq!(rig.block([0, 1, 2]), Some("minecraft:air"));
        assert_eq!(rig.count(), 3);
    }
    Ok(())
}

#[test]
fn seeds_with_a_crop_block_still_require_farmland() -> Result<()> {
    let mut rig = wheat_seeds(true)?;
    rig.place_stone([0, 0, 2])?;
    let (click, _) = rig.click(19.)?;
    assert!(!click.predicted_success);
    assert_eq!(rig.count(), 3);
    assert_eq!(rig.block([0, 1, 2]), Some("minecraft:air"));
    Ok(())
}

#[test]
fn seeds_with_a_crop_block_refuse_the_side_of_farmland() -> Result<()> {
    let mut rig = wheat_seeds(true)?;
    rig.place("minecraft:farmland", [0, 1, 2])?;
    let (click, _) = rig.click(0.)?;
    assert_eq!((click.position, click.face), ([0, 1, 2], 2));
    assert!(!click.predicted_success);
    assert_eq!(rig.count(), 3);
    assert_eq!(rig.block([0, 1, 1]), Some("minecraft:air"));
    Ok(())
}

#[test]
fn seeds_require_air_on_both_layers_above_farmland() -> Result<()> {
    for layer in [0, 1] {
        let mut rig = wheat_seeds(true)?;
        rig.place("minecraft:farmland", [0, 0, 2])?;
        rig.place_layer("minecraft:water", [0, 1, 2], layer)?;
        let (click, _) = rig.click(19.)?;
        assert_eq!((click.position, click.face), ([0, 0, 2], 1));
        assert!(!click.predicted_success, "water on layer {layer}");
        assert_eq!(rig.count(), 3);
    }
    Ok(())
}

#[test]
fn a_stack_carrying_a_different_block_still_places_that_block() -> Result<()> {
    let mut rig = wheat_seeds(false)?;
    rig.set_held_block(rig.stone()?);
    rig.place_stone([0, 0, 2])?;
    let (click, _) = rig.click(19.)?;
    assert!(click.predicted_success);
    assert_eq!(rig.block([0, 1, 2]), Some("minecraft:stone"));
    assert_eq!(rig.count(), 2);
    Ok(())
}

#[test]
fn seeds_with_a_crop_block_yield_to_chest_interaction() -> Result<()> {
    let mut rig = wheat_seeds(true)?;
    rig.place("minecraft:chest", [0, 1, 2])?;
    let (click, _) = rig.click(0.)?;
    assert!(click.predicted_success);
    assert_eq!(rig.count(), 3);
    assert_eq!(rig.block([0, 1, 1]), Some("minecraft:air"));
    Ok(())
}

/// Door and bed items carry no block of their own but still spend one where they fit.
#[test]
fn doors_and_beds_place_where_both_cells_fit() -> Result<()> {
    for item in ["minecraft:wooden_door", "minecraft:bed"] {
        for fits in [true, false] {
            let mut rig = rig(3, vec![entry(HELD, item, None)])?;
            for z in 2..4 {
                rig.place_stone([0, 0, z])?;
            }
            if !fits {
                rig.place_stone([0, 2, 2])?;
                rig.place_stone([0, 1, 3])?;
            }
            let (click, _) = rig.click(17.)?;
            assert_eq!((click.position, click.face), ([0, 0, 2], 1), "{item}");
            assert_eq!(click.predicted_success, fits, "{item}");
            assert_eq!(rig.count(), if fits { 2 } else { 3 }, "{item}");
        }
    }
    Ok(())
}

/// Eating changes the cake at once only when the player can eat, though the cake always takes
/// the press.
#[test]
fn a_cake_loses_a_slice_only_when_the_player_can_eat() -> Result<()> {
    for (mode, eaten) in [
        (PlayerGameMode::Survival, false),
        (PlayerGameMode::Creative, true),
    ] {
        let mut rig = rig(1, vec![entry(HELD, "minecraft:stick", None)])?;
        rig.set_mode(mode);
        rig.place("minecraft:cake", [0, 1, 2])?;
        let whole = rig.block_id([0, 1, 2]);
        let (click, _) = rig.click(12.)?;
        assert_eq!(click.position, [0, 1, 2]);
        assert!(click.predicted_success);
        assert_eq!(rig.block([0, 1, 2]), Some("minecraft:cake"));
        assert_eq!(rig.block_id([0, 1, 2]) != whole, eaten, "{mode:?}");
    }
    Ok(())
}

/// A brush succeeds without a swing, keeps brushing while held and releases with the button.
#[test]
fn a_brush_is_used_until_its_button_comes_up() -> Result<()> {
    let mut rig = rig(1, vec![entry(HELD, assets::facts::BRUSH_IDENTIFIER, None)])?;
    rig.place_stone([0, 1, 2])?;
    rig.face(0., 0.)?;
    rig.input(InputCommand {
        hold: vec!["key.use".into()],
        ..Default::default()
    })?;
    let sent = rig.step(3)?;
    let uses: Vec<_> = sent
        .iter()
        .filter_map(observe_transaction)
        .filter_map(|transaction| transaction.item_use().cloned())
        .collect();
    assert_eq!(uses.len(), 1, "{uses:?}");
    assert!(uses[0].predicted_success);
    assert!(sent.iter().all(|packet| swing(packet).is_none()));
    assert!(rig.terrain.interactions.item_use.is_using());
    rig.input(InputCommand {
        release: vec!["key.use".into()],
        ..Default::default()
    })?;
    let sent = rig.step(1)?;
    let releases = sent
        .iter()
        .filter_map(observe_transaction)
        .filter(|transaction| transaction.release().is_some());
    assert_eq!(releases.count(), 1, "{sent:?}");
    assert!(!rig.terrain.interactions.item_use.is_using());
    Ok(())
}

/// Gives each hand one item as `(network id, block runtime id)` with off-hand parity on.
fn hold(rig: &mut Rig, main: (i32, i32), offhand: (i32, i32)) {
    let empty = protocol::NetworkItemStack::empty;
    let stack = |(network_id, block_runtime_id)| protocol::NetworkItemStack {
        network_id,
        stack_network_id: 40 + network_id,
        count: 1,
        block_runtime_id,
        ..empty()
    };
    let mut slots = vec![empty(); usize::from(protocol::PLAYER_INVENTORY_SLOTS)];
    slots[0] = stack(main);
    let ledger = rig.terrain.items.player.inventory.ledger_mut();
    ledger.set_offhand_parity(true);
    for (window, slots) in [
        (protocol::PLAYER_INVENTORY_WINDOW_ID, slots),
        (protocol::OFFHAND_WINDOW_ID, vec![stack(offhand)]),
    ] {
        ledger.apply(&protocol::InventoryEvent::Content(
            protocol::InventoryContentEvent {
                container: protocol::ContainerIdentity::window(window),
                slots: slots.into(),
                storage_item: empty(),
            },
        ));
    }
}

/// Over open water only the off-hand bucket reaches anything, so a block in the main hand clicks
/// the air instead of being placed against the water.
#[test]
fn an_offhand_bucket_scoops_open_water_past_a_main_hand_block() -> Result<()> {
    let mut rig = rig(
        1,
        vec![
            entry(HELD, "minecraft:stone", None),
            entry(LEFT, "minecraft:water_bucket", None),
            entry(3, "minecraft:bucket", None),
        ],
    )?;
    let stone = rig
        .physics
        .block_default_runtime_id(rig.terrain.authority.network_id_mode(), "minecraft:stone");
    hold(
        &mut rig,
        (HELD, i32::try_from(stone.unwrap())?),
        (3, protocol::NetworkItemStack::empty().block_runtime_id),
    );
    rig.place("minecraft:water", [0, 1, 2])?;
    rig.face(0., 0.)?;
    rig.press("key.use")?;
    let uses: Vec<_> = rig
        .step(1)?
        .iter()
        .filter_map(observe_transaction)
        .filter_map(|sent| sent.item_use().cloned())
        .map(|used| (used.action, used.item.network_id, used.predicted_success))
        .collect();
    assert_eq!(uses.len(), 2, "{uses:?}");
    assert_eq!((uses[0].0, uses[0].1), (ItemUseAction::ClickAir, HELD));
    assert_eq!(uses[1], (ItemUseAction::ClickBlock, 3, true));
    assert_eq!(rig.block([0, 1, 2]), Some("minecraft:air"));
    assert_eq!(rig.block([0, 1, 1]), Some("minecraft:air"));

    // With the main hand empty, a new press in the air uses the full bucket before the server
    // restates the slot.
    let empty = protocol::NetworkItemStack::empty;
    rig.terrain
        .items
        .player
        .inventory
        .ledger_mut()
        .apply(&protocol::InventoryEvent::Content(
            protocol::InventoryContentEvent {
                container: protocol::ContainerIdentity::window(
                    protocol::PLAYER_INVENTORY_WINDOW_ID,
                ),
                slots: vec![empty(); usize::from(protocol::PLAYER_INVENTORY_SLOTS)].into(),
                storage_item: empty(),
            },
        ));
    rig.face(-90., 0.)?;
    rig.press("key.use")?;
    let used: Vec<_> = rig
        .step(5)?
        .iter()
        .filter_map(observe_transaction)
        .filter_map(|sent| sent.item_use().map(|used| used.item.network_id))
        .collect();
    assert!(!used.contains(&3), "{used:?}");
    assert_eq!(used.last(), Some(&LEFT), "{used:?}");
    Ok(())
}

/// The server may strip the log, so the off-hand block stays put. Stone leaves the axe idle.
#[test]
fn an_axe_keeps_the_off_hand_from_placing_only_where_it_may_act() -> Result<()> {
    for (clicked, hands) in [
        ("minecraft:oak_log", vec![HELD]),
        ("minecraft:stone", vec![HELD, 3]),
    ] {
        let mut rig = rig(
            1,
            vec![
                entry(HELD, "minecraft:iron_axe", None),
                entry(LEFT, "minecraft:water_bucket", None),
                entry(3, "minecraft:gold_block", None),
            ],
        )?;
        let gold = rig.physics.block_default_runtime_id(
            rig.terrain.authority.network_id_mode(),
            "minecraft:gold_block",
        );
        let air = protocol::NetworkItemStack::empty().block_runtime_id;
        hold(&mut rig, (HELD, air), (3, i32::try_from(gold.unwrap())?));
        rig.place(clicked, [0, 1, 2])?;
        rig.face(0., 0.)?;
        rig.press("key.use")?;
        let clicks: Vec<_> = rig
            .step(1)?
            .iter()
            .filter_map(observe_transaction)
            .filter_map(|sent| sent.item_use().cloned())
            .filter(|used| used.action == ItemUseAction::ClickBlock)
            .map(|used| used.item.network_id)
            .collect();
        assert_eq!(clicks, hands, "{clicked}");
    }
    Ok(())
}

/// The off hand does not throw either while the server decides, and the main hand's air click
/// still goes out. In Adventure mode the axe cannot strip the log, so the off hand is free.
#[test]
fn an_axe_keeps_the_off_hand_from_throwing_only_where_it_may_act() -> Result<()> {
    use ItemUseAction::{ClickAir, ClickBlock};
    for (clicked, mode, expected) in [
        (
            "minecraft:oak_log",
            PlayerGameMode::Survival,
            vec![(ClickBlock, HELD), (ClickAir, HELD)],
        ),
        (
            "minecraft:oak_log",
            PlayerGameMode::Adventure,
            vec![(ClickBlock, HELD), (ClickAir, HELD), (ClickAir, 3)],
        ),
        (
            "minecraft:stone",
            PlayerGameMode::Survival,
            vec![(ClickBlock, HELD), (ClickAir, HELD), (ClickAir, 3)],
        ),
    ] {
        let mut rig = rig(
            1,
            vec![
                entry(HELD, "minecraft:iron_axe", None),
                entry(LEFT, "minecraft:water_bucket", None),
                entry(3, "minecraft:snowball", None),
            ],
        )?;
        let air = protocol::NetworkItemStack::empty().block_runtime_id;
        rig.set_mode(mode);
        hold(&mut rig, (HELD, air), (3, air));
        rig.place(clicked, [0, 1, 2])?;
        rig.face(0., 0.)?;
        rig.press("key.use")?;
        let uses: Vec<_> = rig
            .step(5)?
            .iter()
            .filter_map(observe_transaction)
            .filter_map(|sent| sent.item_use().cloned())
            .map(|used| (used.action, used.item.network_id))
            .collect();
        assert_eq!(uses, expected, "{clicked} {mode:?}");
    }
    Ok(())
}

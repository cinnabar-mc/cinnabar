use crate::test_support::block_fact;
use simulation_clock::identity::{PositionAuthorityGeneration, SessionGeneration};
use std::{sync::Arc, time::Duration};

use protocol::{ItemUseTrigger, NetworkItemStack, PlayerGameMode, VerifiedNetworkItemStack};
use sha2::{Digest, Sha256};

use super::{
    BlockUseRuntime, LocalUse, RepeatClock, UseSurroundings, placement_cell,
    repeat_interval_millis, toggled_states, use_packets,
};
use client_world::game_mode_capabilities::GameModeCapabilities;

mod brush;
mod classification;
mod edible_planting;
mod held_placement;
mod repeat_clock;
mod respawn_anchor;

fn network_item(network_id: i32, block_runtime_id: i32) -> NetworkItemStack {
    let extra_data: Arc<[u8]> = Arc::from([]);
    NetworkItemStack {
        network_id,
        metadata: 0,
        stack_network_id: 41,
        count: 1,
        nbt_digest: Sha256::digest(&extra_data).into(),
        block_runtime_id,
        extra_data,
    }
}

fn verified(stack: NetworkItemStack) -> VerifiedNetworkItemStack {
    VerifiedNetworkItemStack::try_new(stack.clone(), stack.nbt_digest).unwrap()
}

#[test]
fn held_repeats_follow_stance_speed_and_the_survival_floor() {
    assert_eq!(repeat_interval_millis(true, false, 5.0, true), 300);
    assert_eq!(repeat_interval_millis(false, true, 5.0, true), 300);
    assert_eq!(repeat_interval_millis(false, false, 0.0, true), 200);
    assert_eq!(repeat_interval_millis(false, false, f32::NAN, false), 200);
    // Any nonzero speed uses the moving formula.
    assert_eq!(repeat_interval_millis(false, false, 0.001, true), 180);
    assert_eq!(repeat_interval_millis(false, false, 10.0, false), 90);
    assert_eq!(repeat_interval_millis(false, false, 10.0, true), 100);
}

/// Samples a whole-millisecond test clock with the requested resolved speed.
fn clock(now_millis: u64, speed: f32) -> RepeatClock {
    RepeatClock {
        now: Duration::from_millis(now_millis),
        sneaking: false,
        speed,
        survival: true,
    }
}

#[test]
fn press_fires_at_once_and_held_repeats_keep_a_bounded_schedule() {
    let mut runtime = BlockUseRuntime::default();
    assert_eq!(runtime.due(true, 1, clock(0, 0.0)), None);
    runtime.latched_press = true;
    let (trigger, due) = runtime.due(false, 1, clock(1_000, 0.0)).unwrap();
    assert_eq!(trigger, ItemUseTrigger::PlayerInput);
    runtime.intention.record(
        false,
        [0, 63, 0],
        LocalUse::Place,
        true,
        false,
        [0.5, 64.0, 0.5],
    );
    runtime.record(trigger, due, 1, LocalUse::Place, false, clock(1_000, 0.0));
    // A fresh placement repeats at the slow interval, then the line is established.
    assert_eq!(runtime.due(true, 2, clock(1_300, 0.0)), None);
    let (trigger, due) = runtime.due(true, 3, clock(1_301, 0.0)).unwrap();
    assert_eq!(
        (trigger, due),
        (ItemUseTrigger::SimulationTick, Duration::from_millis(1_300))
    );
    runtime.intention.record(
        false,
        [0, 63, 0],
        LocalUse::Place,
        true,
        false,
        [0.5, 64.0, 0.5],
    );
    runtime.intention.record(
        true,
        [1, 63, 0],
        LocalUse::Place,
        true,
        false,
        [1.5, 64.0, 0.5],
    );
    runtime.record(trigger, due, 3, LocalUse::Place, false, clock(1_301, 0.0));
    // Still: anchored to now. Moving: to the due time, lagging at most 180 ms.
    assert_eq!(runtime.due(true, 4, clock(1_501, 0.0)), None);
    let (trigger, due) = runtime.due(true, 4, clock(1_502, 5.0)).unwrap();
    assert_eq!(due, Duration::from_millis(1_481));
    runtime.record(trigger, due, 4, LocalUse::Place, false, clock(1_502, 5.0));
    assert_eq!(runtime.last_use, Some(Duration::from_millis(1_481)));
    runtime.record(
        ItemUseTrigger::SimulationTick,
        Duration::from_millis(1_600),
        5,
        LocalUse::Place,
        false,
        clock(2_000, 5.0),
    );
    assert_eq!(runtime.last_use, Some(Duration::from_millis(1_820)));
    // A later buffered pick may use an elapsed deadline in the same tick.
    assert!(runtime.due(true, 5, clock(5_000, 5.0)).is_some());
    let (trigger, due) = runtime.due(true, 6, clock(5_000, 5.0)).unwrap();
    runtime.record(trigger, due, 6, LocalUse::Nothing, false, clock(5_000, 5.0));
    assert!(runtime.due(true, 7, clock(5_001, 5.0)).is_some());
}

#[test]
fn placement_targets_the_clicked_face_neighbor() {
    let clicked = [4, 64, -2];
    let cells = (0..6)
        .map(|face| placement_cell(clicked, face))
        .collect::<Vec<_>>();
    assert_eq!(
        cells,
        [
            [4, 63, -2],
            [4, 65, -2],
            [4, 64, -3],
            [4, 64, -1],
            [3, 64, -2],
            [5, 64, -2]
        ]
    );
}

#[test]
fn frogspawn_uses_the_liquid_aware_pick() {
    let item = verified(network_item(2, 77));
    assert!(super::uses_liquid_pick(
        &item,
        Some(assets::facts::FROG_SPAWN_IDENTIFIER)
    ));
    assert!(!super::uses_liquid_pick(&item, Some("minecraft:stone")));
    assert!(!super::uses_liquid_pick(&item, None));
}

#[test]
fn frogspawn_rejects_unsupported_liquid_targets() {
    use assets::facts::{BlockFacts, BlockProperty, StateValue};
    let records = assets::read_registry_for_protocol(
        assets::pinned_block_registry_bytes(),
        assets::active_content_registry_protocol(),
    )
    .unwrap();
    let facts = BlockFacts::new(&records).unwrap();
    let item = verified(network_item(2, 77));
    let survival = GameModeCapabilities::for_mode(PlayerGameMode::Survival);
    for record in records.iter().filter(|record| {
        record
            .traits
            .intersects(assets::registry::BlockTraits::WATER | assets::registry::BlockTraits::LAVA)
    }) {
        let around = UseSurroundings {
            clicked: facts.get(record.sequential_id),
            held: block_fact("minecraft:frog_spawn"),
            ..surroundings("minecraft:air", "minecraft:air")
        };
        let occupied = UseSurroundings {
            neighbor: block_fact("minecraft:short_grass"),
            ..around.clone()
        };
        assert_eq!(
            LocalUse::resolve(&item, [2, 63, 0], 1, &occupied, &survival),
            LocalUse::Nothing
        );
        for face in 0..6 {
            let accepted = record.traits.contains(assets::registry::BlockTraits::WATER)
                && record.property(BlockProperty::LiquidDepth) == Some(&StateValue::Int(0))
                && face == 1;
            let outcome = LocalUse::resolve(&item, [2, 63, 0], face, &around, &survival);
            assert_eq!(
                outcome,
                if accepted {
                    LocalUse::Place
                } else {
                    LocalUse::Nothing
                },
                "{} {} face={face}",
                record.name,
                record.canonical_state
            );
            let observed = crate::interaction_authority::FrozenBlockObservation::fixture(
                [2, 63, 0],
                face,
                item.clone(),
            );
            let packets = use_packets(
                (&observed, record.sequential_id),
                None,
                [0.5, 65.62, 0.5],
                ItemUseTrigger::PlayerInput,
                outcome,
                None,
                None,
                42,
                |_| true,
                101,
            );
            let envelope =
                protocol::test_support::transactions::observe_transaction(packets.last().unwrap())
                    .unwrap();
            assert_eq!(envelope.item_use().unwrap().predicted_success, accepted);
            assert_eq!(packets.len(), if accepted { 2 } else { 1 });
        }
    }
}

fn surroundings(clicked: &str, neighbor: &str) -> UseSurroundings {
    UseSurroundings {
        clicked: block_fact(clicked),
        clicked_canonical_state: None,
        held: Default::default(),
        neighbor: block_fact(neighbor),
        player_box: ([0.2, 64.0, 0.2], [0.8, 65.8, 0.8]),
        actor_boxes: Vec::new(),
        sneaking: false,
        placed_boxes: None,
    }
}

#[test]
fn local_use_decides_interaction_placement_or_nothing() {
    let block = verified(network_item(2, 77));
    let stick = verified(network_item(3, 0));
    let empty = verified(NetworkItemStack::empty());
    let survival = GameModeCapabilities::for_mode(PlayerGameMode::Survival);
    let place = |item, clicked, face, around: &UseSurroundings| {
        LocalUse::resolve(item, clicked, face, around, &survival)
    };
    let stone = surroundings("minecraft:stone", "minecraft:air");
    assert_eq!(place(&block, [2, 63, 0], 1, &stone), LocalUse::Place);
    assert_eq!(place(&stick, [2, 63, 0], 1, &stone), LocalUse::Nothing);
    assert_eq!(
        place(
            &block,
            [2, 63, 0],
            1,
            &surroundings("minecraft:stone", "minecraft:dirt")
        ),
        LocalUse::Nothing
    );
    // The player's own column cannot receive a block, nor can an occupied cell.
    assert_eq!(place(&block, [0, 64, 0], 1, &stone), LocalUse::Nothing);
    let occupied = UseSurroundings {
        actor_boxes: vec![([1.7, 64.0, -0.3], [2.3, 65.9, 0.3])],
        ..stone.clone()
    };
    assert_eq!(place(&block, [2, 63, 0], 1, &occupied), LocalUse::Nothing);
    // A replaceable clicked block is replaced in place, whatever the face.
    let grass = surroundings("minecraft:short_grass", "minecraft:stone");
    assert_eq!(place(&block, [2, 64, 0], 4, &grass), LocalUse::Place);
    assert_eq!(place(&block, [0, 64, 0], 4, &grass), LocalUse::Nothing);
    // Interactive blocks succeed unless sneaking with an item.
    for name in ["minecraft:chest", "minecraft:crafting_table"] {
        let mut around = surroundings(name, "minecraft:air");
        assert_eq!(place(&empty, [2, 63, 0], 1, &around), LocalUse::Interact);
        assert_eq!(place(&block, [2, 63, 0], 1, &around), LocalUse::Interact);
        around.sneaking = true;
        assert_eq!(place(&block, [2, 63, 0], 1, &around), LocalUse::Place);
        assert_eq!(place(&empty, [2, 63, 0], 1, &around), LocalUse::Interact);
    }
    let iron = surroundings("minecraft:iron_door", "minecraft:air");
    assert_eq!(place(&empty, [2, 63, 0], 1, &iron), LocalUse::Nothing);
}

/// Four candles take no fifth from above, though the cell above them is free.
#[test]
fn a_full_set_of_candles_refuses_another_from_above() {
    let candle = verified(network_item(2, 77));
    let survival = GameModeCapabilities::for_mode(PlayerGameMode::Survival);
    for (count, name, expected) in [
        (3, "minecraft:candle", LocalUse::Nothing),
        (2, "minecraft:candle", LocalUse::Place),
        (3, "minecraft:red_candle", LocalUse::Place),
    ] {
        let around = UseSurroundings {
            held: block_fact(name),
            clicked_canonical_state: Some(format!(
                r#"{{"candles":{{"type":"int","value":{count}}},"lit":{{"type":"byte","value":0}}}}"#
            )),
            ..surroundings("minecraft:candle", "minecraft:air")
        };
        let outcome = LocalUse::resolve(&candle, [2, 63, 0], 1, &around, &survival);
        assert_eq!(outcome, expected, "{count} {name}");
    }
}

/// A lectern is interactive and needs the open-containers ability, so a use press aimed at
/// it places a held book instead of opening the book's own screen.
#[test]
fn a_lectern_takes_the_use_press_from_a_held_book() {
    let book = verified(network_item(3, 0));
    let lectern = surroundings("minecraft:lectern", "minecraft:air");
    let resolve = |mode| {
        LocalUse::resolve(
            &book,
            [2, 63, 0],
            1,
            &lectern,
            &GameModeCapabilities::for_mode(mode),
        )
    };
    assert_eq!(resolve(PlayerGameMode::Survival), LocalUse::Interact);
    assert_eq!(resolve(PlayerGameMode::Spectator), LocalUse::Nothing);
    assert!(super::block_takes_use_press(lectern.clicked, false));
    assert!(!super::block_takes_use_press(lectern.clicked, true));
    assert!(!super::block_takes_use_press(
        block_fact("minecraft:stone"),
        false
    ));
}

/// Vanilla's interactive blocks take a use press from the held item even when their own use
/// fails, so a book or a snowball pressed on a jukebox, cauldron or composter does nothing
/// of its own. A sneaking press, or one on a plain block, stays with the item.
#[test]
fn interactive_blocks_take_the_use_press_even_when_their_use_fails() {
    let book = verified(network_item(3, 0));
    let survival = GameModeCapabilities::for_mode(PlayerGameMode::Survival);
    for name in [
        "minecraft:jukebox",
        "minecraft:cauldron",
        "minecraft:composter",
        "minecraft:flower_pot",
        "minecraft:frame",
        "minecraft:oak_hanging_sign",
        "minecraft:candle",
        "minecraft:iron_door",
        "minecraft:crafting_table",
        "minecraft:respawn_anchor",
    ] {
        let around = surroundings(name, "minecraft:air");
        assert!(
            super::block_takes_use_press(around.clicked, false),
            "{name}"
        );
        assert!(
            !super::block_takes_use_press(around.clicked, true),
            "{name}"
        );
    }
    for name in [
        "minecraft:jukebox",
        "minecraft:cauldron",
        "minecraft:composter",
    ] {
        let around = surroundings(name, "minecraft:air");
        let local_use = LocalUse::resolve(&book, [2, 63, 0], 1, &around, &survival);
        assert_eq!(local_use, LocalUse::Nothing, "{name}");
        let mut runtime = BlockUseRuntime::default();
        runtime.observe_use(false, true, false, true);
        let takes_press = super::block_takes_use_press(around.clicked, around.sneaking);
        assert!(runtime.admit(
            ItemUseTrigger::PlayerInput,
            Duration::from_millis(1_000),
            1,
            local_use,
            takes_press,
            clock(1_000, 0.0),
            true
        ));
        assert!(
            runtime.press_consumed(),
            "{name} keeps the press from the item"
        );
    }
    assert!(!super::block_takes_use_press(
        block_fact("minecraft:stone"),
        false
    ));
}

#[test]
fn held_pose_waits_for_the_press_and_respects_block_priority() {
    let sword = verified(network_item(3, 0));
    let caps = GameModeCapabilities::for_mode(PlayerGameMode::Survival);
    let clock = clock(1_000, 0.0);
    let mut runtime = BlockUseRuntime::default();
    for (name, sneaking, suppressed) in [
        ("minecraft:chest", false, true),
        ("minecraft:chest", true, false),
        ("minecraft:jukebox", false, true),
        ("minecraft:stone", false, false),
    ] {
        runtime.forget_press_resolution();
        assert!(runtime.observe_use(true, true, false, false));
        assert!(runtime.suppresses_held_pose());
        let mut around = surroundings(name, "minecraft:air");
        around.sneaking = sneaking;
        runtime.record(
            ItemUseTrigger::PlayerInput,
            clock.now,
            1,
            LocalUse::resolve(&sword, [2, 63, 0], 1, &around, &caps),
            super::block_takes_use_press(around.clicked, sneaking),
            clock,
        );
        runtime.clear_press();
        runtime.admit_stop(true);
        assert_eq!(
            runtime.suppresses_held_pose(),
            suppressed,
            "{name}, sneaking={sneaking}"
        );
    }
}

#[test]
fn a_repeat_interaction_suppresses_only_the_pose_until_the_next_press() {
    use ItemUseTrigger::{PlayerInput, SimulationTick};
    let mut runtime = BlockUseRuntime::default();
    let authority = PositionAuthorityGeneration::new(1);
    runtime.synchronize((SessionGeneration::new(1), authority));
    let clock = clock(1_000, 0.0);
    runtime.record(PlayerInput, clock.now, 1, LocalUse::Nothing, false, clock);
    for (outcome, suppressed) in [
        (LocalUse::Nothing, false),
        (LocalUse::Interact, true),
        (LocalUse::Nothing, true),
    ] {
        runtime.record(SimulationTick, clock.now, 2, outcome, false, clock);
        assert_eq!(runtime.suppresses_held_pose(), suppressed);
        assert!(!runtime.press_consumed());
    }
    runtime.clear();
    assert!(runtime.suppresses_held_pose());
    runtime.forget_press_resolution();
    assert!(!runtime.suppresses_held_pose());
    runtime.record(
        SimulationTick,
        clock.now,
        3,
        LocalUse::Interact,
        true,
        clock,
    );
    runtime.synchronize((SessionGeneration::new(2), authority));
    assert!(!runtime.suppresses_held_pose());
}

#[test]
fn replacement_overrides_choose_the_clicked_cell() {
    for name in [
        "minecraft:pink_petals",
        "minecraft:light_block_0",
        "minecraft:snow_layer",
    ] {
        let around = surroundings(name, "minecraft:stone");
        assert_eq!(
            around.destination([2, 64, 0], 4),
            ([2, 64, 0], true),
            "{name}"
        );
    }
}

/// Obstruction tests the placed block's own shape, and a replaced block is the destination.
#[test]
fn placement_obstruction_uses_the_placed_shape_and_resolved_cell() {
    let survival = GameModeCapabilities::for_mode(PlayerGameMode::Survival);
    let block = verified(network_item(2, 77));
    // A sneaking player (1.5 tall) standing at y 64 reaches 65.5.
    let around = |placed_boxes| UseSurroundings {
        player_box: ([0.2, 64.0, 0.2], [0.8, 65.5, 0.8]),
        placed_boxes,
        sneaking: true,
        ..surroundings("minecraft:stone", "minecraft:air")
    };
    let place =
        |around: &UseSurroundings| LocalUse::resolve(&block, [0, 66, 0], 0, around, &survival);
    assert_eq!(
        place(&around(None)),
        LocalUse::Nothing,
        "a full cell overlaps"
    );
    let top_slab = vec![([0.0, 0.5, 0.0], [1.0, 1.0, 1.0])];
    assert_eq!(place(&around(Some(top_slab))), LocalUse::Place);
    let bottom_slab = vec![([0.0, 0.0, 0.0], [1.0, 0.5, 1.0])];
    assert_eq!(place(&around(Some(bottom_slab))), LocalUse::Nothing);
    assert_eq!(
        place(&around(Some(Vec::new()))),
        LocalUse::Place,
        "no collision"
    );
    let grass = surroundings("minecraft:short_grass", "minecraft:stone");
    assert_eq!(grass.destination([2, 64, 0], 4), ([2, 64, 0], true));
    let stone = surroundings("minecraft:stone", "minecraft:air");
    assert_eq!(stone.destination([2, 64, 0], 4), ([1, 64, 0], true));
}

/// A ladder clicked onto a top or bottom face neither swings nor spends the item.
#[test]
fn ladders_are_not_placed_on_top_or_bottom_faces() {
    let ladder = verified(network_item(2, 77));
    let around = UseSurroundings {
        held: block_fact("minecraft:ladder"),
        ..surroundings("minecraft:stone", "minecraft:air")
    };
    for mode in [PlayerGameMode::Survival, PlayerGameMode::Creative] {
        let caps = GameModeCapabilities::for_mode(mode);
        for (clicked, face) in [([2, 63, 0], 1), ([2, 66, 0], 0)] {
            assert_eq!(
                LocalUse::resolve(&ladder, clicked, face, &around, &caps),
                LocalUse::Nothing,
                "{mode:?} face {face}"
            );
        }
        assert_eq!(
            LocalUse::resolve(&ladder, [3, 64, 0], 4, &around, &caps),
            LocalUse::Place,
            "{mode:?} side face"
        );
    }
}

/// A full cube does not merge into the clicked cube; its placement is just as certain.
#[test]
fn a_stateless_cube_predicts_when_the_clicked_block_is_the_same_kind() {
    let cobblestone = "minecraft:cobblestone";
    let around = surroundings(cobblestone, "minecraft:air");
    let block = verified(network_item(2, 77));
    let caps = GameModeCapabilities::for_mode(PlayerGameMode::Survival);
    let clicked = [2, 63, 0];
    assert_eq!(
        LocalUse::resolve(&block, clicked, 1, &around, &caps),
        LocalUse::Place
    );
    assert_eq!(around.destination(clicked, 1), ([2, 64, 0], true));
}

/// Single-cell switches resolve without the paired world context needed by doors.
#[test]
fn switch_uses_predict_their_toggled_state() {
    let flipped = |identifier, state: &str| {
        toggled_states(block_fact(identifier), state)
            .map(|states| serde_json::Value::Object(states).to_string())
    };
    assert_eq!(
        flipped(
            "minecraft:spruce_trapdoor",
            r#"{"direction":2,"open_bit":0,"upside_down_bit":1}"#
        ),
        Some(r#"{"direction":2,"open_bit":1,"upside_down_bit":1}"#.to_owned())
    );
    assert_eq!(
        flipped(
            "minecraft:lever",
            r#"{"open_bit":{"type":"byte","value":1}}"#
        ),
        Some(r#"{"open_bit":{"type":"byte","value":0}}"#.to_owned())
    );
    assert_eq!(
        flipped("minecraft:stone_button", r#"{"button_pressed_bit":false}"#),
        Some(r#"{"button_pressed_bit":true}"#.to_owned())
    );
    assert_eq!(
        flipped("minecraft:stone_button", r#"{"button_pressed_bit":true}"#),
        None
    );
    assert_eq!(flipped("minecraft:wooden_door", r#"{"open_bit":0}"#), None);
    assert_eq!(
        flipped("minecraft:iron_trapdoor", r#"{"open_bit":0}"#),
        None
    );
}

/// Adventure uses doors and containers but cannot place; each ability gates only its own use.
#[test]
fn interaction_and_placement_follow_their_own_abilities() {
    let block = verified(network_item(2, 77));
    let adventure = GameModeCapabilities::for_mode(PlayerGameMode::Adventure);
    let resolve = |clicked: &str, caps: &GameModeCapabilities| {
        LocalUse::resolve(
            &block,
            [2, 63, 0],
            1,
            &surroundings(clicked, "minecraft:air"),
            caps,
        )
    };
    assert_eq!(
        resolve("minecraft:wooden_door", &adventure),
        LocalUse::Interact
    );
    assert_eq!(resolve("minecraft:chest", &adventure), LocalUse::Interact);
    assert_eq!(resolve("minecraft:stone", &adventure), LocalUse::Nothing);
    assert!(adventure.can_use_blocks());
    let no_switches = GameModeCapabilities {
        can_use_switches: false,
        ..GameModeCapabilities::for_mode(PlayerGameMode::Survival)
    };
    assert_eq!(
        resolve("minecraft:stone_button", &no_switches),
        LocalUse::Place
    );
    assert_eq!(
        resolve("minecraft:barrel", &no_switches),
        LocalUse::Interact
    );
    let mine_only = GameModeCapabilities {
        can_build: false,
        ..adventure
    };
    assert_eq!(resolve("minecraft:stone", &mine_only), LocalUse::Nothing);
}

#[test]
fn successful_uses_swing_before_their_always_sent_transaction() {
    let observed = crate::interaction_authority::FrozenBlockObservation::fixture(
        [2, 63, 0],
        1,
        verified(network_item(2, 77)),
    );
    let kinds = |local_use| {
        use_packets(
            (&observed, observed.target.runtime_id),
            None,
            [0.5, 65.62, 0.5],
            ItemUseTrigger::PlayerInput,
            local_use,
            None,
            None,
            42,
            |_| true,
            101,
        )
        .iter()
        .map(|packet| format!("{:?}", packet.kind()))
        .collect::<Vec<_>>()
    };
    assert_eq!(
        kinds(LocalUse::Place),
        ["AnimatePacket", "InventoryTransactionPacket"]
    );
    assert_eq!(
        kinds(LocalUse::Interact),
        ["AnimatePacket", "InventoryTransactionPacket"]
    );
    assert_eq!(kinds(LocalUse::Nothing), ["InventoryTransactionPacket"]);
    let guarded = use_packets(
        (&observed, observed.target.runtime_id),
        None,
        [0.5, 65.62, 0.5],
        ItemUseTrigger::SimulationTick,
        LocalUse::Place,
        None,
        None,
        42,
        |_| false,
        101,
    );
    assert_eq!(
        guarded.len(),
        1,
        "the half-swing guard suppresses the animation only"
    );
}

#[test]
fn a_position_authority_change_revokes_the_press_but_preserves_repeat_timing() {
    let mut runtime = BlockUseRuntime::default();
    runtime.synchronize((
        SessionGeneration::new(7),
        PositionAuthorityGeneration::new(0),
    ));
    runtime.latched_press = true;
    runtime.last_use = Some(Duration::from_millis(900));
    runtime.synchronize((
        SessionGeneration::new(7),
        PositionAuthorityGeneration::new(1),
    ));
    assert_eq!(runtime.due(false, 1, clock(1_000, 0.0)), None);
    assert_eq!(runtime.last_use, Some(Duration::from_millis(900)));
    assert_eq!(runtime.due(true, 1, clock(1_000, 0.0)), None);
}

#[test]
fn review_quick_use_press_survives_release_before_the_next_tick() {
    let mut runtime = BlockUseRuntime::default();
    assert!(runtime.observe_use(true, true, false, true));
    assert!(runtime.observe_use(false, false, false, true));
    assert!(runtime.due(false, 1, clock(1000, 0.0)).is_some());
}

#[test]
fn review_refused_use_preserves_the_press_and_success_schedule() {
    let mut runtime = BlockUseRuntime::default();
    runtime.observe_use(true, true, false, true);
    assert!(!runtime.admit(
        ItemUseTrigger::PlayerInput,
        Duration::from_millis(1000),
        1,
        LocalUse::Interact,
        true,
        clock(1000, 0.0),
        false
    ));
    assert!(runtime.due(false, 2, clock(1001, 0.0)).is_some());
    assert_eq!(runtime.last_use, None);
    assert!(!runtime.interacted_at(1));
}

/// Successful repeats alone do not establish an adjacent placement line.
#[test]
fn unlined_repeats_keep_the_initial_delay() {
    let mut runtime = BlockUseRuntime::default();
    runtime.intention.record(
        false,
        [0, 63, 0],
        LocalUse::Place,
        true,
        false,
        [0.5, 64.0, 0.5],
    );
    runtime.record(
        ItemUseTrigger::PlayerInput,
        Duration::from_millis(1000),
        1,
        LocalUse::Place,
        false,
        clock(1000, 0.0),
    );
    runtime.intention.record(
        true,
        [5, 63, 0],
        LocalUse::Place,
        true,
        false,
        [5.5, 64.0, 0.5],
    );
    runtime.record(
        ItemUseTrigger::SimulationTick,
        Duration::from_millis(1300),
        8,
        LocalUse::Place,
        false,
        clock(1350, 0.0),
    );
    assert_eq!(runtime.due(true, 13, clock(1551, 0.0)), None);
}

/// A successful hold starts once, before its swing and click-block transaction.
#[test]
fn first_success_starts_before_swing_and_repeat_keeps_only_transaction() {
    let observed = crate::interaction_authority::FrozenBlockObservation::fixture(
        [2, 63, 0],
        3,
        verified(network_item(2, 77)),
    );
    let kinds = |start, trigger| {
        use_packets(
            (&observed, 9),
            None,
            [2.5, 65.62, 0.5],
            trigger,
            LocalUse::Place,
            start,
            None,
            42,
            |_| true,
            1,
        )
        .iter()
        .map(|packet| format!("{:?}", packet.kind()))
        .collect::<Vec<_>>()
    };
    assert_eq!(
        kinds(Some([2, 63, 1]), ItemUseTrigger::PlayerInput),
        [
            "PlayerActionPacket",
            "AnimatePacket",
            "InventoryTransactionPacket"
        ]
    );
    assert_eq!(
        kinds(None, ItemUseTrigger::SimulationTick),
        ["AnimatePacket", "InventoryTransactionPacket"]
    );
    let failed = use_packets(
        (&observed, 9),
        None,
        [2.5, 65.62, 0.5],
        ItemUseTrigger::SimulationTick,
        LocalUse::Nothing,
        Some([2, 63, 1]),
        None,
        42,
        |_| true,
        2,
    );
    assert_eq!(failed.len(), 1);
    assert_eq!(
        format!("{:?}", failed[0].kind()),
        "InventoryTransactionPacket"
    );
}

/// Block interactions repeat for any non-bucket hand and preserve their prediction and swing.
#[test]
fn held_block_uses_repeat_for_any_hand() {
    let empty = verified(NetworkItemStack::empty());
    let tool = verified(network_item(2, 0));
    let block = verified(network_item(2, 77));
    let clicked = block_fact("minecraft:chest");
    for item in [&empty, &tool] {
        assert!(super::repeats_while_held(
            item,
            false,
            LocalUse::Interact,
            clicked,
            Default::default()
        ));
        assert!(!super::repeats_while_held(
            item,
            true,
            LocalUse::Interact,
            clicked,
            Default::default()
        ));
    }
    assert!(super::repeats_while_held(
        &block,
        false,
        LocalUse::Nothing,
        clicked,
        Default::default()
    ));
    let observed =
        crate::interaction_authority::FrozenBlockObservation::fixture([2, 63, 0], 3, empty);
    let packets = use_packets(
        (&observed, 9),
        None,
        [2.5, 65.62, 0.5],
        ItemUseTrigger::SimulationTick,
        LocalUse::Interact,
        None,
        None,
        42,
        |_| true,
        5,
    );
    assert_eq!(packets.len(), 2);
    assert_eq!(format!("{:?}", packets[0].kind()), "AnimatePacket");
    let mut decoded = protocol::decode_batch(protocol::encode(&packets[0]).unwrap()).unwrap();
    let Some(protocol::WorldEvent::ItemActor(protocol::ItemActorEvent::Action(swing))) =
        protocol::into_world_event(decoded.remove(0), 0).unwrap()
    else {
        panic!("expected swing");
    };
    assert_eq!(&*swing.actor_runtime_ids, &[42]);
    assert_eq!(swing.kind, protocol::ActorActionKind::SwingArm);
    assert_eq!(swing.data, 0.0);
    assert_eq!(swing.swing_source.as_deref(), Some("interact"));
    let envelope = protocol::test_support::transactions::observe_transaction(&packets[1]).unwrap();
    assert_eq!(envelope.legacy_request_id, 0);
    assert_eq!(envelope.legacy_set_slots, None);
    assert!(envelope.actions.is_empty());
    let transaction = envelope.item_use().unwrap();
    assert_eq!(
        transaction.action,
        protocol::test_support::transactions::ItemUseAction::ClickBlock
    );
    assert_eq!(transaction.trigger, Some(ItemUseTrigger::SimulationTick));
    assert!(transaction.predicted_success);
    assert_eq!(
        (transaction.position, transaction.face, transaction.slot),
        ([2, 63, 0], 3, 2)
    );
    assert_eq!(transaction.item.network_id, 0);
    assert_eq!(transaction.item.count, 0);
    assert_eq!(transaction.item.stack_network_id, None);
    assert_eq!(transaction.from_position, [2.5, 65.62, 0.5]);
    assert_eq!(transaction.target_block_id, 9);
    assert_eq!(transaction.click_position, [0.5, 1.0, 0.5]);
    assert!(!transaction.cooldown_active);
}

/// Unknown item-specific successes must not be retried on a failed-prediction clock.
#[test]
fn failed_held_repeats_require_a_known_passive_crop_hand() {
    use assets::facts::ItemTraits;

    let empty = verified(NetworkItemStack::empty());
    let item = verified(network_item(2, 0));
    let crop = block_fact("minecraft:wheat");
    let soil = block_fact("minecraft:dirt");
    assert!(super::repeats_while_held(
        &empty,
        false,
        LocalUse::Nothing,
        crop,
        Default::default()
    ));
    for traits in [ItemTraits::HOE, ItemTraits::PICKAXE] {
        assert!(super::repeats_while_held(
            &item,
            false,
            LocalUse::Nothing,
            crop,
            traits
        ));
        assert!(!super::repeats_while_held(
            &item,
            false,
            LocalUse::Nothing,
            soil,
            traits
        ));
        assert!(!super::repeats_while_held(
            &item,
            true,
            LocalUse::Nothing,
            crop,
            traits
        ));
    }
    assert!(!super::repeats_while_held(
        &item,
        false,
        LocalUse::Nothing,
        crop,
        Default::default()
    ));
}

/// A non-block item resolves to placement only by planting, which repeats like any item use.
#[test]
fn held_seed_planting_repeats_unless_the_item_is_a_bucket() {
    let seeds = verified(network_item(2, 0));
    let soil = block_fact("minecraft:farmland");
    assert!(super::repeats_while_held(
        &seeds,
        false,
        LocalUse::Place,
        soil,
        Default::default()
    ));
    assert!(!super::repeats_while_held(
        &seeds,
        true,
        LocalUse::Place,
        soil,
        Default::default()
    ));
    assert!(!super::repeats_while_held(
        &seeds,
        false,
        LocalUse::Nothing,
        soil,
        Default::default()
    ));
}

/// Orientation caching applies to placement-direction states, not pillar axes.
#[test]
fn orientation_sensitive_states_preserve_the_original_world_hit() {
    assert!(super::orientation_sensitive(block_fact(
        "minecraft:wooden_door"
    )));
    assert!(super::orientation_sensitive(block_fact(
        "minecraft:oak_stairs"
    )));
    assert!(!super::orientation_sensitive(block_fact(
        "minecraft:oak_log"
    )));
    let mut intention = super::BuildIntention::default();
    intention.record(
        false,
        [0, 63, 0],
        LocalUse::Place,
        true,
        false,
        [0.75, 64.0, 0.25],
    );
    intention.record(
        true,
        [1, 63, 0],
        LocalUse::Place,
        true,
        false,
        [1.5, 64.0, 0.5],
    );
    assert_eq!(intention.first_world_hit(), Some([0.75, 64.0, 0.25]));
}

#[test]
fn a_newly_placed_cell_is_not_reinterpreted_as_an_interaction() {
    let mut intention = super::BuildIntention::default();
    intention.record(
        false,
        [4, 64, -2],
        LocalUse::Place,
        true,
        false,
        [4.5, 65.0, -1.5],
    );
    assert!(intention.suppress_post_place_interaction([4, 64, -2]));
    assert!(!intention.suppress_post_place_interaction([4, 64, -1]));
    intention.record(
        true,
        [4, 64, -2],
        LocalUse::Interact,
        false,
        false,
        [4.5, 65.0, -1.5],
    );
    assert!(!intention.suppress_post_place_interaction([4, 64, -2]));
}

#[test]
fn held_orientation_uses_compiled_attachment_and_rail_facts() {
    for name in ["minecraft:lever", "minecraft:rail", "minecraft:resin_clump"] {
        assert!(super::orientation_sensitive(block_fact(name)), "{name}");
    }
}

#[test]
fn adventure_held_repeats_keep_the_noncreative_floor() {
    let mut runtime = BlockUseRuntime::default();
    let mut clock = RepeatClock::for_game_mode(
        Duration::from_millis(1_000),
        false,
        20.0,
        Some(PlayerGameMode::Adventure),
    );
    runtime.record(
        ItemUseTrigger::PlayerInput,
        Duration::from_millis(1_000),
        1,
        LocalUse::Place,
        false,
        clock,
    );
    clock.now = Duration::from_millis(1_050);
    assert_eq!(runtime.due(true, 2, clock), None);
    clock.now = Duration::from_millis(1_100);
    assert_eq!(runtime.due(true, 3, clock), None);
    clock.now = Duration::from_millis(1_150);
    assert_eq!(
        runtime.due(true, 4, clock),
        Some((ItemUseTrigger::SimulationTick, Duration::from_millis(1_100)))
    );
}

/// Only an actor that offers nothing and allows it leaves the press to item use, and only a
/// successful interaction starts the repeat delay.
#[test]
fn an_actor_use_hands_the_press_on_only_when_the_held_item_may_be_used() {
    use client_world::ActorUseOutcome::{Blocked, Interacts, UsesItem};
    for (outcome, local_use, consumed) in [
        (Interacts, LocalUse::Interact, true),
        (UsesItem, LocalUse::Nothing, false),
        (Blocked, LocalUse::Nothing, true),
    ] {
        assert_eq!(LocalUse::for_actor(outcome), local_use, "{outcome:?}");
        let mut runtime = BlockUseRuntime::default();
        let clock = clock(1_000, 0.0);
        assert!(runtime.admit(
            ItemUseTrigger::PlayerInput,
            Duration::from_millis(1_000),
            1,
            LocalUse::for_actor(outcome),
            outcome.takes_press(),
            clock,
            true
        ));
        assert_eq!(runtime.press_consumed(), consumed, "{outcome:?}");
        assert_eq!(runtime.suppresses_held_pose(), consumed, "{outcome:?}");
        assert!(!runtime.press_pending());
        assert_eq!(
            runtime.interacted_at(1),
            outcome == Interacts,
            "{outcome:?}"
        );
    }
}

#[test]
fn placement_obstruction_rounds_world_faces_before_comparing() {
    let actor = ([8_388_608.0, 0.0, 0.0], [8_388_609.0, 1.0, 1.0]);
    let local_shape = ([0.6, 0.0, 0.0], [1.0, 1.0, 1.0]);
    assert!(!super::overlaps([8_388_608, 0, 0], local_shape, actor));
    assert!(super::overlaps([8_388_608, 0, 0], super::FULL_CELL, actor));
}

#[test]
fn a_finger_pick_is_trimmed_by_its_intercept() {
    let reach = crate::mining::survival_reach(protocol::PlayerInputMode::Touch);
    let mut observed = crate::interaction_authority::FrozenBlockObservation::fixture(
        [2, 71, 6],
        0,
        verified(network_item(5, 1)),
    );
    observed.target.hit_world = [2.0, 71.62, 6.0];
    let position = [0.0, 71.62, 0.0];
    assert!(!observed.in_pick_range(position, reach));
    observed.ray.freeform = true;
    assert!(observed.in_pick_range(position, reach));
}

#[test]
fn offhand_placement_keeps_the_failed_main_click_and_sends_one_delta() {
    use protocol::test_support::transactions::observe_transaction;
    let mut observed = crate::interaction_authority::FrozenBlockObservation::fixture(
        [2, 63, 0],
        1,
        verified(network_item(2, 77)),
    );
    observed.selection.slot = 3;
    let mut main = observed.clone();
    main.selection.item = verified(network_item(9, 0));
    main.target.position = [2, 62, 0];
    let request = protocol::next_legacy_request_id().unwrap();
    let change =
        super::HeldPlacementInventory::default().prepare_change(&observed.selection, request);
    let packets = use_packets(
        (&observed, 9),
        Some((&main, 8)),
        [0.5, 65.62, 0.5],
        ItemUseTrigger::PlayerInput,
        LocalUse::Place,
        None,
        Some(change),
        42,
        |_| true,
        101,
    );
    assert_eq!(packets.len(), 3);
    let first = observe_transaction(&packets[0]).unwrap();
    let last = observe_transaction(&packets[2]).unwrap();
    let a = first.item_use().unwrap();
    let b = last.item_use().unwrap();
    assert_eq!(
        (a.slot, a.item.network_id, a.predicted_success),
        (3, 9, false)
    );
    assert_eq!(
        (b.slot, b.item.network_id, b.predicted_success),
        (0, 2, true)
    );
    assert_eq!((a.position, a.target_block_id), ([2, 62, 0], 8));
    assert_eq!((b.position, b.target_block_id), ([2, 63, 0], 9));
    assert_eq!(a.click_position, b.click_position);
    assert!(first.actions.is_empty());
    assert_eq!(last.actions.len(), 1);
    assert_eq!(
        last.actions[0].container_id,
        Some(protocol::OFFHAND_WINDOW_ID as i8)
    );
}

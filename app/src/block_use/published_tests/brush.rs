//! A brush used on a block keeps brushing while Use is held and releases with the button.
use super::*;
use protocol::ItemUseTrigger;

const BRUSH: i32 = 15001;
const USE_BUTTON: u8 = 2;
const FRAME: Duration = Duration::from_millis(50);
const EYE: [f32; 3] = [4.5, 2.620_01, 8.32];
/// The floor cell the fixture's camera ray lands on.
const FLOOR: [i32; 3] = [4, 0, 7];

/// The camera rotation whose ray lands on [`FLOOR`].
fn floor_aim() -> Quat {
    Quat::from_rotation_x(-0.9601)
}

/// The stone floor fixture holding one brush, looking down at the floor. Server
/// components, when given, register the brush as a data-driven item.
fn brush_fixture(
    components: Option<protocol::ItemComponents>,
) -> (World, client_session::CapturedPackets) {
    let (mut world, captured) = floor_fixture(EYE, floor_aim());
    let data_driven = components.is_some();
    let registry = protocol::ItemRegistryEvent {
        entries: [protocol::ItemRegistryEntry {
            identifier: assets::facts::BRUSH_IDENTIFIER.into(),
            network_id: BRUSH,
            component_based: data_driven,
            version: if data_driven {
                protocol::ItemRegistryVersion::DataDriven
            } else {
                protocol::ItemRegistryVersion::Legacy
            },
            component_digest: [0; 32],
            negotiated_max_stack_size: Some(1),
            canonical_empty_component_data: !data_driven,
            item_tags: [].into(),
            components: components.map(std::sync::Arc::new),
        }]
        .into(),
    };
    assert!(
        world
            .resource_mut::<session_world::ClientWorld>()
            .stream_mut()
            .unwrap()
            .seed_item_registry(registry.clone())
    );
    world.resource_scope(|world, mut ui: Mut<UiRuntimeResource>| {
        let mut player = world.resource_mut::<client_state::PlayerRuntime>();
        let mut stack = player.selected_stack().unwrap().clone();
        stack.network_id = BRUSH;
        stack.block_runtime_id = 0;
        stack.count = 1;
        let ledger = ui.inventory_ledger_mut(&mut player);
        ledger.apply_registry(&registry);
        ledger.apply(&InventoryEvent::Slot(InventorySlotEvent {
            identity: SlotIdentity {
                container: ContainerIdentity {
                    window_id: Some(0),
                    slot_type: None,
                    dynamic_id: None,
                },
                slot: 0,
            },
            stack,
            storage_item: None,
        }));
    });
    world.init_resource::<client_presentation::aim_assist::AimAssistFrame>();
    world.init_resource::<client_presentation::camera::ServerCameraView>();
    (world, captured)
}

/// What the server received during one frame.
#[derive(Debug, Default, PartialEq)]
struct Sent {
    swings: usize,
    uses: Vec<(Option<ItemUseTrigger>, [i32; 3], bool)>,
    releases: usize,
    actors: usize,
    /// Whether the frame's simulated tick reports that an item use started.
    started_using: bool,
}

/// Runs one 50 ms frame with Use held or released in the client's frame order: block use,
/// the item-use reconciliation before the tick, the tick, then item use.
fn step(
    world: &mut World,
    router: &mut crate::semantic_controls::SemanticInputRuntime,
    captured: &mut client_session::CapturedPackets,
    held: bool,
) -> Sent {
    let buttons = if held { vec![USE_BUTTON] } else { Vec::new() };
    hold_fixed_ray(world, router, Vec::new(), buttons);
    run_frame(world, captured)
}

/// Runs the frame [`step`] describes on input that is already routed.
fn run_frame(world: &mut World, captured: &mut client_session::CapturedPackets) -> Sent {
    world.resource_mut::<Time<Real>>().advance_by(FRAME);
    world.run_system_cached(produce_block_use).unwrap();
    world
        .run_system_cached(crate::item_use::adopt_server_item_use)
        .unwrap();
    world
        .run_system_cached(crate::movement::advance_local_physics)
        .unwrap();
    let started_using = world
        .resource::<MovementTicker>()
        .pending_snapshots()
        .iter()
        .any(|sample| {
            sample.flags.bits() & protocol::PlayerInputFlags::START_USING_ITEM.bits() != 0
        });
    produce_air_use(world);
    let packets = captured.drain();
    let transactions = packets
        .iter()
        .filter_map(protocol::test_support::transactions::observe_transaction)
        .collect::<Vec<_>>();
    Sent {
        swings: packets
            .iter()
            .filter(|packet| format!("{:?}", packet.kind()) == "AnimatePacket")
            .count(),
        uses: transactions
            .iter()
            .filter_map(|transaction| transaction.item_use())
            .map(|tx| (tx.trigger, tx.position, tx.predicted_success))
            .collect(),
        releases: transactions
            .iter()
            .filter(|transaction| transaction.release().is_some())
            .count(),
        actors: transactions
            .iter()
            .filter(|transaction| transaction.actor_use().is_some())
            .count(),
        started_using,
    }
}

/// Spends the reanchor's discarded first elapsed time so frames simulate ticks.
fn settle(world: &mut World, router: &mut crate::semantic_controls::SemanticInputRuntime) {
    hold_fixed_ray(world, router, Vec::new(), Vec::new());
    world
        .resource_mut::<Time<Real>>()
        .advance_by(Duration::ZERO);
    world
        .run_system_cached(crate::movement::advance_local_physics)
        .unwrap();
}

fn using(world: &World) -> bool {
    world
        .resource::<client_interaction::item_use::ItemUseRuntime>()
        .is_using()
}

/// Vanilla's brush succeeds on any block: the press predicts success without a swing and
/// starts using the brush, the held button repeats the use on the block, and button-up
/// sends the release that ends the use.
#[test]
fn holding_use_with_a_brush_brushes_until_the_button_comes_up() {
    let (mut world, mut captured) = brush_fixture(None);
    let mut router = crate::semantic_controls::SemanticInputRuntime::default();
    settle(&mut world, &mut router);

    let press = step(&mut world, &mut router, &mut captured, true);
    assert_eq!(
        press,
        Sent {
            swings: 0,
            uses: vec![(Some(ItemUseTrigger::PlayerInput), FLOOR, true)],
            releases: 0,
            actors: 0,
            started_using: true,
        }
    );
    assert!(
        using(&world),
        "the brush's use on the block starts using it"
    );

    let mut repeats = Vec::new();
    for _ in 0..10 {
        let sent = step(&mut world, &mut router, &mut captured, true);
        assert_eq!(
            (sent.swings, sent.releases, sent.started_using),
            (0, 0, false),
            "{sent:?}"
        );
        repeats.extend(sent.uses);
        assert!(using(&world));
    }
    assert!(repeats.len() >= 2, "held use repeats: {repeats:?}");
    assert!(
        repeats
            .iter()
            .all(|repeat| *repeat == (Some(ItemUseTrigger::SimulationTick), FLOOR, true)),
        "{repeats:?}"
    );

    let release = step(&mut world, &mut router, &mut captured, false);
    assert_eq!(release.releases, 1, "{release:?}");
    assert!(!using(&world));
}

/// Allow and deny blocks gate block edits, not item use, so a brush still brushes a block
/// in a column a deny block protects.
#[test]
fn a_deny_block_does_not_stop_brushing() {
    let (mut world, mut captured) = brush_fixture(None);
    set_blocks(&mut world, EYE, &[(FLOOR, "minecraft:deny")]);
    let mut router = crate::semantic_controls::SemanticInputRuntime::default();
    settle(&mut world, &mut router);

    let press = step(&mut world, &mut router, &mut captured, true);
    assert_eq!(
        press.uses,
        vec![(Some(ItemUseTrigger::PlayerInput), FLOOR, true)],
        "{press:?}"
    );
    assert!(using(&world));
}

/// A brush that reaches a block while Use is already held starts its use on that build's
/// tick, before physics simulates it, so that tick's input reports the start.
#[test]
fn a_held_brush_reaching_a_block_starts_its_use_on_the_build_tick() {
    let (mut world, mut captured) = brush_fixture(None);
    let mut router = crate::semantic_controls::SemanticInputRuntime::default();
    settle(&mut world, &mut router);
    let eye = Vec3::from_array(EYE);
    let sky = frame_origin(&world, eye, Quat::IDENTITY);
    let floor = frame_origin(&world, eye, floor_aim());

    retain_pick(&mut world, &sky);
    let press = step(&mut world, &mut router, &mut captured, true);
    assert!(!press.started_using, "{press:?}");
    assert!(!using(&world), "a brush has no use in the air");

    retain_pick(&mut world, &floor);
    let mut frames = Vec::new();
    while frames.len() < 10 {
        let sent = step(&mut world, &mut router, &mut captured, true);
        let reached = !sent.uses.is_empty();
        frames.push(sent);
        if reached {
            break;
        }
        assert!(!using(&world), "{frames:?}");
    }
    let reached = frames.last().unwrap();
    assert_eq!(
        *reached,
        Sent {
            swings: 0,
            uses: vec![(Some(ItemUseTrigger::SimulationTick), FLOOR, true)],
            releases: 0,
            actors: 0,
            started_using: true,
        },
        "{frames:?}"
    );
    assert!(using(&world));
}

/// Using a brush on a block starts its category cooldown.
#[test]
fn a_brush_use_on_a_block_starts_its_item_category_cooldown() {
    let (mut world, mut captured) = brush_fixture(Some(protocol::ItemComponents {
        use_cooldown: Some(protocol::ItemUseCooldown {
            category: "fixture:brush".into(),
            ticks: 9,
        }),
        ..Default::default()
    }));
    let cooldown = world
        .resource::<session_world::ClientWorld>()
        .stream()
        .unwrap()
        .authority()
        .item_use_profile(BRUSH)
        .cooldown
        .unwrap();
    let mut router = crate::semantic_controls::SemanticInputRuntime::default();
    settle(&mut world, &mut router);
    let tick = world
        .resource::<MovementTicker>()
        .build_action_state()
        .unwrap()
        .tick
        .saturating_add(1);

    let press = step(&mut world, &mut router, &mut captured, true);
    assert_eq!(
        press.uses,
        vec![(Some(ItemUseTrigger::PlayerInput), FLOOR, true)]
    );
    let runtime = world.resource::<client_interaction::item_use::ItemUseRuntime>();
    assert!(!runtime.cooldown_ready(cooldown, tick + 8));
    assert!(runtime.cooldown_ready(cooldown, tick + 9));
}

/// Brush strokes the local player's uses on blocks have drawn dust for so far.
fn dust_strokes(world: &World) -> Vec<crate::particles::LocalBrushDust> {
    world
        .resource::<Messages<crate::particles::LocalBrushDust>>()
        .iter_current_update_messages()
        .copied()
        .collect()
}

/// Vanilla's client draws brush dust from the brush's use on a block: the press draws it
/// on the brushed block's hit face, and held repeats draw it again only once its effects
/// cooldown of more than eight ticks has passed.
#[test]
fn held_brushing_sweeps_dust_off_the_block_once_per_effects_cooldown() {
    let (mut world, mut captured) = brush_fixture(None);
    let mut router = crate::semantic_controls::SemanticInputRuntime::default();
    settle(&mut world, &mut router);

    let mut uses = 0;
    let mut dusty_frames = Vec::new();
    for frame in 0..24 {
        let before = dust_strokes(&world).len();
        uses += step(&mut world, &mut router, &mut captured, true)
            .uses
            .len();
        if dust_strokes(&world).len() > before {
            dusty_frames.push(frame);
        }
    }
    let strokes = dust_strokes(&world);
    assert_eq!(dusty_frames.first(), Some(&0), "the press draws dust");
    assert!(strokes.len() >= 2, "held brushing draws dust again");
    assert!(
        strokes.len() < uses,
        "{} strokes for {uses} uses",
        strokes.len()
    );
    assert!(
        dusty_frames.windows(2).all(|pair| pair[1] - pair[0] > 8),
        "{dusty_frames:?}"
    );
    for stroke in &strokes {
        assert_eq!((stroke.block, stroke.face), (FLOOR, 1));
        assert_eq!(stroke.runtime_id, strokes[0].runtime_id);
        assert_eq!(stroke.relative_hit[1], 1.0);
    }
}

/// Runs one frame of desktop input: these Use edges in order.
fn desktop_step(
    world: &mut World,
    router: &mut crate::semantic_controls::SemanticInputRuntime,
    captured: &mut client_session::CapturedPackets,
    edges: &[bool],
) -> Sent {
    let mut events = semantic_input::DesktopEvents::default();
    for &pressed in edges {
        events.push(semantic_input::DesktopEvent::Button {
            control: semantic_input::PhysicalControl::MouseButton(USE_BUTTON),
            pressed,
            modifiers: Default::default(),
        });
    }
    let snapshot = router
        .route_and_finalize(semantic_input::DeviceFrame {
            desktop_events: Some(events),
            keyboard_mouse: Some(Default::default()),
            ..Default::default()
        })
        .unwrap();
    world.insert_resource(client_state::SemanticInputSnapshot(
        semantic_input::finalized::FinalizedInput::from_finalized(snapshot),
    ));
    publish_fixed_pick(world);
    run_frame(world, captured)
}

/// Replaces the server's say on whether the player may use doors and switches.
fn permit_switches(world: &mut World, permitted: bool) {
    use client_world::game_mode_capabilities::{ability_bit::DOORS_AND_SWITCHES, ability_layer};
    let mut player = world.resource_mut::<client_state::PlayerRuntime>();
    player.facts.bind_local_abilities(7, 1, 1, true);
    let layer = protocol::AbilityLayerEvidence {
        layer_type: ability_layer::BASE as u16,
        abilities: DOORS_AND_SWITCHES,
        values: if permitted { DOORS_AND_SWITCHES } else { 0 },
        fly_speed_bits: 0,
        vertical_fly_speed_bits: 0,
        walk_speed_bits: 0,
    };
    let update = protocol::AbilitiesUpdate {
        actor_unique_id: 1,
        player_permission: 0,
        command_permission: 0,
        layers: protocol::AbilityLayersEvidence::Received(vec![layer].into()),
    };
    player.facts.apply_local_abilities(7, 1, 1, update);
    let caps = player.facts.game_mode_capabilities().unwrap();
    assert_eq!((caps.can_use_switches, caps.can_build), (permitted, true));
}

/// A tap on a block while a server release waits brushes that block once the release is out, even
/// though the button is up again by then. It never reaches another item, block or actor, nor
/// turns into the block's own use.
#[test]
fn a_tap_behind_a_waiting_server_release_brushes_only_its_own_block() {
    type Change = fn(&mut World);
    const LEVER: &str = "lever becoming usable";
    let changes: [(&str, Change); 7] = [
        ("nothing", |_| {}),
        ("slot", |world| {
            world
                .run_system_cached_with(crate::hotbar::ordered::select, Action::Hotbar2)
                .unwrap();
            // The next tick announces the slot, which verifies its item.
            let announced = world
                .run_system_cached(crate::hotbar::ordered::flush_existing)
                .unwrap();
            assert!(announced);
        }),
        ("aim at another block", |world| {
            let aim = Quat::from_rotation_x(-0.75);
            let origin = frame_origin(world, Vec3::from_array(EYE), aim);
            retain_pick(world, &origin);
        }),
        ("actor in front", |world| {
            let kind = protocol::ActorKind::Entity {
                identifier: "minecraft:villager_v2".into(),
            };
            actor_use_tests::spawn_without_pick(world, 7.3, kind);
        }),
        ("crafting table instead", |world| {
            set_blocks(world, EYE, &[(FLOOR, "minecraft:crafting_table")]);
        }),
        ("jukebox instead", |world| {
            set_blocks(world, EYE, &[(FLOOR, "minecraft:jukebox")]);
        }),
        (LEVER, |world| permit_switches(world, true)),
    ];
    let mut wrong = Vec::new();
    for (name, change) in changes {
        let (mut world, mut captured) = brush_fixture(None);
        if name == LEVER {
            let above_floor = [FLOOR[0], FLOOR[1] + 1, FLOOR[2]];
            set_blocks(&mut world, EYE, &[(above_floor, "minecraft:lever")]);
            permit_switches(&mut world, false);
        }
        world.init_resource::<crate::melee::MeleeTarget>();
        world.init_resource::<client_state::GameplayScreenControls>();
        world.resource_scope(|world, mut ui: Mut<UiRuntimeResource>| {
            let mut player = world.resource_mut::<client_state::PlayerRuntime>();
            ui.publish_local_runtime_id(&mut player, 7, 42).unwrap();
        });
        item_use_tests::set_air_stack(&mut world, 1, BRUSH, 1, [].into());
        let mut router = crate::semantic_controls::SemanticInputRuntime::default();
        settle(&mut world, &mut router);
        step(&mut world, &mut router, &mut captured, true);
        assert!(using(&world));
        let held = client_interaction::block_use::verified_use_selection(
            world.resource::<client_state::PlayerRuntime>(),
            world.resource::<UiRuntimeResource>(),
        )
        .unwrap();
        world
            .resource_mut::<client_interaction::item_use::ItemUseRuntime>()
            .receive_server_release(1, &held.into());
        assert!(!using(&world));

        let edges = [false, true, false];
        let waiting = desktop_step(&mut world, &mut router, &mut captured, &edges);
        assert_eq!(waiting, Sent::default(), "{name}");
        assert!(
            world.resource::<BlockUseRuntime>().press_pending(),
            "{name}"
        );

        change(&mut world);
        world.resource_scope(
            |world, mut item_use: Mut<client_interaction::item_use::ItemUseRuntime>| {
                let mut physics =
                    world.resource_mut::<client_interaction::movement::LocalPhysicsController>();
                assert!(item_use.settle_server_release(1, &mut physics).is_some());
            },
        );
        let mut sent = Sent::default();
        for _ in 0..3 {
            let frame = desktop_step(&mut world, &mut router, &mut captured, &[]);
            sent.swings += frame.swings;
            sent.started_using |= frame.started_using;
            sent.uses.extend(frame.uses);
            sent.releases += frame.releases;
            sent.actors += frame.actors;
        }
        let expected = if name == "nothing" {
            Sent {
                uses: vec![(Some(ItemUseTrigger::PlayerInput), FLOOR, true)],
                releases: 1,
                started_using: true,
                ..Sent::default()
            }
        } else {
            Sent::default()
        };
        assert!(!using(&world), "{name}");
        if sent != expected || world.resource::<BlockUseRuntime>().press_pending() {
            wrong.push((name, sent));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

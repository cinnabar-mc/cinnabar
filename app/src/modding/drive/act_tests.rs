//! A granted mod's use tap reaches the ordinary use dispatch as a physical tap would.

use super::super::{
    ModRuntime, gameplay, interaction, mod_frame_drive, pointer, registration::HostMetadata,
};
use crate::{
    block_use::{produce_block_use, published_tests as fixtures},
    hotbar::flush_hotbar_selection,
    movement::advance_local_physics,
};
use bevy::{
    input::{
        keyboard::KeyboardInput,
        mouse::{MouseButtonInput, MouseWheel},
    },
    prelude::*,
    window::{CursorGrabMode, CursorOptions, PrimaryWindow},
};
use client_presentation::{
    camera::FlyCameraUpdateSet,
    environment::{WeatherState, WorldClock, bind_session_generation},
};
use client_session::CapturedPackets;
use client_shell::ui_resources::{UiPresentationResource, UiRuntimeResource};
use client_state::{ClientFrameSet, ModCameraInputSet, SemanticInputSnapshot};
use mod_host::{ModGrants, ModHost};
use protocol::{
    ContainerIdentity, InventoryEvent, InventorySlotEvent, SlotIdentity,
    test_support::transactions::{ItemUseAction, ItemUseObservation, observe_transaction},
};
use semantic_input::{
    DesktopEvent, DesktopEvents, DeviceFrame, KeyboardMouseFrame, PhysicalControl,
    finalized::FinalizedInput,
};
use std::{path::Path, time::Duration};

const START: [f32; 3] = [4.5, 2.620_01, 8.32];
const ADDRESS: Option<&str> = Some("play.example.test");
/// Forward's key code in the default bindings.
const FORWARD: u16 = 0x1a;
/// The right mouse button, bound to use.
const USE: u8 = 2;

/// A guest that requests a tap on every frame and traps when it is refused.
fn tapping_host(connection: u64) -> ModHost {
    let (name, version) = include_str!("../../../../crates/mod-api/wit/extension.wit")
        .lines()
        .next()
        .unwrap()
        .trim_start_matches("package ")
        .trim_end_matches(';')
        .split_once('@')
        .unwrap();
    let guest = format!(
        r#"(component
  (import "{name}/act@{version}" (instance $act
    (export "use-item" (func (result (result (error string)))))))
  (alias export $act "use-item" (func $use))
  (core module $memory-module
    (memory (export "memory") 1)
    (func (export "realloc") (param i32 i32 i32 i32) (result i32) i32.const 4096))
  (core instance $mem (instantiate $memory-module))
  (alias core export $mem "memory" (core memory $memory))
  (alias core export $mem "realloc" (core func $realloc))
  (core func $lower-use (canon lower (func $use) (memory $memory) (realloc $realloc)))
  (core module $code
    (import "host" "use" (func $use (param i32)))
    (import "host" "memory" (memory 1))
    (func (export "init"))
    (func (export "frame")
      i32.const 256 call $use
      i32.const 256 i32.load8_u if unreachable end))
  (core instance $host
    (export "use" (func $lower-use))
    (export "memory" (memory $memory)))
  (core instance $run (instantiate $code (with "host" (instance $host))))
  (func (export "init") (canon lift (core func $run "init")))
  (func (export "frame") (canon lift (core func $run "frame"))))"#
    );
    live_host(
        connection,
        "act.wasm",
        &guest,
        ModGrants {
            act: true,
            ..Default::default()
        },
    )
}

/// Loads a typed guest with the session identity that owns its callbacks.
fn live_host(connection: u64, path: &str, guest: &str, grants: ModGrants) -> ModHost {
    ModHost::prepare_snapshot_in_session(
        Path::new(path),
        &wat::parse_str(guest).unwrap(),
        grants,
        None,
        Some(mod_api::drawing::DrawingSession {
            connection,
            permissions: client_extensions::modding::drawing_policy::session_permissions(
                connection,
            ),
            ..Default::default()
        }),
    )
    .unwrap()
}

/// One player over the block-use fixture, with a tapping mod when `tapping`.
struct Play {
    world: World,
    captured: CapturedPackets,
    pick: Quat,
    /// Whether the window backend reports ordered button events, as the desktop's does.
    ordered: bool,
    buttons: Vec<u8>,
    router: crate::semantic_controls::SemanticInputRuntime,
    schedule: Schedule,
}

impl Play {
    /// Joins `address`, or an existing core without one, looking along `pick`.
    fn start(address: Option<&str>, pick: Quat, ordered: bool, tapping: bool) -> Self {
        let (mut world, captured) = fixtures::floor_fixture(START, pick);
        let window = world
            .query_filtered::<Entity, With<PrimaryWindow>>()
            .single(&world)
            .unwrap();
        world.entity_mut(window).insert(CursorOptions {
            grab_mode: CursorGrabMode::Locked,
            visible: false,
            ..Default::default()
        });
        let session = world.resource::<UiRuntimeResource>().session_id();
        let mut clock = WorldClock::default();
        bind_session_generation(&mut clock, &mut WeatherState::default(), session);
        world.insert_resource(clock);
        world.insert_resource(crate::session::SessionController::default().with_address(address));
        world.init_resource::<ButtonInput<KeyCode>>();
        world.init_resource::<Messages<KeyboardInput>>();
        world.init_resource::<Messages<MouseButtonInput>>();
        world.init_resource::<Messages<MouseWheel>>();
        world.init_resource::<interaction::ModInteraction>();
        world.init_resource::<crate::melee::MeleeTarget>();
        world.init_resource::<client_presentation::aim_assist::AimAssistFrame>();
        world.init_resource::<client_presentation::camera::ServerCameraView>();
        world.init_resource::<pointer::Pending>();
        world.init_resource::<crate::item_use::ModItemUsePolicy>();
        world.insert_resource(crate::environment::VisualTimeOverride(None));
        world.insert_resource(UiPresentationResource(Box::new(
            client_ui::test_support::mini_hud_presentation(),
        )));
        let mut schedule = Schedule::default();
        schedule.configure_sets((
            (ClientFrameSet::SemanticFinalize, ClientFrameSet::Physics).chain(),
            ModCameraInputSet.in_set(FlyCameraUpdateSet),
            FlyCameraUpdateSet.before(ClientFrameSet::Physics),
        ));
        schedule.add_systems((
            flush_hotbar_selection.after(ClientFrameSet::SemanticFinalize),
            produce_block_use
                .after(ClientFrameSet::SemanticFinalize)
                .after(flush_hotbar_selection)
                .before(ClientFrameSet::Physics),
            advance_local_physics.in_set(ClientFrameSet::Physics),
            mod_frame_drive(),
        ));
        let mut play = Self {
            world,
            captured,
            pick,
            ordered,
            buttons: Vec::new(),
            router: Default::default(),
            schedule,
        };
        // Uses resolve between ticks, after one completed tick's input has left.
        assert!(play.frame(50, &[], &[]).is_empty());
        if tapping {
            let connection = play
                .world
                .resource::<session_world::ClientWorld>()
                .stream()
                .unwrap()
                .authority()
                .actor_session_id();
            let mut runtime =
                ModRuntime::new(tapping_host(connection), HostMetadata::environment(0));
            // A wall-clock budget could suspend the guest's callback on a slow runner.
            runtime.hosts.use_scheduling_clock(|| Duration::ZERO);
            play.world.insert_resource(runtime);
        }
        play
    }

    /// Runs one rendered frame `elapsed` after the last and returns the item uses it sent.
    fn frame(&mut self, elapsed: u64, keys: &[u16], buttons: &[u8]) -> Vec<ItemUseObservation> {
        let world = &mut self.world;
        world
            .resource_mut::<Time<Real>>()
            .advance_by(Duration::from_millis(elapsed));
        fixtures::publish_view(world, Vec3::from_array(START), self.pick);
        let mut events = DesktopEvents::default();
        for (from, to, pressed) in [
            (self.buttons.as_slice(), buttons, true),
            (buttons, self.buttons.as_slice(), false),
        ] {
            for &button in to.iter().filter(|button| !from.contains(button)) {
                events.push(DesktopEvent::Button {
                    control: PhysicalControl::MouseButton(button),
                    pressed,
                    modifiers: Default::default(),
                });
            }
        }
        self.buttons = buttons.to_vec();
        let input = self.router.route_and_finalize(DeviceFrame {
            desktop_events: self.ordered.then_some(events),
            keyboard_mouse: Some(KeyboardMouseFrame {
                keys: keys.to_vec(),
                mouse_buttons: buttons.to_vec(),
                ..Default::default()
            }),
            ..Default::default()
        });
        world.insert_resource(SemanticInputSnapshot(FinalizedInput::from_finalized(
            input.unwrap(),
        )));
        if let Some(mut runtime) = world.get_resource_mut::<ModRuntime>() {
            runtime.hosts.begin_frame();
        }
        self.schedule.run(world);
        fixtures::produce_air_use(world);
        if let Some(runtime) = world.get_resource::<ModRuntime>() {
            assert!(runtime.hosts.host(0).is_active(), "the tap was refused");
        }
        self.captured
            .drain()
            .iter()
            .filter_map(observe_transaction)
            .filter_map(|transaction| transaction.item_use().cloned())
            .collect()
    }
}

/// Looks down at the floor ahead of the player, where a held stone places.
fn at_floor() -> Quat {
    Quat::from_rotation_x(-1.103)
}

/// A tap leaves from a session joined through a core socket, which has no destination identity.
#[test]
fn a_tap_reaches_sessions_with_and_without_a_destination_identity() {
    for address in [ADDRESS, None] {
        for ordered in [false, true] {
            let mut play = Play::start(address, at_floor(), ordered, true);
            let observed = play
                .world
                .run_system_cached(
                    |gameplay: gameplay::GameplayContext, ui: Res<UiRuntimeResource>| {
                        gameplay.world_observation(&ui).is_some()
                    },
                )
                .unwrap();
            assert_eq!(observed, address.is_some());
            let case = format!("address: {address:?}, ordered: {ordered}");
            let uses = play.frame(1, &[], &[]);
            assert_eq!(uses.len(), 1, "{case}");
            assert_eq!(uses[0].action, ItemUseAction::ClickBlock, "{case}");
            assert!(play.frame(1, &[], &[]).is_empty(), "one tap a tick, {case}");
        }
    }
}

/// A tap made as a movement tick comes due uses the pose and pick a physical press would.
#[test]
fn a_tap_while_moving_matches_a_physical_press_before_the_tick() {
    let mut physical = Play::start(ADDRESS, at_floor(), true, false);
    let mut tapped = Play::start(ADDRESS, at_floor(), true, true);
    let expected = physical.frame(50, &[FORWARD], &[USE]);
    assert_eq!(expected.len(), 1);
    assert_eq!(expected[0].action, ItemUseAction::ClickBlock);
    assert_eq!(tapped.frame(50, &[FORWARD], &[]), expected);
    for play in [physical, tapped] {
        let movement = play
            .world
            .resource::<client_interaction::movement::MovementTicker>();
        assert_eq!(movement.completed_tick(), 102, "the tick ran in that frame");
    }
}

/// A tap announces an unordered hotbar change before using the newly selected stack.
#[test]
fn a_tap_uses_the_pending_hotbar_selection() {
    let mut play = Play::start(None, at_floor(), false, true);
    let runtime_id = play
        .world
        .resource::<session_world::ClientWorld>()
        .stream()
        .unwrap()
        .authority()
        .local_player_runtime_id();
    play.world
        .resource_scope(|world, mut ui: Mut<UiRuntimeResource>| {
            let mut player = world.resource_mut::<client_state::PlayerRuntime>();
            let session = ui.session_id();
            ui.publish_local_runtime_id(&mut player, session, runtime_id)
                .unwrap();
            let stack = player.selected_stack().unwrap().clone();
            ui.inventory_ledger_mut(&mut player)
                .apply(&InventoryEvent::Slot(InventorySlotEvent {
                    identity: SlotIdentity {
                        container: ContainerIdentity::window(0),
                        slot: 1,
                    },
                    stack,
                    storage_item: None,
                }));
            let mode = player.facts.player_game_mode();
            player.inventory.queue_local_hotbar_selection(1, mode);
            assert!(
                player
                    .inventory
                    .pending_hotbar_packet(mode)
                    .unwrap()
                    .is_some()
            );
        });

    let uses = play.frame(1, &[], &[]);
    assert_eq!(uses.len(), 1);
    assert_eq!(uses[0].action, ItemUseAction::ClickBlock);
    assert_eq!(uses[0].slot, 1);
}

/// A socket-only session with a guest filter controlling the tap verdict.
fn filtered_socket_session(body: &str) -> Play {
    let mut play = Play::start(None, at_floor(), true, true);
    let connection = play
        .world
        .resource::<session_world::ClientWorld>()
        .stream()
        .unwrap()
        .authority()
        .actor_session_id();
    let filter = include_str!("../../../../crates/mod-host/src/tests/action_filter.wat")
        .replace("$BODY", body)
        .replace("$COUNT", "local.get $count");
    play.world.resource_mut::<ModRuntime>().push_host(
        live_host(
            connection,
            "filter-use.wasm",
            &filter,
            ModGrants {
                controls: true,
                ..Default::default()
            },
        ),
        HostMetadata::environment(1),
    );
    play
}

/// Reject every transition the guest sees, including a simultaneous physical attack.
fn rejecting_socket_session() -> Play {
    filtered_socket_session("i32.const 64 i64.const 0 i64.store")
}

/// An idle render frame between ticks must not clear the same filter's policy history.
#[test]
fn socket_taps_share_the_filter_epoch_across_an_idle_frame() {
    // Accept only a second tap in the same epoch. The first tap records the epoch at byte 32.
    let mut play = filtered_socket_session(
        "i32.const 64 i32.const 32 i64.load local.get 0 i64.eq i32.store8
         i32.const 32 local.get 0 i64.store",
    );
    assert!(play.frame(1, &[], &[]).is_empty());
    assert!(play.frame(49, &[], &[]).is_empty());
    let second = play.frame(1, &[], &[]);
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].action, ItemUseAction::ClickBlock);
    assert!(
        play.world
            .resource::<ModRuntime>()
            .hosts
            .host(1)
            .is_active()
    );
}

/// The active filter can reject the mod's tap in a core-socket session.
#[test]
fn a_socket_only_tap_respects_the_action_filter() {
    let mut play = rejecting_socket_session();
    assert!(play.frame(1, &[], &[]).is_empty());
    assert!(
        play.world
            .resource::<ModRuntime>()
            .hosts
            .host(1)
            .is_active()
    );
    let physical = play.frame(1, &[], &[USE]);
    assert_eq!(physical.len(), 1);
    assert_eq!(physical[0].action, ItemUseAction::ClickBlock);
}

/// A tap veto has no authority over a physical attack pressed in the same frame.
#[test]
fn a_socket_only_tap_veto_preserves_a_simultaneous_attack() {
    const ATTACK: u8 = 1;
    let mut play = rejecting_socket_session();
    assert!(play.frame(1, &[], &[ATTACK]).is_empty());
    let input = play.world.resource::<SemanticInputSnapshot>();
    assert!(input.phase(semantic_input::Action::Attack).pressed);
    assert!(!input.phase(semantic_input::Action::Use).pressed);
    assert!(
        play.world
            .resource::<ModRuntime>()
            .hosts
            .host(1)
            .is_active()
    );
}

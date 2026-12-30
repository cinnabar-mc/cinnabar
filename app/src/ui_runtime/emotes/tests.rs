//! Production adapter regressions for closing-frame ownership and cancellation.

use super::*;
use bevy::input::keyboard::{Key, NativeKey};
use bevy::window::CursorGrabMode;
use client_interaction::{melee::SwingTracker, movement::LocalMovementEffectTimeline};
use client_state::SemanticInputSnapshot;
use semantic_input::Action;
use simulation_clock::identity::{PositionAuthorityGeneration, SessionGeneration};

mod controller_inventory;
mod network;

#[test]
fn mouse_back_bound_to_emote_toggles_the_wheel_once_per_press() {
    let _catalog = cosmetics::test_support::playback_catalog();
    let mut h = Harness::new();
    let mut menu = MenuRuntime::new(false, 2, "Bindings".into());
    let row = launcher::menu::settings_options::KEY_BINDINGS.len()
        + launcher::menu::settings_options::EXTRA_KEYS
            .iter()
            .position(|(name, _)| *name == BindingId::Emote.name())
            .unwrap();
    assert!(client_shell::menu::test_support::remap_control(
        &mut menu,
        row,
        semantic_input::PhysicalControl::MouseButton(
            client_shell::physical_input::mouse_button_code(MouseButton::Back).unwrap()
        )
    ));
    h.app.insert_resource(menu);
    for open in [true, false] {
        h.app
            .world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Back);
        h.app.update();
        assert_eq!(h.runtime().emotes().is_open(), open);
        assert!(
            !h.app
                .world()
                .resource::<ButtonInput<MouseButton>>()
                .just_pressed(MouseButton::Back)
        );
        h.app
            .world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .reset_all();
        h.app.update();
    }
}

#[test]
fn mouse_back_dismisses_the_emote_wheel_and_consumes_its_press() {
    let _catalog = cosmetics::test_support::playback_catalog();
    let mut h = Harness::new();
    h.press(KeyCode::KeyB);
    assert!(h.runtime().emotes().is_open());
    h.app
        .world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Back);
    h.app.update();
    assert!(!h.runtime().emotes().is_open());
    assert!(
        !h.app
            .world()
            .resource::<ButtonInput<MouseButton>>()
            .just_pressed(MouseButton::Back)
    );
}

#[test]
fn catalog_shortcut_honors_the_configured_xy_button_swap() {
    let _catalog = cosmetics::test_support::playback_catalog();
    for swapped in [false, true] {
        let mut h = Harness::new();
        let mut menu = MenuRuntime::new(false, 2, "Controller fixture".into());
        menu.set_session_option(
            launcher::menu::settings_options::SettingId::SwapGamepadXyButtons,
            Some(i32::from(swapped)),
        );
        h.app.insert_resource(menu);
        let pad = h.app.world_mut().spawn(Gamepad::default()).id();
        h.press(KeyCode::KeyB);
        for (button, chooses) in [
            (
                if swapped {
                    GamepadButton::North
                } else {
                    GamepadButton::West
                },
                false,
            ),
            (
                if swapped {
                    GamepadButton::West
                } else {
                    GamepadButton::North
                },
                true,
            ),
        ] {
            h.app
                .world_mut()
                .get_mut::<Gamepad>(pad)
                .unwrap()
                .digital_mut()
                .press(button);
            h.app.update();
            assert_eq!(
                h.runtime().emotes().is_picking(),
                chooses,
                "swap={swapped}, button={button:?}"
            );
            h.app
                .world_mut()
                .get_mut::<Gamepad>(pad)
                .unwrap()
                .digital_mut()
                .reset_all();
            h.app.update();
        }
    }
}

use crate::semantic_controls::{
    PendingDeviceFrame, SemanticInputRuntime, SemanticRouteState, SemanticTouchTargets,
    collect_raw_input, finalize_semantic_input_after_ui_authority, route_semantic_input,
};

struct Harness {
    app: App,
    window: Entity,
}

impl Harness {
    fn new() -> Self {
        Self::build(false)
    }

    /// Runs the wheel's driver behind the idle screen-reader gate, as the app does.
    fn idle_gated() -> Self {
        Self::build(true)
    }

    fn build(gated: bool) -> Self {
        let mut runtime = UiRuntime::new(1);
        let mut player = PlayerRuntime(player_state::PlayerState::new(1));
        runtime
            .publish_local_runtime_id(&mut player, 1, 42)
            .unwrap();
        let mut app = App::new();
        app.add_message::<KeyboardInput>()
            .add_message::<bevy::input::keyboard::KeyboardFocusLost>()
            .init_resource::<Time<Real>>()
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<AccumulatedMouseMotion>()
            .init_resource::<Touches>()
            .init_resource::<SemanticTouchTargets>()
            .init_resource::<PendingDeviceFrame>()
            .init_resource::<SemanticRouteState>()
            .init_resource::<SemanticInputRuntime>()
            .init_resource::<SemanticInputSnapshot>()
            .init_resource::<SwingTracker>()
            .init_resource::<ScreenInputConsumed>()
            .init_resource::<client_shell::ui_resources::FrameInputOwner>()
            .insert_resource(UiRuntimeResource(runtime))
            .insert_resource(player)
            .add_systems(
                Update,
                (
                    collect_raw_input,
                    route_semantic_input,
                    crate::ui_runtime::input_owner::decide_input_owner,
                    drive_emote_input.in_set(crate::ui_runtime::idle_screens::IdleScreenReaders),
                    crate::ui_runtime::interaction::drive_chat_keyboard_input,
                    finalize_semantic_input_after_ui_authority,
                    cancel_emote_from_swing,
                )
                    .chain(),
            );
        if gated {
            app.configure_sets(
                Update,
                crate::ui_runtime::idle_screens::IdleScreenReaders
                    .run_if(crate::ui_runtime::idle_screens::screen_readers_due),
            );
        }
        let window = app
            .world_mut()
            .spawn((
                Window {
                    focused: true,
                    ..Default::default()
                },
                CursorOptions {
                    grab_mode: CursorGrabMode::Locked,
                    visible: false,
                    ..Default::default()
                },
                PrimaryWindow,
            ))
            .id();
        // Establish the adapter's observed session before opening its UI.
        app.update();
        Self { app, window }
    }

    fn queue(&mut self, key_code: KeyCode) {
        self.app
            .world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(key_code);
        self.app.world_mut().write_message(KeyboardInput {
            key_code,
            state: ButtonState::Pressed,
            logical_key: Key::Unidentified(NativeKey::Unidentified),
            text: None,
            repeat: false,
            window: self.window,
        });
    }

    fn press(&mut self, key: KeyCode) {
        self.queue(key);
        self.app.update();
    }

    fn runtime(&self) -> &UiRuntime {
        self.app.world().resource::<UiRuntimeResource>()
    }

    fn play(&mut self) {
        self.press(KeyCode::KeyB);
        assert!(self.runtime().emotes().is_open());
        self.press(KeyCode::Digit1);
        assert!(self.runtime().emotes().playback().is_some());
        assert!(!self.runtime().emotes().is_open());
    }
}

/// A sign editor's closing frame, standing in for any screen's: its keys are not the game's.
#[test]
fn the_frame_a_screen_closes_does_not_open_the_wheel() {
    use crate::ui_runtime::input_owner::decide_input_owner;
    fn close_sign(mut runtime: ResMut<UiRuntimeResource>) {
        runtime.sign_editor_mut().close();
    }
    let _catalog = cosmetics::test_support::playback_catalog();
    let mut h = Harness::new();
    h.app.add_systems(
        Update,
        close_sign
            .after(decide_input_owner)
            .before(drive_emote_input),
    );
    h.app
        .world_mut()
        .resource_mut::<UiRuntimeResource>()
        .sign_editor_mut()
        .open(client_ui::ui_runtime::sign_editor::SignEdit::new(
            [0, 64, 0],
            true,
            Default::default(),
        ));
    h.press(KeyCode::KeyB);
    assert!(!h.runtime().emotes().is_open());
    h.press(KeyCode::KeyB);
    assert!(h.runtime().emotes().is_open());
}

#[test]
fn closing_wheel_consumes_the_full_raw_keyboard_batch_before_chat_or_inventory() {
    let _catalog = cosmetics::test_support::playback_catalog();
    for trailing_key in [KeyCode::KeyT, KeyCode::KeyE, KeyCode::Enter] {
        let mut h = Harness::new();
        h.queue(KeyCode::KeyB);
        h.queue(KeyCode::Digit1);
        h.queue(trailing_key);
        h.app
            .world_mut()
            .resource_mut::<AccumulatedMouseMotion>()
            .delta = Vec2::new(7.0, 9.0);
        h.app.update();
        assert!(h.runtime().emotes().playback().is_some());
        assert!(!h.runtime().emotes().is_open());
        assert!(
            !h.runtime().chat_focused(),
            "owned batch opened chat with {trailing_key:?}"
        );
        assert!(
            !h.runtime().inventory_open(),
            "owned batch opened inventory with {trailing_key:?}"
        );
        assert!(h.app.world().resource::<ScreenInputConsumed>().0);
        assert!(
            h.app
                .world()
                .resource::<ButtonInput<KeyCode>>()
                .get_pressed()
                .next()
                .is_none()
        );
        assert_eq!(
            h.app.world().resource::<AccumulatedMouseMotion>().delta,
            Vec2::ZERO
        );
        let cursor = h.app.world().get::<CursorOptions>(h.window).unwrap();
        assert_eq!(cursor.grab_mode, CursorGrabMode::Locked);
        assert!(!cursor.visible);
        // Consumption is frame-scoped, so a new physical chat edge still works.
        h.press(KeyCode::KeyT);
        assert!(h.runtime().chat_focused());
        assert!(!h.app.world().resource::<ScreenInputConsumed>().0);
    }
}

#[test]
fn cancel_closing_frame_also_consumes_later_raw_ui_shortcuts() {
    let _catalog = cosmetics::test_support::playback_catalog();
    let mut h = Harness::new();
    h.press(KeyCode::KeyB);
    h.queue(KeyCode::Escape);
    h.queue(KeyCode::KeyE);
    h.app.update();
    assert!(!h.runtime().emotes().is_open());
    assert!(!h.runtime().inventory_open());
    assert!(!h.runtime().chat_focused());
    assert!(h.app.world().resource::<ScreenInputConsumed>().0);
}

#[test]
fn same_frame_open_and_play_consumes_already_sampled_gameplay_controls() {
    let _catalog = cosmetics::test_support::playback_catalog();
    let mut h = Harness::new();
    h.queue(KeyCode::KeyB);
    h.queue(KeyCode::Digit1);
    h.queue(KeyCode::KeyW);
    h.queue(KeyCode::Space);
    h.app
        .world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Right);
    h.app.update();
    let input = h.app.world().resource::<SemanticInputSnapshot>();
    assert_eq!(input.raw_movement(), [0.0; 2]);
    for action in [Action::Jump, Action::Use] {
        assert!(!input.phase(action).held);
    }
    assert!(h.runtime().emotes().playback().is_some());
    // Movement resumes on a fresh press after the wheel lets go of the keyboard.
    h.app.update();
    h.press(KeyCode::KeyW);
    assert_ne!(
        h.app
            .world()
            .resource::<SemanticInputSnapshot>()
            .raw_movement(),
        [0.0; 2]
    );
    assert!(h.runtime().emotes().playback().is_some());
}

#[test]
fn stationary_pointer_preserves_keyboard_selection_until_accept() {
    let _catalog = cosmetics::test_support::playback_catalog();
    let mut h = Harness::new();
    {
        let mut runtime = h.app.world_mut().resource_mut::<UiRuntimeResource>();
        let emotes = runtime.emotes_mut();
        let displaced = emotes.slots()[1];
        emotes.open();
        emotes.change_emotes();
        emotes.activate_slot(1, 0);
        emotes.choose(0);
        emotes.close();
        assert_eq!(emotes.slots()[0], displaced);
        assert!(emotes.slots()[1].is_some());
    }
    h.app
        .world_mut()
        .get_mut::<Window>(h.window)
        .unwrap()
        .set_cursor_position(Some(Vec2::new(640.0, 360.0)));
    h.queue(KeyCode::KeyB);
    h.queue(KeyCode::ArrowRight);
    h.app.update();
    assert_eq!(h.runtime().emotes().selected_slot(), Some(1));
    h.app.update();
    assert_eq!(h.runtime().emotes().selected_slot(), Some(1));
    h.press(KeyCode::Enter);
    assert!(h.runtime().emotes().playback().is_some());
    assert!(!h.runtime().emotes().is_open());
    assert!(
        !h.runtime().chat_focused(),
        "wheel Enter cannot open the secondary chat binding"
    );
}

#[test]
fn keyboard_fills_a_corner_slot_in_the_picker_and_plays_it_from_the_wheel() {
    let _catalog = cosmetics::test_support::playback_catalog();
    let mut h = Harness::new();
    h.press(KeyCode::KeyB);
    h.press(KeyCode::KeyC);
    assert!(h.runtime().emotes().is_picking());
    h.press(KeyCode::Digit8);
    h.press(KeyCode::ArrowRight);
    h.press(KeyCode::Enter);
    assert!(h.runtime().emotes().slots()[7].is_some());
    h.press(KeyCode::Escape);
    assert!(h.runtime().emotes().is_open() && !h.runtime().emotes().is_picking());
    h.press(KeyCode::Digit8);
    assert!(h.runtime().emotes().playback().is_some());
    assert!(!h.runtime().emotes().is_open());
}

#[test]
fn native_controller_binding_opens_without_selecting_the_opening_direction() {
    let _catalog = cosmetics::test_support::playback_catalog();
    let mut h = Harness::new();
    let pad = h.app.world_mut().spawn(Gamepad::default()).id();
    h.app.update();
    h.app
        .world_mut()
        .get_mut::<Gamepad>(pad)
        .unwrap()
        .digital_mut()
        .press(GamepadButton::DPadLeft);
    h.app.update();
    assert!(h.runtime().emotes().is_open());
    assert_eq!(h.runtime().emotes().selected_slot(), None);
    h.app
        .world_mut()
        .get_mut::<Gamepad>(pad)
        .unwrap()
        .digital_mut()
        .reset_all();
    h.app.update();
    h.app
        .world_mut()
        .get_mut::<Gamepad>(pad)
        .unwrap()
        .digital_mut()
        .press(GamepadButton::DPadUp);
    h.app.update();
    assert_eq!(h.runtime().emotes().selected_slot(), Some(0));
    h.app
        .world_mut()
        .get_mut::<Gamepad>(pad)
        .unwrap()
        .digital_mut()
        .reset_all();
    h.app.update();
    h.app
        .world_mut()
        .get_mut::<Gamepad>(pad)
        .unwrap()
        .digital_mut()
        .press(GamepadButton::South);
    h.app.update();
    assert!(h.runtime().emotes().playback().is_some());
    assert!(!h.runtime().emotes().is_open());
    assert!(!h.runtime().inventory_open());
    assert!(!h.runtime().chat_focused());
}

#[test]
fn controller_can_equip_and_play_the_left_slot_using_the_opening_button() {
    let _catalog = cosmetics::test_support::playback_catalog();
    let mut h = Harness::new();
    let pad = h.app.world_mut().spawn(Gamepad::default()).id();
    h.app.update();
    let press = |h: &mut Harness, button| {
        h.app
            .world_mut()
            .get_mut::<Gamepad>(pad)
            .unwrap()
            .digital_mut()
            .press(button);
        h.app.update();
        h.app
            .world_mut()
            .get_mut::<Gamepad>(pad)
            .unwrap()
            .digital_mut()
            .reset_all();
        h.app.update();
    };
    press(&mut h, GamepadButton::DPadLeft);
    assert!(h.runtime().emotes().is_open());
    assert_eq!(h.runtime().emotes().selected_slot(), None);
    press(&mut h, GamepadButton::North);
    assert!(h.runtime().emotes().is_picking());
    assert_eq!(h.runtime().emotes().selected_slot(), Some(1));
    for _ in 0..5 {
        press(&mut h, GamepadButton::RightTrigger);
    }
    press(&mut h, GamepadButton::LeftTrigger);
    assert_eq!(h.runtime().emotes().selected_slot(), Some(3));
    press(&mut h, GamepadButton::DPadUp);
    press(&mut h, GamepadButton::South);
    assert!(h.runtime().emotes().slots()[3].is_some());
    assert!(h.runtime().emotes().slots()[0].is_none());
    press(&mut h, GamepadButton::East);
    assert!(!h.runtime().emotes().is_picking());
    press(&mut h, GamepadButton::DPadLeft);
    assert!(h.runtime().emotes().is_open());
    assert_eq!(h.runtime().emotes().selected_slot(), Some(3));
    press(&mut h, GamepadButton::South);
    assert!(h.runtime().emotes().playback().is_some());
    assert!(!h.runtime().emotes().is_open());
    assert!(!h.runtime().inventory_open());
    assert!(!h.runtime().chat_focused());
}

#[test]
fn movement_jump_sneak_and_use_without_a_swing_preserve_playback() {
    let _catalog = cosmetics::test_support::playback_catalog();
    let mut h = Harness::new();
    h.play();
    h.queue(KeyCode::KeyW);
    h.queue(KeyCode::Space);
    h.queue(KeyCode::ShiftLeft);
    h.app
        .world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Right);
    for _ in 0..2 {
        h.app.update();
        let current = h.app.world().resource::<SemanticInputSnapshot>();
        assert_ne!(current.raw_movement(), [0.0; 2]);
        for action in [Action::Jump, Action::Sneak, Action::Use] {
            assert!(current.phase(action).held, "{action:?} reached gameplay");
        }
        assert!(h.runtime().emotes().playback().is_some());
    }
}

#[test]
fn focus_loss_preserves_the_wheel_and_a_visible_menu_closes_it() {
    let _catalog = cosmetics::test_support::playback_catalog();
    for lose_focus in [true, false] {
        let mut h = Harness::new();
        h.play();
        h.press(KeyCode::KeyB);
        assert!(h.runtime().emotes().is_open());
        assert!(h.runtime().emotes().playback().is_some());
        if lose_focus {
            h.app
                .world_mut()
                .get_mut::<Window>(h.window)
                .unwrap()
                .focused = false;
        } else {
            h.app
                .insert_resource(MenuRuntime::new(true, 2, "Tester".into()));
        }
        h.app.update();
        assert_eq!(h.runtime().emotes().is_open(), lose_focus);
        assert!(h.runtime().emotes().playback().is_some());
    }
}

#[test]
fn chat_inventory_and_consent_close_the_wheel_and_preserve_playback() {
    let _catalog = cosmetics::test_support::playback_catalog();
    #[derive(Debug)]
    enum Overlay {
        Chat,
        Inventory,
        Consent,
    }

    for overlay in [Overlay::Chat, Overlay::Inventory, Overlay::Consent] {
        let mut h = Harness::new();
        h.play();
        h.press(KeyCode::KeyB);
        assert!(h.runtime().emotes().is_open());
        let world = h.app.world_mut();
        match overlay {
            Overlay::Consent => world.insert_resource(client_state::ConsentInput(true)),
            Overlay::Chat | Overlay::Inventory => {
                world.resource_scope(|world, mut runtime: Mut<UiRuntimeResource>| {
                    let mut player = world.resource_mut::<PlayerRuntime>();
                    if matches!(overlay, Overlay::Chat) {
                        runtime.open_chat(&mut player);
                        assert!(runtime.chat_focused());
                    } else {
                        runtime.publish_inventory_authority(
                            &mut player,
                            protocol::InventoryAuthority::Server,
                        );
                        runtime.toggle_inventory(&mut player, None);
                        assert!(runtime.inventory_open());
                    }
                })
            }
        }
        h.app.update();
        assert!(
            !h.runtime().emotes().is_open(),
            "{overlay:?} closes the wheel"
        );
        assert!(h.runtime().emotes().playback().is_some());
    }
}

#[test]
fn only_a_newly_admitted_swing_stops_playback() {
    let _catalog = cosmetics::test_support::playback_catalog();
    let mut h = Harness::new();
    let sync = |h: &mut Harness, generation| {
        h.app.world_mut().resource_mut::<SwingTracker>().sync_ticks(
            (
                SessionGeneration::new(1),
                PositionAuthorityGeneration::new(generation),
            ),
            1,
            &LocalMovementEffectTimeline::default(),
        );
    };
    sync(&mut h, 1);
    assert!(
        h.app
            .world_mut()
            .resource_mut::<SwingTracker>()
            .try_swing(1, 6)
    );
    h.app.update();
    h.play();

    sync(&mut h, 2);
    {
        let mut swings = h.app.world_mut().resource_mut::<SwingTracker>();
        let mut candidate = (**swings).clone();
        assert!(candidate.try_swing(1, 6));
        swings.defer_unadmitted_attempt(&candidate);
    }
    h.app.update();
    assert!(h.runtime().emotes().playback().is_some());

    assert!(
        h.app
            .world_mut()
            .resource_mut::<SwingTracker>()
            .try_swing(1, 6)
    );
    h.app.update();
    assert!(h.runtime().emotes().playback().is_none());
}

#[test]
fn local_actor_death_retires_the_wheel_and_playback() {
    use protocol::{
        ActorEvent, ActorKind, ActorSpawnEvent, ActorStatusEvent, ActorStatusKind, WorldEvent,
    };

    let _catalog = cosmetics::test_support::playback_catalog();
    let mut h = Harness::new();
    let mut stream = chunk_pipeline::WorldStream::new(protocol::WorldBootstrap {
        dimension: 0,
        local_player_runtime_id: 42,
        local_player_unique_id: 1,
        player_position: [0.0, 70.0, 0.0],
        world_spawn_position: [0, 70, 0],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    stream
        .submit(
            1,
            WorldEvent::Actor(ActorEvent::Spawn(ActorSpawnEvent {
                dimension: 0,
                unique_id: 1,
                runtime_id: 42,
                kind: ActorKind::Player {
                    uuid: [1; 16],
                    username: "Dancer".into(),
                },
                position: [0.0, 70.0, 0.0],
                velocity: [0.0; 3],
                pitch: 0.0,
                yaw: 0.0,
                head_yaw: 0.0,
                body_yaw: 0.0,
                held_item: Default::default(),
                metadata: Default::default(),
                attributes: Default::default(),
                properties: Default::default(),
                links: Default::default(),
            })),
        )
        .unwrap();
    h.app.insert_resource(ClientWorld::with_stream(stream));
    h.app.update();
    h.play();
    h.press(KeyCode::KeyB);
    assert!(h.runtime().emotes().is_open());

    h.app
        .world_mut()
        .resource_mut::<ClientWorld>()
        .stream_mut()
        .unwrap()
        .submit(
            2,
            WorldEvent::Actor(ActorEvent::Status(ActorStatusEvent {
                runtime_id: 42,
                kind: ActorStatusKind::Death,
                data: 0,
            })),
        )
        .unwrap();
    h.app.update();
    assert!(!h.runtime().emotes().is_open());
    assert!(h.runtime().emotes().playback().is_none());
}

#[test]
fn losing_the_world_stream_retires_the_wheel_and_playback() {
    let _catalog = cosmetics::test_support::playback_catalog();
    let mut h = Harness::new();
    h.play();
    h.press(KeyCode::KeyB);
    assert!(h.runtime().emotes().is_open());
    h.app.init_resource::<ClientWorld>();
    h.app.update();
    assert!(!h.runtime().emotes().is_open());
    assert!(h.runtime().emotes().playback().is_none());
}

#[test]
fn new_session_cannot_resume_an_old_emote() {
    let _catalog = cosmetics::test_support::playback_catalog();
    let mut h = Harness::new();
    h.play();
    h.press(KeyCode::KeyB);
    h.app
        .world_mut()
        .resource_scope(|world, mut runtime: Mut<UiRuntimeResource>| {
            let mut player = world.resource_mut::<PlayerRuntime>();
            player.begin_session(2);
            runtime.begin_session(2);
            runtime
                .publish_local_runtime_id(&mut player, 2, 43)
                .unwrap();
        });
    h.app.update();
    assert!(!h.runtime().emotes().is_open());
    assert!(h.runtime().emotes().playback().is_none());
    h.press(KeyCode::KeyB);
    assert!(
        h.runtime().emotes().is_open(),
        "new session's input remains usable"
    );
}

/// An identity change on an idle frame, such as a new session or a replaced skin model resetting
/// the local rig, is settled on that frame, so a wheel the touch button opens later stays open.
#[test]
fn a_wheel_opened_after_an_idle_identity_change_stays_open() {
    let mut h = Harness::idle_gated();
    h.app.update();
    h.app.update();
    h.app
        .world_mut()
        .resource_scope(|world, mut runtime: Mut<UiRuntimeResource>| {
            let mut player = world.resource_mut::<PlayerRuntime>();
            player.begin_session(2);
            runtime.begin_session(2);
            runtime
                .publish_local_runtime_id(&mut player, 2, 43)
                .unwrap();
        });
    for _ in 0..3 {
        h.app.update();
    }
    // The touch emote button opens the wheel in the raw-input phase, before the screen drivers.
    h.app
        .world_mut()
        .resource_mut::<UiRuntimeResource>()
        .emotes_mut()
        .open();
    h.app.update();
    assert!(
        h.runtime().emotes().is_open(),
        "the wheel is not retired for an identity change settled frames earlier"
    );
}

/// Switches the fixture's camera and settles the actor frame, returning the local rig's
/// `(reset_generation, rest_reset_generation)`.
fn settle_perspective(
    world: &mut World,
    mode: semantic_input::PerspectiveMode,
    revision: u64,
) -> (u64, u64) {
    let mut settings = ui::UserSettings::default();
    settings.gameplay.default_perspective = mode;
    world
        .resource_mut::<client_presentation::camera::CameraSettingsAuthority>()
        .replace(revision, &settings)
        .unwrap();
    world
        .resource_mut::<Time<Real>>()
        .advance_by(std::time::Duration::from_millis(100));
    world
        .run_system_cached(crate::runtime::network::advance_actor_frame)
        .unwrap();
    let stream = world.resource::<ClientWorld>().stream().unwrap();
    let rig = stream.authority().actor_rig(1).unwrap();
    (rig.reset_generation, rig.rest_reset_generation)
}

#[test]
fn changing_perspective_preserves_playback() {
    use semantic_input::PerspectiveMode;

    let _catalog = cosmetics::test_support::playback_catalog();
    let mut h = Harness::new();
    h.app
        .world_mut()
        .resource_scope(|world, mut runtime: Mut<UiRuntimeResource>| {
            let mut player = world.resource_mut::<PlayerRuntime>();
            player.begin_session(2);
            runtime.begin_session(2);
            runtime.publish_local_runtime_id(&mut player, 2, 1).unwrap();
        });
    let mut actors = crate::runtime::network::actor_publication_test_world();
    let (mut pose, rest) = settle_perspective(&mut actors, PerspectiveMode::ThirdPersonBack, 1);
    // The emote driver reads the world the actor frame just advanced.
    let update = |h: &mut Harness, actors: &mut World| {
        h.app
            .insert_resource(actors.remove_resource::<ClientWorld>().unwrap());
        h.app.update();
        actors.insert_resource(h.app.world_mut().remove_resource::<ClientWorld>().unwrap());
    };
    update(&mut h, &mut actors);
    {
        let mut runtime = h.app.world_mut().resource_mut::<UiRuntimeResource>();
        runtime.emotes_mut().open();
        assert!(runtime.emotes_mut().activate_slot(0, 0).is_some());
    }
    let playback = h.runtime().emotes().playback();
    for (revision, mode) in [
        (2, PerspectiveMode::FirstPerson),
        (3, PerspectiveMode::ThirdPersonBack),
        (4, PerspectiveMode::ThirdPersonFront),
        (5, PerspectiveMode::FirstPerson),
    ] {
        let (next, next_rest) = settle_perspective(&mut actors, mode, revision);
        if mode != PerspectiveMode::ThirdPersonFront {
            assert_ne!(next, pose, "{mode:?} restarts the rig's pose history");
        }
        assert_eq!(next_rest, rest);
        pose = next;
        update(&mut h, &mut actors);
        assert_eq!(h.runtime().emotes().playback(), playback, "{mode:?}");
    }
}

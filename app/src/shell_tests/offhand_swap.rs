//! The off-hand swap key reaches the server as one movement input flag and no item request.
use crate::ui_runtime::interaction::{
    drive_chat_keyboard_input, drive_chat_ui_actions, inventory::drive_world_inventory_keys,
};
use bevy::{
    input::{
        ButtonState,
        keyboard::{Key, KeyboardFocusLost, KeyboardInput, NativeKey, keyboard_input_system},
        mouse::AccumulatedMouseMotion,
    },
    prelude::*,
    window::{CursorOptions, PrimaryWindow},
};
use client_interaction::movement::MovementTicker;
use client_shell::{
    menu::{MenuRuntime, test_support::remap_control},
    ui_resources::{UiPresentationResource, UiRuntimeResource},
};
use client_state::PlayerRuntime;
use gameplay::test_support::survival_mining::completed;
use launcher::menu::settings_options::BindingId;
use semantic_input::PhysicalControl;

/// A focused session with no screen open.
fn session() -> App {
    let mut player = PlayerRuntime(player_state::PlayerState::new(1));
    let runtime = client_ui::test_support::inventory_session(&mut player);
    let mut ticker = MovementTicker::default();
    ticker.reset(1, 0, [0.5, 2.620_01, 0.5]);
    ticker.set_source(gameplay::movement::MovementSource::Physics);
    let mut app = App::new();
    app.insert_resource(player)
        .insert_resource(UiRuntimeResource(runtime))
        .insert_resource(MenuRuntime::new(false, 2, "Bindings".into()))
        .insert_resource(ticker)
        .add_message::<KeyboardInput>()
        .add_message::<KeyboardFocusLost>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<Key>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .add_systems(PreUpdate, keyboard_input_system)
        .add_systems(Update, drive_world_inventory_keys);
    app.world_mut().spawn((
        Window {
            focused: true,
            ..Window::default()
        },
        CursorOptions::default(),
        PrimaryWindow,
    ));
    app
}

/// Feeds the same event to Bevy's button state and the world input reader.
fn key(app: &mut App, key_code: KeyCode, state: ButtonState, repeat: bool) {
    let mut windows = app
        .world_mut()
        .query_filtered::<Entity, With<PrimaryWindow>>();
    let window = windows.single(app.world()).unwrap();
    app.world_mut().write_message(KeyboardInput {
        key_code,
        logical_key: Key::Unidentified(NativeKey::Unidentified),
        state,
        text: None,
        repeat,
        window,
    });
}

/// Rebinds the swap on just the device under test.
fn bind_swap(app: &mut App, control: PhysicalControl) {
    let gamepad = launcher::menu::settings_options::control_bindings::is_gamepad(control);
    assert!(remap_control(
        &mut app.world_mut().resource_mut::<MenuRuntime>(),
        BindingId::SwapOffhand.row(gamepad).unwrap(),
        control,
    ));
}

/// Runs a frame and completes a tick, returning whether its input asks for the swap.
fn tick_swaps(app: &mut App) -> bool {
    app.update();
    let mut ticker = app.world_mut().resource_mut::<MovementTicker>();
    let next = ticker.completed_tick() + 1;
    ticker.enqueue_completed_physics(completed(next)).unwrap();
    let sample = ticker.pending_snapshots().pop().unwrap();
    sample.flags.bits() & protocol::PlayerInputFlags::SWAP_OFFHAND.bits() != 0
}

#[test]
fn holding_the_swap_key_asks_for_one_swap_without_an_item_request() {
    let mut app = session();
    key(&mut app, KeyCode::KeyF, ButtonState::Pressed, false);
    assert!(tick_swaps(&mut app));
    key(&mut app, KeyCode::KeyF, ButtonState::Pressed, true);
    assert!(!tick_swaps(&mut app));
    let player = app.world().resource::<PlayerRuntime>();
    let runtime = app.world().resource::<UiRuntimeResource>();
    assert_eq!(runtime.inventory_ledger(player).pending_request_count(), 0);
}

#[test]
fn remapping_swap_to_q_keeps_the_selected_stack() {
    use protocol::{ContainerIdentity, InventoryContentEvent, InventoryEvent, NetworkItemStack};

    for remap in [false, true] {
        let mut app = session();
        if remap {
            bind_swap(&mut app, PhysicalControl::KeyboardUsage(0x14));
        }
        let mut slots = vec![NetworkItemStack::empty(); protocol::PLAYER_INVENTORY_SLOTS as usize];
        slots[0] = NetworkItemStack {
            network_id: 745,
            stack_network_id: 13,
            count: 2,
            ..NetworkItemStack::empty()
        };
        {
            let mut player = app.world_mut().resource_mut::<PlayerRuntime>();
            player.inventory.set_local_selected_slot(0);
            player
                .inventory
                .ledger_mut()
                .apply(&InventoryEvent::Content(InventoryContentEvent {
                    container: ContainerIdentity::window(0),
                    slots: slots.into(),
                    storage_item: NetworkItemStack::empty(),
                }));
        }
        key(&mut app, KeyCode::KeyQ, ButtonState::Pressed, false);
        assert_eq!(tick_swaps(&mut app), remap);
        let ledger = app.world().resource::<PlayerRuntime>().inventory.ledger();
        assert_eq!(ledger.pending_request_count(), usize::from(!remap));
        assert_eq!(
            ledger.displayed_stack(0).unwrap().count,
            if remap { 2 } else { 1 }
        );
    }
}

#[test]
fn closing_inventory_ignores_repeats_until_a_fresh_swap_press() {
    let mut app = session();
    app.init_resource::<Time<Real>>()
        .init_resource::<AccumulatedMouseMotion>()
        .add_systems(
            Update,
            drive_chat_keyboard_input.before(drive_world_inventory_keys),
        );
    key(&mut app, KeyCode::KeyF, ButtonState::Pressed, false);
    assert!(tick_swaps(&mut app));
    key(&mut app, KeyCode::KeyE, ButtonState::Pressed, false);
    assert!(!tick_swaps(&mut app));
    assert!(app.world().resource::<UiRuntimeResource>().inventory_open());
    key(&mut app, KeyCode::Escape, ButtonState::Pressed, false);
    assert!(!tick_swaps(&mut app));
    assert!(!app.world().resource::<UiRuntimeResource>().inventory_open());
    key(&mut app, KeyCode::KeyF, ButtonState::Pressed, true);
    assert!(!tick_swaps(&mut app));
    assert!(
        app.world()
            .resource::<ButtonInput<KeyCode>>()
            .just_pressed(KeyCode::KeyF)
    );
    key(&mut app, KeyCode::KeyF, ButtonState::Released, false);
    key(&mut app, KeyCode::KeyF, ButtonState::Pressed, false);
    assert!(tick_swaps(&mut app));
}

#[test]
fn a_mouse_binding_after_idle_swaps_once_even_when_held() {
    let mut app = session();
    assert!(!tick_swaps(&mut app));
    let button = MouseButton::Forward;
    let code = client_shell::physical_input::mouse_button_code(button).unwrap();
    bind_swap(&mut app, PhysicalControl::MouseButton(code));
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(button);
    assert!(tick_swaps(&mut app));
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .clear();
    assert!(!tick_swaps(&mut app));
}

#[test]
fn the_controller_button_asks_for_a_swap() {
    let mut app = session();
    let mut pad = Gamepad::default();
    pad.digital_mut().press(GamepadButton::West);
    app.world_mut().spawn(pad);
    assert!(tick_swaps(&mut app));
}

#[test]
fn controller_cancel_closes_chat_without_swapping_until_the_next_press() {
    let mut app = session();
    bind_swap(&mut app, PhysicalControl::GamepadButton(1));
    app.init_resource::<Time<Real>>()
        .init_resource::<Touches>()
        .init_resource::<client_presentation::local_player::LocalPlayerFrameCarrier>()
        .init_resource::<client_presentation::local_player::InteractionOriginSnapshot>()
        .init_resource::<client_state::SemanticInputSnapshot>()
        .init_resource::<session_world::ClientWorld>()
        .insert_resource(UiPresentationResource(Box::new(
            client_ui::test_support::mini_engine_presentation(),
        )))
        .add_systems(
            Update,
            drive_chat_ui_actions.before(drive_world_inventory_keys),
        );
    app.world_mut()
        .resource_scope(|world, mut runtime: Mut<UiRuntimeResource>| {
            runtime.open_chat(&mut world.resource_mut::<PlayerRuntime>());
            assert!(runtime.chat_focused());
        });
    let mut pad = Gamepad::default();
    pad.digital_mut().press(GamepadButton::East);
    let pad = app.world_mut().spawn(pad).id();
    assert!(!tick_swaps(&mut app));
    assert!(!app.world().resource::<UiRuntimeResource>().chat_focused());
    {
        let mut pad = app.world_mut().get_mut::<Gamepad>(pad).unwrap();
        pad.digital_mut().release(GamepadButton::East);
        pad.digital_mut().press(GamepadButton::East);
    }
    assert!(tick_swaps(&mut app));
}

#[test]
fn an_open_inventory_keeps_the_swap_key() {
    let mut app = session();
    app.world_mut().resource_scope(
        |world, mut runtime: bevy::prelude::Mut<UiRuntimeResource>| {
            runtime.toggle_inventory(&mut world.resource_mut::<PlayerRuntime>(), None);
            assert!(runtime.inventory_open());
        },
    );
    key(&mut app, KeyCode::KeyF, ButtonState::Pressed, false);
    assert!(!tick_swaps(&mut app));
}

#[test]
fn an_unfocused_window_ignores_the_swap_key() {
    let mut app = session();
    let mut windows = app.world_mut().query::<&mut Window>();
    windows.single_mut(app.world_mut()).unwrap().focused = false;
    key(&mut app, KeyCode::KeyF, ButtonState::Pressed, false);
    assert!(!tick_swaps(&mut app));
}

//! The off-hand swap key reaches the server as one movement input flag and no item request.
use crate::ui_runtime::interaction::inventory::drive_world_inventory_keys;
use bevy::prelude::{App, ButtonInput, Gamepad, GamepadButton, KeyCode, MouseButton, Update};
use bevy::window::{PrimaryWindow, Window};
use client_interaction::movement::MovementTicker;
use client_shell::ui_resources::UiRuntimeResource;
use client_state::PlayerRuntime;
use gameplay::test_support::survival_mining::completed;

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
        .insert_resource(client_shell::menu::MenuRuntime::new(
            false,
            2,
            "Bindings".into(),
        ))
        .insert_resource(ticker)
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .add_systems(Update, drive_world_inventory_keys);
    app.world_mut().spawn((
        Window {
            focused: true,
            ..Window::default()
        },
        PrimaryWindow,
    ));
    app
}

fn press_swap_key(app: &mut App) {
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::KeyF);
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
    press_swap_key(&mut app);
    assert!(tick_swaps(&mut app));
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .clear();
    assert!(!tick_swaps(&mut app));
    let player = app.world().resource::<PlayerRuntime>();
    let runtime = app.world().resource::<UiRuntimeResource>();
    assert_eq!(runtime.inventory_ledger(player).pending_request_count(), 0);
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
fn an_open_inventory_keeps_the_swap_key() {
    let mut app = session();
    app.world_mut().resource_scope(
        |world, mut runtime: bevy::prelude::Mut<UiRuntimeResource>| {
            runtime.toggle_inventory(&mut world.resource_mut::<PlayerRuntime>(), None);
            assert!(runtime.inventory_open());
        },
    );
    press_swap_key(&mut app);
    assert!(!tick_swaps(&mut app));
}

#[test]
fn an_unfocused_window_ignores_the_swap_key() {
    let mut app = session();
    let mut windows = app.world_mut().query::<&mut Window>();
    windows.single_mut(app.world_mut()).unwrap().focused = false;
    press_swap_key(&mut app);
    assert!(!tick_swaps(&mut app));
}

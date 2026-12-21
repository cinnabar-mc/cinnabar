//! A controller reaches the open container without a mouse or keyboard.
use super::*;
use bevy::input::gamepad::{Gamepad, GamepadButton};
use client_shell::menu::{MenuRuntime, test_support::remap_control};
use launcher::menu::settings_options::{BindingId, SettingId};
use semantic_input::PhysicalControl;

/// Presses one controller button for a frame and reports whether the inventory is still open.
fn open_after_press(app: &mut App, button: GamepadButton) -> bool {
    let pad = app.world_mut().spawn(Gamepad::default()).id();
    app.world_mut()
        .get_mut::<Gamepad>(pad)
        .unwrap()
        .digital_mut()
        .press(button);
    app.update();
    app.world().resource::<UiRuntimeResource>().inventory_open()
}

fn menu() -> MenuRuntime {
    MenuRuntime::new(false, 2, "Controller".into())
}

#[test]
fn controller_b_closes_the_inventory_and_a_held_press_does_not_reopen_it() {
    let (mut app, _) = ordered::personal_app(2);
    assert!(!open_after_press(&mut app, GamepadButton::East));
    app.update();
    assert!(!app.world().resource::<UiRuntimeResource>().inventory_open());
}

#[test]
fn swapping_a_and_b_moves_the_controller_cancel_button() {
    for (button, open) in [(GamepadButton::East, true), (GamepadButton::South, false)] {
        let (mut app, _) = ordered::personal_app(2);
        let mut menu = menu();
        menu.set_session_option(SettingId::SwapGamepadAbButtons, Some(1));
        app.insert_resource(menu);
        assert_eq!(open_after_press(&mut app, button), open, "{button:?}");
    }
}

/// Cancelling wins over an inventory toggle on the same button, which would reopen the screen.
#[test]
fn controller_b_bound_to_the_inventory_still_closes_it() {
    let (mut app, _) = ordered::personal_app(2);
    let mut menu = menu();
    assert!(remap_control(
        &mut menu,
        BindingId::Inventory.row(true).unwrap(),
        PhysicalControl::GamepadButton(1),
    ));
    app.insert_resource(menu);
    assert!(!open_after_press(&mut app, GamepadButton::East));
}

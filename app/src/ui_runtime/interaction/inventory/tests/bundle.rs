//! The wheel picks which stack a right-click takes out of the hovered bundle.

use super::*;

/// Points at a bundle holding 1, 2 and 3 stones, oldest first, in the personal inventory.
fn bundle_app() -> (App, Entity) {
    let mut player = client_state::PlayerRuntime(player_state::PlayerState::new(1));
    let runtime = client_ui::test_support::bundle_session(&mut player, &[1, 2, 3]);
    let presentation = client_ui::test_support::drawn_container(None, SIZE);
    let at = ordered::player_slot_point(&presentation, 0);
    let (mut app, window) = ordered::inventory_app(player, runtime, presentation, at);
    app.add_message::<MouseWheel>();
    (app, window)
}

/// Turns the wheel by each of `turns` within one frame.
fn wheel(app: &mut App, window: Entity, turns: &[f32]) {
    for y in turns {
        app.world_mut().write_message(MouseWheel {
            unit: MouseScrollUnit::Line,
            x: 0.0,
            y: *y,
            window,
            phase: bevy::input::touch::TouchPhase::Moved,
        });
    }
    app.update();
}

/// Right-clicks where the pointer is and returns the size of the stack on the cursor.
fn right_click(app: &mut App, window: Entity) -> Option<u16> {
    ordered::edge(app, window, ButtonState::Pressed);
    app.update();
    let player = app.world().resource::<client_state::PlayerRuntime>();
    let held = player.inventory.ledger().cursor_stack();
    held.map(|stack| stack.count)
}

/// The wheel never reached the bundle, so a right-click always took out the newest stack.
#[test]
fn a_right_click_takes_out_the_stack_the_wheel_selected() {
    for (turns, count) in [(vec![-1.0, -1.0], 2), (vec![1.0], 1)] {
        let (mut app, window) = bundle_app();
        wheel(&mut app, window, &turns);
        assert_eq!(right_click(&mut app, window), Some(count));
    }
}

#[test]
fn moving_off_the_bundle_forgets_the_selection() {
    let (mut app, window) = bundle_app();
    wheel(&mut app, window, &[1.0]);
    for slot in [1, 0] {
        ordered::point_at(&mut app, window, slot);
        app.update();
    }
    assert_eq!(right_click(&mut app, window), Some(3));
}

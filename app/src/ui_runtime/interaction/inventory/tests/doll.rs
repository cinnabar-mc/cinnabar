//! Turning a pack's `gesture_x` doll on a container screen.

use super::*;

/// A drag from the doll turns it until the release, past the doll's own edge, and a press
/// elsewhere turns nothing.
#[test]
fn a_drag_from_a_packs_doll_turns_it_until_the_release() {
    let mut player = client_state::PlayerRuntime(player_state::PlayerState::new(1));
    let mut runtime = client_ui::test_support::inventory_session(&mut player);
    runtime.toggle_inventory(&mut player, None);
    let doll = serde_json::json!({"doll": {
        "type": "custom", "renderer": "paper_doll_renderer", "size": [40, 78],
        "rotation": "gesture_x", "starting_rotation": 30
    }});
    let mut presentation = presentation_with_controls(&player, &runtime, &[doll]);
    presentation.set_player_preview_skin(None, Default::default());
    presentation.hud_frame_mut().player_preview = presentation.player_preview_icon();
    redraw(&mut presentation, &player, &runtime);
    let centre = {
        // The screen centres the doll, as it does the close button.
        let close = control_point(&presentation, InventoryCellHit::Widget(Widget::Close));
        let gui = presentation
            .inventory_gui_point(UiPoint::new(close.x, close.y).unwrap(), SIZE, 1.0)
            .unwrap();
        // Off the button, still on the doll.
        [gui[0], gui[1] + 25.0]
    };
    let at = |presentation: &UiPresentationRuntime, across: f32| {
        window(window_point(presentation, [centre[0] + across, centre[1]]))
    };
    let mut step = |presentation: &mut UiPresentationRuntime, across, pressed, released| {
        let window = at(presentation, across);
        pointer_edge(
            &mut player,
            &mut runtime,
            &window,
            presentation,
            pressed,
            released,
        );
        redraw(presentation, &player, &runtime);
        presentation.menu_player_preview_angles()[0].rem_euclid(360.0)
    };
    let near = |yaw: f32, expected: f32| (yaw - expected).abs() < 1e-2;

    assert!(near(step(&mut presentation, 30.0, true, false), 30.0));
    assert!(
        near(step(&mut presentation, 0.0, false, false), 30.0),
        "a press beside the doll does not hold it"
    );
    step(&mut presentation, 0.0, false, true);
    assert!(near(step(&mut presentation, 0.0, true, false), 30.0));
    assert!(near(step(&mut presentation, 10.0, false, false), 20.0));
    assert!(near(step(&mut presentation, 40.0, false, true), 350.0));
    assert!(near(step(&mut presentation, 0.0, false, false), 350.0));
}

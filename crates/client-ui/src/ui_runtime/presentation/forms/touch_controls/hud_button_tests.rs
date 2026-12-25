//! Buttons a resource pack adds to the HUD reach the same touch controls as the built-in hotbar.

use super::*;
use crate::ui_runtime::presentation::ServerUiPack;

const WINDOW: [f32; 2] = [1280., 720.];

/// A built presentation whose pack's HUD is `controls`, which may use the pack's `pack_button`.
fn presentation(controls: &serde_json::Value) -> UiPresentationRuntime {
    let state =
        |text: &str| serde_json::json!({"type":"label", "text":text, "size":["default",12]});
    let hud = serde_json::json!({"namespace":"hud",
        "hud_screen":{"type":"screen", "controls":controls},
        "pack_button":{"type":"button", "size":[20,20], "prevent_touch_input":true,
            "default_control":"default", "pressed_control":"pressed",
            "controls":[{"default":state("up")}, {"pressed":state("down")}],
            "button_mappings":[{"from_button_id":"button.menu_select", "to_button_id":"$select",
                "mapping_type":"pressed", "button_up_right_of_first_refusal":true}]}
    });
    let mut presentation = crate::test_support::mini_engine_presentation();
    presentation.set_server_ui_pack(&ServerUiPack {
        ui_layers: vec![vec![
            (
                "ui/_ui_defs.json".into(),
                br#"{"ui_defs":["ui/hud_screen.json"]}"#.to_vec(),
            ),
            ("ui/hud_screen.json".into(), hud.to_string().into_bytes()),
        ]],
        ..Default::default()
    });
    presentation.enable_touch_controls(true);
    presentation.set_touch_control_mode(TouchControlMode::Touch);
    build(&mut presentation);
    presentation
}

/// A HUD with a slot 7 button and a cycle button.
fn button_presentation() -> UiPresentationRuntime {
    presentation(&serde_json::json!([
        {"seven@hud.pack_button":{"$select":"button.slot_7", "offset":[-60,0]}},
        {"next@hud.pack_button":{"$select":"button.hotbar_inventory_right"}}
    ]))
}

fn build(presentation: &mut UiPresentationRuntime) {
    presentation
        .build(
            &player_state::PlayerState::new(1),
            &UiRuntime::new(1),
            0,
            WINDOW.map(|side| side as u32),
            ui::DpiScale::new(1.).unwrap(),
        )
        .unwrap();
}

/// The normalized window position of the centre of the control in `frame` that `found` picks.
fn center(frame: &EngineFrame, found: impl Fn(&HitRegion) -> bool) -> [f32; 2] {
    let rect = frame.hits.iter().find(|hit| found(hit)).unwrap().rect;
    [
        (frame.origin[0] + (rect.x + rect.w / 2.) as f32 * frame.scale) / WINDOW[0],
        (frame.origin[1] + (rect.y + rect.h / 2.) as f32 * frame.scale) / WINDOW[1],
    ]
}

/// The normalized window position of the HUD control named `name`.
fn hud_center(presentation: &UiPresentationRuntime, name: &str) -> [f32; 2] {
    let frame = presentation.screens.touch.hud.as_ref().unwrap();
    center(frame, |hit| hit.name == name)
}

/// How many of the pack's buttons draw their pressed control.
fn pressed(presentation: &UiPresentationRuntime) -> usize {
    presentation
        .hud_draw_nodes()
        .iter()
        .filter(|node| matches!(&node.draw, json_ui::Draw::Text { text, .. } if text == "down"))
        .count()
}

/// The window position of the on-screen control `id`.
fn overlay_center(presentation: &UiPresentationRuntime, id: u16) -> [f32; 2] {
    let frame = presentation.screens.touch.frame.as_ref().unwrap();
    center(frame, |hit| control_id(hit.pressed.as_deref()) == Some(id))
}

/// Only a button without `prevent_touch_input` turns the camera when dragged.
#[test]
fn pack_buttons_reach_the_hotbar_controls() {
    let presentation = presentation(&serde_json::json!([
        {"seven@hud.pack_button":{"$select":"button.slot_7", "offset":[-60,0]}},
        {"next@hud.pack_button":{"$select":"button.hotbar_inventory_right"}},
        {"eight@hud.pack_button":{"$select":"button.slot_8", "offset":[60,0],
            "prevent_touch_input":false}}
    ]));
    for (name, id, can_look) in [
        ("seven", touch::HOTBAR_7, false),
        ("next", touch::HOTBAR_NEXT, false),
        ("eight", touch::HOTBAR_8, true),
    ] {
        let region = presentation
            .gameplay_touch_region(hud_center(&presentation, name), WINDOW)
            .unwrap();
        assert_eq!((region.hit_id, region.can_look), (id, can_look), "{name}");
    }
}

/// An on-screen button takes the finger from a pack button or toggle under it, which still
/// answers everywhere else.
#[test]
fn on_screen_buttons_win_over_the_hud_controls_under_them() {
    let button = serde_json::json!({"cover@hud.pack_button":{
        "$select":"button.slot_7", "size":["100%","100%"]}});
    let toggle = serde_json::json!({"cover":{"type":"toggle", "size":["100%","100%"],
        "toggle_name":"cover", "button_mappings":[{"from_button_id":"button.menu_select",
            "to_button_id":"button.menu_select", "mapping_type":"pressed"}]}});
    for cover in [button, toggle] {
        let mut presentation = presentation(&serde_json::json!([cover]));
        for id in [touch::JUMP, touch::SNEAK] {
            let at = overlay_center(&presentation, id);
            let region = presentation.gameplay_touch_region(at, WINDOW).unwrap();
            assert_eq!(region.hit_id, id, "{cover}");
            for phase in [HudTouchPhase::Down, HudTouchPhase::Up] {
                assert!(!presentation.touch_hud(1, phase, at, WINDOW, 0.), "{cover}");
            }
        }
        let open = [0.5, 0.4];
        assert!(
            presentation.touch_hud(1, HudTouchPhase::Down, open, WINDOW, 0.),
            "{cover}"
        );
    }
}

/// An area keeps new fingers from steering, looking and the world, but the on-screen buttons drawn
/// over it still answer.
#[test]
fn a_pack_area_stops_steering_and_leaves_the_on_screen_buttons() {
    let presentation = presentation(&serde_json::json!([
        {"area":{"type":"input_panel", "size":["100%","100%"], "prevent_touch_input":true}}
    ]));
    for (control, id) in [
        (touch::JUMP, touch::JUMP),
        (touch::SNEAK, touch::SNEAK),
        (touch::JOYSTICK, touch::HUD_AREA),
    ] {
        let at = overlay_center(&presentation, control);
        let region = presentation.gameplay_touch_region(at, WINDOW).unwrap();
        assert_eq!((region.hit_id, region.can_look), (id, false));
    }
    let world = presentation.gameplay_touch_region([0.5, 0.4], WINDOW);
    assert_eq!(world.unwrap().hit_id, touch::HUD_AREA);
}

#[test]
fn a_pack_button_draws_its_pressed_control_under_a_finger() {
    let mut presentation = button_presentation();
    let at = hud_center(&presentation, "seven");
    assert_eq!(pressed(&presentation), 0);
    assert!(presentation.touch_hud(1, HudTouchPhase::Down, at, WINDOW, 0.));
    // A finger resting on the button leaves the HUD's frame repeating.
    assert!(!presentation.touch_hud(1, HudTouchPhase::Move, at, WINDOW, 0.));
    build(&mut presentation);
    assert_eq!(pressed(&presentation), 1);
    assert!(presentation.touch_hud(1, HudTouchPhase::Up, at, WINDOW, 0.));
    build(&mut presentation);
    assert_eq!(pressed(&presentation), 0);

    presentation.touch_hud(1, HudTouchPhase::Down, at, WINDOW, 0.);
    presentation.enable_touch_controls(false);
    build(&mut presentation);
    assert_eq!(pressed(&presentation), 0);
}

/// The open utility dropdown covers the HUD, so its presses never reach a button beneath it.
#[test]
fn the_open_dropdown_keeps_presses_off_the_hud() {
    let mut presentation = button_presentation();
    let at = hud_center(&presentation, "seven");
    presentation.toggle_touch_utilities();
    assert!(!presentation.touch_hud(1, HudTouchPhase::Down, at, WINDOW, 0.));
}

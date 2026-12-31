//! Buttons a resource pack adds to the HUD reach the same touch controls as the built-in hotbar.

use super::*;
use crate::ui_runtime::presentation::ServerUiPack;

const WINDOW: [f32; 2] = [1280., 720.];
const TABLET: [f32; 2] = [2048., 1536.];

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
    build(&mut presentation, WINDOW);
    presentation
}

/// A HUD with a slot 7 button and a cycle button.
fn button_presentation() -> UiPresentationRuntime {
    presentation(&serde_json::json!([
        {"seven@hud.pack_button":{"$select":"button.slot_7", "offset":[-60,0]}},
        {"next@hud.pack_button":{"$select":"button.hotbar_inventory_right"}}
    ]))
}

fn build(presentation: &mut UiPresentationRuntime, window: [f32; 2]) {
    presentation
        .build(
            &player_state::PlayerState::new(1),
            &UiRuntime::new(1),
            0,
            window.map(|side| side as u32),
            ui::DpiScale::new(1.).unwrap(),
        )
        .unwrap();
}

/// The normalized `window` position of the centre of the control in `frame` that `found` picks.
fn center(frame: &EngineFrame, window: [f32; 2], found: impl Fn(&HitRegion) -> bool) -> [f32; 2] {
    let rect = frame.hits.iter().find(|hit| found(hit)).unwrap().rect;
    [
        (frame.origin[0] + (rect.x + rect.w / 2.) as f32 * frame.scale) / window[0],
        (frame.origin[1] + (rect.y + rect.h / 2.) as f32 * frame.scale) / window[1],
    ]
}

/// The normalized `window` position of the HUD control named `name`.
fn hud_center(presentation: &UiPresentationRuntime, name: &str, window: [f32; 2]) -> [f32; 2] {
    let frame = presentation.screens.touch.hud.as_ref().unwrap();
    center(frame, window, |hit| hit.name == name)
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
    center(frame, WINDOW, |hit| {
        control_id(hit.pressed.as_deref()) == Some(id)
    })
}

/// Slot and cycle buttons act on release. Only a button without `prevent_touch_input` can pan.
#[test]
fn pack_buttons_reach_the_hotbar_controls() {
    let mut presentation = presentation(&serde_json::json!([
        {"seven@hud.pack_button":{"$select":"button.slot_7", "offset":[-60,0]}},
        {"next@hud.pack_button":{"$select":"button.hotbar_inventory_right"}},
        {"eight@hud.pack_button":{"$select":"button.slot_8", "offset":[60,0],
            "prevent_touch_input":false}},
        {"cells":{"type":"collection_panel", "size":[20,20], "offset":[0,60],
            "collection_name":"hotbar_items", "controls":[
                {"slot@hud.pack_button":{"$select":"button.hotbar_select", "collection_index":4,
                    "bindings":[{"binding_type":"collection_details",
                        "binding_collection_name":"hotbar_items"}]}}
            ]}}
    ]));
    for (name, id, can_look) in [
        ("seven", touch::HOTBAR_7, false),
        ("next", touch::HOTBAR_NEXT, false),
        ("eight", touch::HOTBAR_8, true),
        ("slot", touch::HOTBAR_5, false),
    ] {
        let at = hud_center(&presentation, name, WINDOW);
        let region = presentation.gameplay_touch_region(at, WINDOW).unwrap();
        assert_eq!((region.hit_id, region.can_look), (id, can_look), "{name}");
        assert_eq!(
            presentation.touch_hud(1, HudTouchPhase::Down, at, WINDOW, 0.),
            (true, None)
        );
        assert_eq!(
            presentation.touch_hud(1, HudTouchPhase::Up, at, WINDOW, 0.),
            (true, Some(id))
        );
    }
}

/// A gamepad-only mapping can precede a touch mapping on the same button.
#[test]
fn gamepad_first_buttons_release_the_touch_action() {
    for (gamepad, touch_action, expected) in [
        ("button.slot_8", "button.slot_7", touch::HOTBAR_7),
        (
            "button.hotbar_inventory_button",
            "button.hotbar_inventory_right",
            touch::HOTBAR_NEXT,
        ),
    ] {
        let mut presentation = presentation(&serde_json::json!([
            {"mixed":{"type":"button", "size":[20,20], "button_mappings":[
                {"from_button_id":"button.menu_select", "to_button_id":gamepad,
                    "input_mode_condition":"gamepad", "mapping_type":"pressed"},
                {"from_button_id":"button.menu_select", "to_button_id":touch_action,
                    "input_mode_condition":"not_gamepad", "mapping_type":"pressed"}
            ]}}
        ]));
        let at = hud_center(&presentation, "mixed", WINDOW);
        let region = presentation.gameplay_touch_region(at, WINDOW).unwrap();
        assert_eq!(
            presentation.touch_hud(1, HudTouchPhase::Down, at, WINDOW, 0.),
            (true, None)
        );
        assert_eq!(
            presentation.touch_hud(1, HudTouchPhase::Up, at, WINDOW, 0.),
            (true, Some(expected))
        );
        assert_eq!(region.hit_id, expected);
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
        for id in [touch::JUMP, touch::SNEAK, touch::ATTACK] {
            if id == touch::ATTACK {
                presentation.set_touch_control_mode(TouchControlMode::Crosshair);
                build(&mut presentation, WINDOW);
            }
            let at = overlay_center(&presentation, id);
            let region = presentation.gameplay_touch_region(at, WINDOW).unwrap();
            assert_eq!(region.hit_id, id, "{cover}");
            for phase in [HudTouchPhase::Down, HudTouchPhase::Up] {
                assert_eq!(
                    presentation.touch_hud(1, phase, at, WINDOW, 0.),
                    (false, None),
                    "{cover}"
                );
            }
        }
        let open = [0.5, 0.4];
        assert_eq!(
            presentation.touch_hud(1, HudTouchPhase::Down, open, WINDOW, 0.),
            (true, None),
            "{cover}"
        );
    }
}

/// The D-pad's empty corners, which cover a tablet's first hotbar slots, leave taps to the HUD. Its
/// arrows, including the diagonals shown while it is held forward, do not.
#[test]
fn the_dpad_keeps_only_its_arrows_from_the_hud() {
    let mut presentation = presentation(&serde_json::json!([
        {"one@hud.pack_button":{"$select":"button.slot_1", "offset":[-80,0],
            "anchor_from":"bottom_middle", "anchor_to":"bottom_middle"}},
        {"down@hud.pack_button":{"$select":"button.slot_8", "offset":[66,-15],
            "anchor_from":"bottom_left", "anchor_to":"bottom_left"}},
        {"top_left@hud.pack_button":{"$select":"button.slot_9", "offset":[15,-118],
            "anchor_from":"bottom_left", "anchor_to":"bottom_left"}}
    ]));
    presentation.set_touch_control_mode(TouchControlMode::Classic);
    build(&mut presentation, TABLET);
    let [one, down, top_left] =
        ["one", "down", "top_left"].map(|name| hud_center(&presentation, name, TABLET));
    let region = |presentation: &UiPresentationRuntime, at: [f32; 2]| {
        presentation.gameplay_touch_region(at, TABLET).unwrap()
    };

    let pad = region(&presentation, down);
    assert_eq!(pad.hit_id, touch::DPAD);
    assert_eq!(
        presentation.touch_hud(1, HudTouchPhase::Down, down, TABLET, 0.),
        (false, None)
    );
    let mut fingers = semantic_input::TouchControlState::default();
    assert!(fingers.begin(1, down, 1, Some(pad)));
    assert_eq!(fingers.sample()[0].delta, [0., -1.]);

    let TouchBounds { min, max } = pad.bounds;
    for slot in [one, top_left] {
        assert!((0..2).all(|axis| min[axis] < slot[axis] && slot[axis] < max[axis]));
    }
    assert_eq!(region(&presentation, one).hit_id, touch::HOTBAR_1);
    assert_eq!(
        presentation.touch_hud(2, HudTouchPhase::Down, one, TABLET, 0.),
        (true, None)
    );

    // An empty corner with no HUD control under it stays part of the pad.
    let bottom_left = [
        min[0] + (max[0] - min[0]) / 6.,
        max[1] - (max[1] - min[1]) / 6.,
    ];
    assert_eq!(region(&presentation, bottom_left).hit_id, touch::DPAD);

    assert_eq!(region(&presentation, top_left).hit_id, touch::HOTBAR_9);
    let up = [(min[0] + max[0]) / 2., top_left[1]];
    assert!(fingers.move_to(1, up, 2));
    presentation.set_touch_contacts(fingers.sample());
    assert_eq!(region(&presentation, top_left).hit_id, touch::DPAD);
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
    let at = hud_center(&presentation, "seven", WINDOW);
    assert_eq!(pressed(&presentation), 0);
    assert_eq!(
        presentation.touch_hud(1, HudTouchPhase::Down, at, WINDOW, 0.),
        (true, None)
    );
    // A finger resting on the button leaves the HUD's frame repeating.
    assert_eq!(
        presentation.touch_hud(1, HudTouchPhase::Move, at, WINDOW, 0.),
        (false, None)
    );
    build(&mut presentation, WINDOW);
    assert_eq!(pressed(&presentation), 1);
    assert_eq!(
        presentation.touch_hud(1, HudTouchPhase::Up, at, WINDOW, 0.),
        (true, Some(touch::HOTBAR_7))
    );
    build(&mut presentation, WINDOW);
    assert_eq!(pressed(&presentation), 0);

    presentation.touch_hud(1, HudTouchPhase::Down, at, WINDOW, 0.);
    presentation.enable_touch_controls(false);
    build(&mut presentation, WINDOW);
    assert_eq!(pressed(&presentation), 0);
}

/// The open utility dropdown covers the HUD, so its presses never reach a button beneath it.
#[test]
fn the_open_dropdown_keeps_presses_off_the_hud() {
    let mut presentation = button_presentation();
    let at = hud_center(&presentation, "seven", WINDOW);
    presentation.toggle_touch_utilities();
    assert_eq!(
        presentation.touch_hud(1, HudTouchPhase::Down, at, WINDOW, 0.),
        (false, None)
    );
}

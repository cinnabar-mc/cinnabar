//! How a pack's paper dolls turn on a screen, which skin they wear and where they may be drawn.

use serde_json::{Value, json};
use ui::UiVisual;

use super::live_doll_tests::{
    build, launcher_pixels, open_inventory, presentation, properties, session, session_pixels,
};
use super::*;

/// A pack's doll control with `data` over the shared properties.
fn control(live: Option<bool>, rotation: &str, data: Value) -> Value {
    let mut doll = json!(properties(live, rotation));
    doll["type"] = json!("custom");
    doll["renderer"] = json!("paper_doll_renderer");
    doll["size"] = json!([60, 117]);
    for (name, value) in data.as_object().unwrap() {
        doll[name] = value.clone();
    }
    json!({"doll": doll})
}

/// The body yaw the doll drew at each of `times`, in milliseconds.
fn yaws(control: &Value, times: &[u64]) -> Vec<f32> {
    let stream = session();
    let mut ui = presentation(&stream);
    let (player, runtime) = open_inventory(&mut ui, json!([control]));
    times
        .iter()
        .map(|now| {
            build(&mut ui, &player, &runtime, *now);
            ui.menu_player_preview_angles()[0]
        })
        .collect()
}

/// `rotation: auto` held its starting angle.
#[test]
fn an_auto_doll_turns_from_its_starting_rotation_at_a_steady_rate() {
    for live in [None, Some(true)] {
        let doll = control(
            live,
            "auto",
            json!({"property_bag": {"#skin_rotation": true}}),
        );
        let every = yaws(&doll, &[5_000, 5_500, 6_000, 7_000]);
        assert_eq!(every[0], 30.0, "{live:?}: the doll starts as authored");
        let turned: Vec<_> = every.iter().map(|yaw| yaw - every[0]).collect();
        assert!(turned[1].abs() > 1.0, "{live:?}: {turned:?}");
        assert!((turned[2] - turned[1] * 2.0).abs() < 1e-2, "{turned:?}");
        assert!((turned[3] - turned[1] * 4.0).abs() < 1e-2, "{turned:?}");
        // The turn follows the clock, not the frames drawn.
        assert!((yaws(&doll, &[5_000, 7_000])[1] - every[3]).abs() < 1e-2);
    }
}

/// Only `auto` turns by itself, and a pack can hold it still through its `#skin_rotation`.
#[test]
fn other_dolls_hold_their_starting_rotation() {
    for doll in [
        control(Some(true), "gesture_x", json!({})),
        control(Some(true), "none", json!({})),
        control(
            Some(true),
            "auto",
            json!({"property_bag": {"#skin_rotation": false}}),
        ),
    ] {
        assert_eq!(yaws(&doll, &[0, 1_000, 2_000]), [30.0; 3], "{doll}");
    }
}

/// The texels each drawn doll samples.
fn textures(ui: &UiPresentationRuntime) -> Vec<Vec<u8>> {
    let pages = ui.images.textures.pages();
    let frame = ui.publication.last_frame.as_ref().unwrap();
    frame
        .nodes
        .iter()
        .filter_map(|node| match node.visual() {
            UiVisual::Mesh(mesh) | UiVisual::TintedMesh { mesh, .. } => {
                let page = usize::from(mesh.batches()[0].texture_page);
                Some(pages[page].pixels().to_vec())
            }
            _ => None,
        })
        .collect()
}

/// A doll modelled on the launcher's skin wore the session's texture, whose canvas and layout a
/// server may have changed.
#[test]
fn a_doll_wears_the_skin_its_model_was_built_from() {
    let stream = session();
    for (live, skin) in [(None, launcher_pixels()), (Some(true), session_pixels())] {
        let mut ui = presentation(&stream);
        let (player, runtime) =
            open_inventory(&mut ui, json!([control(live, "gesture_x", json!({}))]));
        build(&mut ui, &player, &runtime, 0);
        assert!(textures(&ui) == [skin], "{live:?}: another skin's texture");
    }
}

/// Server forms left every player renderer blank.
#[test]
fn a_server_form_draws_its_player_models() {
    use crate::test_support::{mini_carrier, pack_harness::action_form};
    let stream = session();
    for (live, skin) in [(None, launcher_pixels()), (Some(true), session_pixels())] {
        let mut ui = presentation(&stream);
        ui.enable_json_ui_inline(mini_carrier()).unwrap();
        let mut player = player_state::PlayerState::new(1);
        let mut runtime = action_form(&mut player, "Cosmetics", &["Equip"]);
        let form = json!({"namespace": "server_form", "main_screen_content": {
            "type": "panel", "size": ["100%", "100%"],
            "controls": [control(live, "auto", json!({}))]
        }});
        runtime.set_server_ui(Some(std::sync::Arc::new(
            crate::ui_runtime::presentation::ServerUiPack {
                ui_layers: vec![vec![(
                    "ui/server_form.json".into(),
                    form.to_string().into_bytes(),
                )]],
                ..Default::default()
            },
        )));
        ui.hud.hud_frame.player_preview = ui.player_preview_icon();
        let mut yaws = Vec::new();
        // An unchanged form repeats its retained paint, which must not stop the turn.
        for now in [0, 500, 1_000] {
            build(&mut ui, &player, &runtime, now);
            assert!(textures(&ui) == [skin.clone()], "{live:?} at {now}");
            yaws.push(ui.menu_player_preview_angles()[0]);
        }
        assert!(
            yaws[0] == 30.0 && yaws[1] != yaws[0] && yaws[2] != yaws[1],
            "{yaws:?}"
        );
    }
}

/// A pack's toggle swaps a turning doll for one the player drags, which keeps its turn.
#[test]
fn dragging_a_gesture_doll_turns_it_until_the_release() {
    let stream = session();
    let mut ui = presentation(&stream);
    // The control tracking the gesture is wider than the doll it holds.
    let tracked = json!({"stage": {
        "type": "input_panel", "size": [120, 117], "gesture_tracking_button": "button.turn_doll",
        "button_mappings": [{"from_button_id": "button.menu_select",
            "to_button_id": "button.turn_doll", "mapping_type": "pressed"}],
        "controls": [control(Some(true), "gesture_x", json!({}))]
    }});
    let (player, mut runtime) = open_inventory(&mut ui, json!([tracked]));
    build(&mut ui, &player, &runtime, 0);
    let yaw = |ui: &UiPresentationRuntime| ui.menu_player_preview_angles()[0];
    assert_eq!(yaw(&ui), 30.0);
    let stage = &ui.engine_container_frame().unwrap().hits[0].rect;
    let centre = [stage.x + stage.w / 2.0, stage.y + stage.h / 2.0].map(|edge| edge as f32);
    assert!(ui.container_doll_at(centre));
    assert!(ui.container_doll_at([centre[0] - 55.0, centre[1]]));
    assert!(!ui.container_doll_at([centre[0] - 65.0, centre[1]]));

    let state = runtime.screen_state_mut();
    assert!(
        !state.drag_doll(centre[0], false, false),
        "nothing holds it"
    );
    assert!(state.drag_doll(centre[0], true, false));
    assert!(state.holds_gesture());
    assert!(state.drag_doll(centre[0] + 20.0, false, false));
    build(&mut ui, &player, &runtime, 50);
    assert_eq!(yaw(&ui).rem_euclid(360.0), 10.0);
    let state = runtime.screen_state_mut();
    assert!(
        state.drag_doll(centre[0] - 20.0, false, true),
        "off the doll"
    );
    assert!(!state.drag_doll(centre[0] + 40.0, false, false), "released");
    build(&mut ui, &player, &runtime, 100);
    assert_eq!(yaw(&ui).rem_euclid(360.0), 50.0);
}

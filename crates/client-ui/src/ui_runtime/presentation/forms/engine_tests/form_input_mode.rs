//! A server pack's form follows the runtime's input mode.

use semantic_input::InputMode;

use super::super::{ServerUiPack, pack_harness};
use crate::{test_support::mini_engine_presentation, ui_runtime::UiRuntime};

const PACK: &str = r##"{ "namespace": "server_form", "form_button": { "controls": [
    { "touch": { "type": "button", "ignored": "(not $touch)" } },
    { "desktop": { "type": "button", "ignored": "$touch" } },
    { "gamepad": { "type": "button", "bindings": [ { "binding_type": "global",
        "binding_name": "#is_using_gamepad", "binding_name_override": "#visible" } ] } }
] } }"##;

#[test]
fn an_open_server_form_follows_the_runtime_input_mode() {
    let mut player = player_state::PlayerState::new(1);
    let mut presentation = mini_engine_presentation();
    presentation.set_server_ui_pack(&ServerUiPack {
        ui_layers: vec![vec![("ui/server_form.json".into(), PACK.into())]],
        ..Default::default()
    });
    let mut runtime = pack_harness::action_form(&mut player, "Shop", &["Buy"]);
    let identity = runtime.server_forms().active().unwrap().identity;
    let mut shown = |runtime: &UiRuntime| {
        pack_harness::render(&mut presentation, runtime, [1280, 720], 1.0);
        let frame = presentation.form_engine_frame(identity).unwrap();
        ["touch", "desktop", "gamepad"].map(|name| frame.hits.iter().any(|hit| hit.name == name))
    };
    assert_eq!(shown(&runtime), [false, true, false]);
    for (mode, expected) in [
        (InputMode::Touch, [true, false, false]),
        (InputMode::GamePad, [false, true, true]),
        (InputMode::KeyboardMouse, [false, true, false]),
    ] {
        assert!(runtime.set_input_mode(mode));
        assert_eq!(shown(&runtime), expected, "{mode:?}");
        assert!(
            !runtime.set_input_mode(mode),
            "an unchanged mode redraws nothing"
        );
    }
}

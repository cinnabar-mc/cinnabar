use json_ui::InputMode;

use super::*;

/// One button per branch a pack gates on the input mode.
fn gated_form() -> Catalog {
    catalog(
        json!({"type":"panel","size":[200,100],"controls":[
            {"touch":{"type":"button","ignored":"(not $touch)"}},
            {"desktop":{"type":"button","ignored":"$touch"}},
            {"gamepad":{"type":"button","bindings":[{
                "binding_type":"global","binding_name":"#is_using_gamepad",
                "binding_name_override":"#visible"
            }]}}
        ]}),
        json!({}),
    )
}

/// The branches a frame in `mode` shows.
fn shown(form: &mut FormEngine, mode: InputMode) -> Vec<String> {
    form.set_form_input_mode(mode);
    let (frame, _) = paint(form, 0.0, |engine, frame| {
        engine.render(&model(), &ViewState::default(), frame)
    });
    let mut names: Vec<_> = frame.hits.iter().map(|hit| hit.name.clone()).collect();
    names.sort();
    names
}

// An open form follows each change of device and rebuilds for nothing else.
#[test]
fn a_form_rebinds_only_when_the_input_mode_changes() {
    let mut form = engine(gated_form());
    let switches: [(InputMode, &[&str]); 4] = [
        (InputMode::Mouse, &["desktop"]),
        (InputMode::Touch, &["touch"]),
        (InputMode::Gamepad, &["desktop", "gamepad"]),
        (InputMode::Mouse, &["desktop"]),
    ];
    for (step, (mode, expected)) in switches.into_iter().enumerate() {
        for frame in 0..3 {
            assert_eq!(shown(&mut form, mode), expected, "{mode:?} frame {frame}");
            assert_eq!(form.passes, [step + 1; 2], "{mode:?} frame {frame}");
        }
    }
}

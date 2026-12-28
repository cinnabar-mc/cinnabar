//! A form frame without input reports a change only when what the form shows changed.

use super::{paste_tests::selected_edit_box, *};
use crate::ui_runtime::presentation::forms::{pack_harness, tests::mini_engine_presentation};

/// Runs a frame at `now` with nothing but the pointer at `cursor`: whether the form changed.
pub(super) fn step(
    runtime: &mut UiRuntime,
    frame: &EngineFrame,
    cursor: Option<UiPoint>,
    now: f64,
) -> bool {
    drive(
        runtime,
        frame,
        EngineInput {
            press_shortcuts: Vec::new(),
            touch: false,
            cursor,
            keys: &[],
            pointer: PointerButtons::default(),
            pointer_edges: Vec::new(),
            wheel: Vec::new(),
            typed: Vec::new(),
            menu_cancel: None,
            now,
            animator: None,
        },
    )
}

#[test]
fn a_pointer_changes_the_form_only_by_reaching_or_leaving_a_control() {
    let mut player_runtime = player_state::PlayerState::new(1);
    let mut runtime = pack_harness::action_form(&mut player_runtime, "Shop", &["Buy"]);
    let mut presentation = mini_engine_presentation();
    presentation
        .build(
            &player_runtime,
            &runtime,
            0,
            [1280, 720],
            ui::DpiScale::new(1.0).unwrap(),
        )
        .unwrap();
    let identity = runtime.server_forms().active().unwrap().identity;
    let frame = presentation.form_engine_frame(identity).unwrap();
    let button = frame
        .hits
        .iter()
        .find(|hit| hit.collection_index == Some(0))
        .unwrap();
    let at = |offset: f64| {
        UiPoint::new(
            frame.origin[0] + (button.rect.x + offset) as f32 * frame.scale,
            frame.origin[1] + (button.rect.y + 1.0) as f32 * frame.scale,
        )
        .ok()
    };
    assert!(step(&mut runtime, frame, at(1.0), 0.0), "reaching it");
    assert!(!step(&mut runtime, frame, at(1.0), 0.1), "resting on it");
    assert!(!step(&mut runtime, frame, at(2.0), 0.2), "moving over it");
    assert!(step(&mut runtime, frame, None, 0.3), "leaving it");
    assert!(!step(&mut runtime, frame, None, 0.4), "staying away");
}

#[test]
fn a_selected_edit_box_changes_the_form_only_when_its_caret_blinks() {
    let (mut runtime, frame) = selected_edit_box(10);
    let blink = json_ui::CARET_BLINK_SECONDS;
    // The first frame shows the fixture's focus as hover.
    assert!(step(&mut runtime, &frame, None, 0.0));
    assert!(!step(&mut runtime, &frame, None, blink * 0.5));
    assert!(step(&mut runtime, &frame, None, blink * 1.25));
    assert!(!step(&mut runtime, &frame, None, blink * 1.5));
}

#[test]
fn custom_form_focus_skips_decorations_in_the_installed_template() {
    let Some(mut presentation) = pack_harness::engine_presentation() else {
        eprintln!(
            "skipping custom_form_focus_skips_decorations_in_the_installed_template: missing local UI carrier"
        );
        return;
    };
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = crate::ui_runtime::presentation::forms::compatibility_tests::replay(
        &mut player,
        crate::ui_runtime::presentation::forms::compatibility_tests::CONTROLS,
        false,
    );
    pack_harness::render(&mut presentation, &runtime, [960, 540], 1.0);
    let identity = runtime.server_forms().active().unwrap().identity;
    let frame = presentation.form_engine_frame(identity).unwrap();
    let toggle = frame
        .hits
        .iter()
        .find(|hit| hit.kind == HitKind::Toggle && hit.collection_index == Some(3))
        .unwrap();
    step(&mut runtime, frame, None, 0.0);
    let view = &runtime.server_forms().engine().view;
    assert_eq!(view.focused.as_ref(), Some(&toggle.key));
    assert_eq!(view.hovered, view.focused);
}

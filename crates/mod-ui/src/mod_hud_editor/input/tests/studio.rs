//! Toolbar actions and history use the real input boundary.

use super::*;
use ui::mod_panel::FieldModifiers;

mod amendment;

struct Art;
impl json_ui::TextMeasure for Art {
    /// Geometry tests need no glyph metrics.
    fn extent(&self, _: &str) -> [f64; 2] {
        [0.; 2]
    }
}
impl json_ui::TextureSource for Art {
    /// Geometry tests have no external artwork.
    fn texture(&self, _: &str) -> Option<json_ui::TextureMeta> {
        None
    }
}

/// Builds actual scaled card hit regions and retains one action for a focused input test.
fn frame(editor: &mut HudEditor, action: &str) -> [f32; 2] {
    let catalog = template::catalog(&editor.draft, editor.viewport, editor.toolbar_scale).unwrap();
    let root = json_ui::resolve(&catalog, SCREEN, &Context::default())
        .control
        .unwrap();
    let bound = json_ui::bind(&root, &editor.data(), &json_ui::EmptyLibrary);
    let (laid, report) = json_ui::layout_with(
        &bound,
        editor.viewport,
        &json_ui::LayoutEnv {
            text: &Art,
            textures: &Art,
        },
        &editor.view,
    );
    let mut hit = json_ui::hit_regions(&laid)
        .into_iter()
        .find(|hit| hit.pressed.as_deref() == Some("hud.card:0"))
        .unwrap();
    let point = [
        (hit.rect.x + hit.rect.w * 0.5) as f32,
        (hit.rect.y + hit.rect.h * 0.5) as f32,
    ];
    hit.pressed = Some(action.into());
    editor.frame = Some(EngineFrame {
        hits: vec![hit].into(),
        report,
        cancel_target: None,
        origin: [0.; 2],
        scale: 1.,
        panel: None,
        edit_texts: Vec::new(),
        top: Vec::new(),
    });
    point
}

/// Applies a toolbar action through a painted hit's pressed route.
fn press(editor: &mut HudEditor, action: &str) {
    let point = frame(editor, action);
    editor.pointer(point, true, true);
}

#[test]
fn studio_history_covers_move_resize_nudge_reset_and_redo() {
    let mut editor = editor();
    editor.draft.resizable = true;
    let mut states = vec![editor.snapshot(true)];
    // One complete pointer gesture is one step, regardless of intermediate samples.
    let point = frame(&mut editor, "hud.card:0");
    editor.pointer(point, true, true);
    for delta in [20., 40., 60.] {
        editor.pointer([point[0] + delta, point[1] + delta], false, true);
    }
    editor.pointer([point[0] + 60., point[1] + 60.], false, false);
    states.push(editor.snapshot(true));
    let point = frame(&mut editor, "hud.resize:0:3");
    editor.pointer(point, true, true);
    editor.pointer([point[0] + 20., point[1] + 20.], false, false);
    states.push(editor.snapshot(true));
    editor.key("ArrowRight");
    states.push(editor.snapshot(true));
    press(&mut editor, "hud.reset");
    states.push(editor.snapshot(true));
    for pair in states.windows(2) {
        assert_ne!(
            pair[0].placements, pair[1].placements,
            "every tested action must create an edit"
        );
    }
    for expected in states.iter().rev().skip(1) {
        editor.step_history(false);
        assert_eq!(editor.snapshot(true), *expected);
    }
    assert_eq!(editor.history.available(), [false, true]);
    for expected in states.iter().skip(1) {
        editor.step_history(true);
        assert_eq!(editor.snapshot(true), *expected);
    }
    assert_eq!(editor.history.available(), [true, false]);
}

#[test]
fn studio_undo_and_cancellation_roll_back_an_unfinished_gesture() {
    for undo in [false, true] {
        let mut editor = editor();
        let original = editor.draft.cards[0].clone();
        let point = frame(&mut editor, "hud.card:0");
        editor.pointer(point, true, true);
        editor.pointer([point[0] + 20., point[1] + 20.], false, true);
        assert_ne!(editor.draft.cards[0], original);
        if undo {
            editor.step_history(false);
        } else {
            editor.cancel_pointer_input();
        }
        assert_eq!(editor.draft.cards[0], original);
        assert!(editor.drag.is_none());
        assert_eq!(editor.history.available(), [false, false]);
        assert!(editor.result.is_none());
    }
}

#[test]
fn studio_history_truncates_old_steps_and_branches_only_on_a_real_edit() {
    let mut editor = editor();
    editor.selected = Some(0);
    for _ in 0..100 {
        editor.key("ArrowRight");
    }
    let end = cards::origin(&editor.draft.cards[0], editor.viewport);
    let mut steps = 0;
    while editor.history.available()[0] {
        editor.step_history(false);
        steps += 1;
    }
    assert!((50..100).contains(&steps));
    assert!(
        (end[0] - cards::origin(&editor.draft.cards[0], editor.viewport)[0] - f64::from(steps))
            .abs()
            < 0.01
    );
    assert!(editor.action("hud.grid"));
    assert!(editor.history.available()[1]);
    editor.key("ArrowDown");
    assert_eq!(editor.history.available(), [true, false]);
    let before = editor.snapshot(true);
    editor.step_history(true);
    assert_eq!(editor.snapshot(true), before);
}

#[test]
fn studio_keyboard_shortcuts_keep_the_physical_modifier_snapshot() {
    let mut editor = editor();
    editor.selected = Some(0);
    editor.key("ArrowRight");
    let moved = editor.draft.cards[0].clone();
    for command in [false, true] {
        let modifiers = FieldModifiers {
            control: !command,
            super_key: command,
            ..Default::default()
        };
        editor.host_key("KeyZ", FieldModifiers::default());
        assert_eq!(editor.draft.cards[0], moved);
        editor.host_key("KeyZ", modifiers);
        assert_ne!(editor.draft.cards[0], moved);
        editor.host_key(
            "KeyZ",
            FieldModifiers {
                shift: true,
                ..modifiers
            },
        );
        assert_eq!(editor.draft.cards[0], moved);
    }
    editor.host_key(
        "KeyZ",
        FieldModifiers {
            control: true,
            ..Default::default()
        },
    );
    editor.host_key(
        "KeyY",
        FieldModifiers {
            control: true,
            ..Default::default()
        },
    );
    assert_eq!(editor.draft.cards[0], moved);
}

#[test]
fn studio_reset_metadata_round_trips_through_undo_redo_and_save() {
    for move_first in [false, true] {
        let mut editor = editor();
        editor.selected = Some(0);
        if move_first {
            editor.key("ArrowRight");
        }
        editor.reset_layout();
        assert!(editor.snapshot(true).reset);
        editor.step_history(false);
        assert!(!editor.snapshot(true).reset);
        editor.step_history(true);
        editor.finish(true);
        assert!(editor.result.take().unwrap().reset);
    }
}

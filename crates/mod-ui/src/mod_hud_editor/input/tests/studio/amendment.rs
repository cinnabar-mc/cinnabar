//! Placement bindings and independent editor preferences follow the public contract.

use super::*;

#[test]
fn amendment_snap_and_grid_toggle_independently_and_shift_preserves_both() {
    let mut editor = editor();
    for (action, grid, snap) in [
        ("hud.grid", true, false),
        ("hud.snap", true, true),
        ("hud.grid", false, true),
        ("hud.snap", false, false),
    ] {
        press(&mut editor, action);
        let data = editor.data();
        assert_eq!(
            data.global_value("#grid_visible"),
            Some(&Scalar::Bool(grid))
        );
        let label = if snap { "Snap: ON" } else { "Snap: OFF" };
        assert_eq!(
            data.global_value("#snap_label"),
            Some(&Scalar::Text(label.into()))
        );
        editor.bypass_snap = true;
        assert_eq!(editor.data(), data);
        editor.bypass_snap = false;
    }
}

#[test]
fn amendment_grid_does_not_snap_movement_and_snap_controls_guides_and_grid() {
    for (grid, snap, bypass) in [
        (true, false, false),
        (false, true, false),
        (true, true, true),
    ] {
        let mut editor = editor();
        editor.grid = grid;
        editor.snap = snap;
        editor.bypass_snap = bypass;
        let point = frame(&mut editor, "hud.card:0");
        editor.pointer(point, true, true);
        editor.pointer([point[0] + 37., point[1] + 41.], false, true);
        let at = cards::origin(&editor.draft.cards[0], editor.viewport);
        let expected = if snap && !bypass {
            [40., 40.]
        } else {
            [37., 41.]
        };
        for axis in 0..2 {
            assert!((at[axis] - expected[axis]).abs() < 0.001);
        }
        editor.pointer([point[0] + 3., point[1] + 3.], false, true);
        assert_eq!(
            editor
                .drag
                .as_ref()
                .unwrap()
                .guides
                .iter()
                .any(Option::is_some),
            snap && !bypass
        );
    }
}

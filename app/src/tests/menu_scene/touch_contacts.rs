//! A resting finger leaves the HUD frame repeating; pressing, moving and lifting it each build one.

use super::fight_input::{fight_world, ui_input_ticks};
use super::*;
use crate::{
    semantic_controls::SemanticTouchTargets,
    ui_runtime::{
        gameplay_touch::drive_gameplay_touch_targets,
        presentation::{prepare_ui_runtime, publish_ui_runtime},
    },
};
use bevy::{
    ecs::message::Messages,
    input::touch::{TouchInput, TouchPhase},
    window::{PrimaryWindow, Window},
};
use semantic_input::touch;

/// Runs one frame: whether touch input marked the presentation changed, and whether the HUD built.
fn frame(world: &mut World) -> (bool, bool) {
    let before = ui_input_ticks(world);
    world
        .run_system_cached(drive_gameplay_touch_targets)
        .unwrap();
    let after = ui_input_ticks(world);
    assert_eq!(after[0], before[0], "touch marked the UI runtime changed");
    let built = world.resource::<UiPresentationResource>().frames_built();
    world.run_system_cached(prepare_ui_runtime).unwrap();
    world.run_system_cached(publish_ui_runtime).unwrap();
    world.increment_change_tick();
    let builds = world.resource::<UiPresentationResource>().frames_built() != built;
    (after[1] != before[1], builds)
}

/// Runs frames until the HUD repeats, then checks that it keeps repeating. Touch input marks
/// nothing throughout.
fn assert_rests(world: &mut World, what: &str) {
    test_time::eventually(what, || {
        let (marked, built) = frame(world);
        assert!(!marked, "{what}: touch marked the presentation changed");
        !built
    });
    for resting in 0..10 {
        assert_eq!(frame(world), (false, false), "{what}: frame {resting}");
    }
}

#[test]
fn a_resting_finger_repeats_the_hud_and_every_contact_change_builds_it() {
    let mut world = fight_world();
    world.init_resource::<SemanticTouchTargets>();
    world.init_resource::<Messages<TouchInput>>();
    let mut presentation = world.resource_mut::<UiPresentationResource>();
    // The controls paint over the HUD's own screen, which needs a definition.
    presentation.set_server_ui_pack(&ServerUiPack {
        ui_layers: vec![vec![
            (
                "ui/_ui_defs.json".into(),
                br#"{"ui_defs":["ui/hud_screen.json"]}"#.to_vec(),
            ),
            (
                "ui/hud_screen.json".into(),
                br#"{"namespace":"hud","hud_screen":{"type":"screen","absorbs_input":false,
                    "is_modal":false,"render_game_behind":true}}"#
                    .to_vec(),
            ),
        ]],
        ..Default::default()
    });
    presentation.enable_touch_controls(true);
    assert_rests(&mut world, "untouched controls");

    let (window, size) = world
        .query_filtered::<(Entity, &Window), With<PrimaryWindow>>()
        .single(&world)
        .map(|(entity, window)| (entity, [window.width(), window.height()]))
        .unwrap();
    let presentation = world.resource::<UiPresentationResource>();
    let stick = (0..400)
        .map(|cell| [(cell % 20) as f32 / 20.0, (cell / 20) as f32 / 20.0])
        .find(|at| {
            presentation
                .gameplay_touch_region(*at, size)
                .is_some_and(|region| region.hit_id == touch::JOYSTICK)
        })
        .expect("the painted stick takes touches");
    let moved = [stick[0] + 0.01, stick[1]];
    for (what, phase, at) in [
        ("a held stick", TouchPhase::Started, stick),
        ("a moved stick", TouchPhase::Moved, moved),
        ("a lifted finger", TouchPhase::Ended, moved),
    ] {
        world.write_message(TouchInput {
            phase,
            position: Vec2::new(at[0] * size[0], at[1] * size[1]),
            window,
            force: None,
            id: 1,
        });
        assert_eq!(frame(&mut world), (true, true), "{what} must build the HUD");
        assert_rests(&mut world, what);
    }
}

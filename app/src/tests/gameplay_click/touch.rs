//! Gameplay input from touches on the world and on-screen buttons.

use super::*;
use crate::{
    camera::freeform_pick::FreeformPickPoint, melee::MeleeTarget,
    ui_runtime::gameplay_touch::world_gestures::RAY_SETTLE_FRAMES,
};
use bevy::{
    input::touch::{TouchInput, TouchPhase, touch_screen_input_system},
    prelude::{Entity, PreUpdate, Vec2, With, World},
};
use gameplay::melee::Crosshair;
use protocol::PlayerInputFlags;
use std::time::Duration;

fn touch(app: &mut App, window: Entity, phase: TouchPhase, position: Vec2) {
    touch_frame(app, window, &[(phase, position)]);
}

/// Delivers consecutive samples for one platform id before the next update.
fn touch_frame(app: &mut App, window: Entity, events: &[(TouchPhase, Vec2)]) {
    for &(phase, position) in events {
        app.world_mut().write_message(TouchInput {
            window,
            id: 1,
            phase,
            position,
            force: None,
        });
    }
    app.update();
}

/// A gameplay app whose 1280x720 window, also returned, shows `presentation` under touch controls.
fn touch_app(mut presentation: UiPresentationRuntime) -> (App, Entity) {
    let mut app = gameplay_app(false);
    presentation.enable_touch_controls(true);
    presentation
        .build(
            app.world().resource::<PlayerRuntime>(),
            app.world().resource::<UiRuntimeResource>(),
            0,
            [1280, 720],
            ui::DpiScale::new(1.0).unwrap(),
        )
        .unwrap();
    app.insert_resource(UiPresentationResource(Box::new(presentation)))
        .init_resource::<FreeformPickPoint>()
        .init_resource::<MeleeTarget>()
        .add_message::<TouchInput>()
        .add_systems(PreUpdate, touch_screen_input_system);
    app.world_mut()
        .resource_mut::<MenuRuntime>()
        .set_touch_available(true);
    let window = app
        .world_mut()
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .single(app.world())
        .unwrap();
    app.world_mut()
        .get_mut::<Window>(window)
        .unwrap()
        .resolution
        .set(1280., 720.);
    app.update();
    (app, window)
}

/// Shows two pack buttons and an area that blocks world taps in the upper left.
fn pack_hud_app() -> (App, Entity) {
    let mut presentation = client_ui::test_support::mini_engine_presentation();
    presentation.set_server_ui_pack(&client_ui::ui_runtime::presentation::ServerUiPack {
        ui_layers: vec![vec![
            (
                "ui/_ui_defs.json".into(),
                br#"{"ui_defs":["ui/hud_screen.json"]}"#.to_vec(),
            ),
            (
                "ui/hud_screen.json".into(),
                br#"{"namespace":"hud","hud_screen":{"type":"screen","controls":[
                    {"seven":{"type":"button","size":[20,20],"prevent_touch_input":true,
                        "button_mappings":[{"from_button_id":"button.menu_select",
                            "to_button_id":"button.slot_7","mapping_type":"pressed"}]}},
                    {"eight":{"type":"button","size":[20,20],
                        "anchor_from":"bottom_middle","anchor_to":"bottom_middle",
                        "button_mappings":[{"from_button_id":"button.menu_select",
                            "to_button_id":"button.slot_8","mapping_type":"pressed"}]}},
                    {"area":{"type":"input_panel","size":[20,20],"prevent_touch_input":true,
                        "anchor_from":"top_left","anchor_to":"top_left"}}
                ]}}"#
                    .to_vec(),
            ),
        ]],
        ..Default::default()
    });
    touch_app(presentation)
}

/// A pack's HUD button selects its slot and turns the camera when dragged only without
/// `prevent_touch_input`, and a finger that starts in an area the pack keeps off the world neither
/// looks, attacks nor picks.
#[test]
fn pack_hud_buttons_select_slots_and_areas_stay_off_the_world() {
    let (mut app, window) = pack_hud_app();
    let pressed = |app: &App, action| {
        app.world()
            .resource::<SemanticInputSnapshot>()
            .phase(action)
            .pressed
    };
    let look = |app: &App| app.world().resource::<SemanticInputSnapshot>().look_delta();
    for (button, slot, turns) in [
        (Vec2::new(640., 360.), Action::Hotbar7, false),
        (Vec2::new(640., 715.), Action::Hotbar8, true),
    ] {
        touch(&mut app, window, TouchPhase::Started, button);
        assert!(pressed(&app, slot), "{slot:?}");
        let away = Vec2::new(400., 300.);
        // The first step passes the drag threshold and the second continues the drag.
        for position in [button - Vec2::new(60., 0.), away] {
            touch(&mut app, window, TouchPhase::Moved, position);
            assert_eq!(look(&app) != [0.; 2], turns, "{slot:?}");
        }
        touch(&mut app, window, TouchPhase::Ended, away);
        assert_eq!(look(&app), [0.; 2], "{slot:?}");
    }

    for (phase, position) in [
        (TouchPhase::Started, Vec2::new(5., 5.)),
        (TouchPhase::Moved, Vec2::new(400., 300.)),
        (TouchPhase::Ended, Vec2::new(400., 300.)),
    ] {
        touch(&mut app, window, phase, position);
        assert_eq!(look(&app), [0.; 2], "{phase:?}");
        assert!(!pressed(&app, Action::Attack) && !pressed(&app, Action::Use));
        assert_eq!(app.world().resource::<FreeformPickPoint>().0, None);
    }
}

/// Checks the net horizontal movement that reaches the camera in a 1280-wide window.
fn assert_swipe(app: &App, dx: f32) {
    let look = app.world().resource::<SemanticInputSnapshot>().look_delta();
    let pixels = look[0] / semantic_input::MAX_LOOK_DELTA_PER_FRAME * 1280. / 4.;
    assert!((pixels - dx).abs() < 0.001, "expected {dx}, got {pixels}");
}

#[test]
fn a_reused_hud_contact_does_not_redirect_the_world_swipe_on_lift() {
    for phase in [TouchPhase::Ended, TouchPhase::Canceled] {
        let (mut app, window) = pack_hud_app();
        let hud = Vec2::splat(5.);
        touch(&mut app, window, TouchPhase::Started, Vec2::new(800., 360.));
        touch(&mut app, window, TouchPhase::Moved, Vec2::new(840., 360.));
        assert_swipe(&app, 40.);
        touch_frame(
            &mut app,
            window,
            &[
                (TouchPhase::Ended, Vec2::new(844., 360.)),
                (TouchPhase::Started, hud),
                (phase, hud),
            ],
        );
        assert_swipe(&app, 4.);
    }
}

#[test]
fn a_world_tap_reusing_the_swipe_id_keeps_its_own_aim_and_action() {
    let (mut app, window) = touch_app(client_ui::test_support::mini_hud_presentation());
    let tap = Vec2::new(600., 360.);
    touch(&mut app, window, TouchPhase::Started, Vec2::new(800., 360.));
    touch(&mut app, window, TouchPhase::Moved, Vec2::new(840., 360.));
    assert_swipe(&app, 40.);
    touch_frame(
        &mut app,
        window,
        &[
            (TouchPhase::Ended, Vec2::new(844., 360.)),
            (TouchPhase::Started, tap),
            (TouchPhase::Ended, tap),
        ],
    );
    assert_swipe(&app, 4.);
    assert_eq!(
        app.world().resource::<FreeformPickPoint>().0,
        Some((tap / Vec2::new(1280., 720.)).to_array())
    );
    for _ in 0..RAY_SETTLE_FRAMES {
        app.update();
    }
    assert!(
        app.world()
            .resource::<SemanticInputSnapshot>()
            .phase(Action::Use)
            .pressed
    );
}

#[test]
fn two_swipes_reusing_one_id_in_a_frame_turn_by_their_combined_motion() {
    let (mut app, window) = touch_app(client_ui::test_support::mini_hud_presentation());
    touch_frame(
        &mut app,
        window,
        &[
            (TouchPhase::Started, Vec2::new(800., 360.)),
            (TouchPhase::Ended, Vec2::new(820., 360.)),
            (TouchPhase::Started, Vec2::new(600., 360.)),
            (TouchPhase::Ended, Vec2::new(588., 360.)),
        ],
    );
    assert_swipe(&app, 8.);
    assert_eq!(app.world().resource::<FreeformPickPoint>().0, None);
}

#[test]
fn joystick_swipe_keeps_a_reversal_within_one_frame() {
    for phase in [TouchPhase::Moved, TouchPhase::Ended] {
        let (mut app, window) = touch_app(client_ui::test_support::mini_hud_presentation());
        let at = |x: f32| Vec2::new(640. + x, 360.);
        touch(&mut app, window, TouchPhase::Started, at(0.));
        touch_frame(
            &mut app,
            window,
            &[(TouchPhase::Moved, at(12.)), (phase, at(9.))],
        );
        assert_swipe(&app, 9.);
        if phase == TouchPhase::Moved {
            touch(&mut app, window, TouchPhase::Ended, at(8.));
            assert_swipe(&app, -1.);
        }
        assert_eq!(app.world().resource::<FreeformPickPoint>().0, None);
    }
}

#[test]
fn scaled_joystick_swipe_waits_through_ten_physical_pixels() {
    for scale in [1.5, 3.] {
        let (mut app, window) = touch_app(client_ui::test_support::mini_hud_presentation());
        let mut win = app.world_mut().get_mut::<Window>(window).unwrap();
        win.resolution.set_scale_factor(scale);
        win.resolution.set(1280., 720.);
        let at = |dx: f32| Vec2::new((960. + dx) / scale, 360.);
        touch(&mut app, window, TouchPhase::Started, at(0.));
        touch(&mut app, window, TouchPhase::Moved, at(10.));
        assert_swipe(&app, 0.);
        touch(&mut app, window, TouchPhase::Ended, at(10.25));
        assert_swipe(&app, 10.25 / scale);
    }
}

#[test]
fn fractional_joystick_touch_at_ten_pixels_can_still_tap_or_mine() {
    for hold in [false, true] {
        let (mut app, window) = touch_app(client_ui::test_support::mini_hud_presentation());
        let scale = 3.5;
        let mut win = app.world_mut().get_mut::<Window>(window).unwrap();
        win.resolution.set_scale_factor(scale);
        win.resolution.set(1280., 720.);
        let at = |dx: f32| Vec2::new((1856.25 + dx) / scale, 360.);
        app.world_mut().resource_mut::<MeleeTarget>().crosshair = Some(Crosshair::Block);
        touch(&mut app, window, TouchPhase::Started, at(0.));
        touch(&mut app, window, TouchPhase::Moved, at(10.));
        assert_swipe(&app, 0.);
        app.update();
        if hold {
            app.world_mut()
                .resource_mut::<Time<Real>>()
                .advance_by(Duration::from_millis(400));
            app.update();
        } else {
            touch(&mut app, window, TouchPhase::Ended, at(10.));
        }
        let action = if hold { Action::Attack } else { Action::Use };
        assert!(
            app.world()
                .resource::<SemanticInputSnapshot>()
                .phase(action)
                .pressed
        );
    }
}

#[test]
fn scaled_classic_swipe_does_not_tap_after_a_fast_step() {
    let (mut app, window) = touch_app(client_ui::test_support::mini_hud_presentation());
    app.world_mut()
        .resource_mut::<UiPresentationResource>()
        .set_touch_control_mode(semantic_input::TouchControlMode::Classic);
    let mut win = app.world_mut().get_mut::<Window>(window).unwrap();
    win.resolution.set_scale_factor(3.);
    win.resolution.set(1280., 720.);
    touch(&mut app, window, TouchPhase::Started, Vec2::new(640., 360.));
    touch(&mut app, window, TouchPhase::Ended, Vec2::new(710., 360.));
    assert_swipe(&app, 70.);
    assert_eq!(app.world().resource::<FreeformPickPoint>().0, None);
}

#[test]
fn world_drags_scale_both_axes_and_respect_touch_inversion() {
    use semantic_input::{MAX_LOOK_DELTA_PER_FRAME, TouchControlMode};
    for mode in [TouchControlMode::Classic, TouchControlMode::Touch] {
        for invert in [false, true] {
            let (mut app, window) = touch_app(client_ui::test_support::mini_hud_presentation());
            let mut user = ui::UserSettings::default();
            user.controls.invert_touch_y = invert;
            app.world_mut()
                .resource_mut::<RuntimeSettings>()
                .replace_user_settings(user);
            app.world_mut()
                .resource_mut::<UiPresentationResource>()
                .set_touch_control_mode(mode);
            app.update();

            let start = Vec2::new(640., 360.);
            let mut step = |phase, x, y, expected: [f32; 2]| {
                touch(&mut app, window, phase, start + Vec2::new(x, y));
                let look = app.world().resource::<SemanticInputSnapshot>().look_delta();
                for (actual, value) in look.into_iter().zip(expected) {
                    assert!(
                        (actual / MAX_LOOK_DELTA_PER_FRAME - value).abs() < 1e-6,
                        "{mode:?} {phase:?} at {x}, {y} yields {look:?}"
                    );
                }
            };
            let sign = if invert { -1. } else { 1. };
            let classic = mode == TouchControlMode::Classic;
            step(TouchPhase::Started, 0., 0., [0.; 2]);
            step(
                TouchPhase::Moved,
                8.,
                6.,
                if classic {
                    [32. / 1280., sign * 12. / 720.]
                } else {
                    [0.; 2]
                },
            );
            step(
                TouchPhase::Ended,
                9.,
                6.,
                if classic {
                    [4. / 1280., 0.]
                } else {
                    [36. / 1280., sign * 12. / 720.]
                },
            );
        }
    }
}

#[test]
fn mining_drag_looks_like_an_ordinary_drag_across_air_until_lift() {
    let (mut app, window) = touch_app(client_ui::test_support::mini_hud_presentation());
    let center = Vec2::new(640., 360.);
    let mut drag = |mining: bool| {
        app.world_mut().resource_mut::<MeleeTarget>().crosshair = Some(Crosshair::Block);
        if mining {
            let hold = center - Vec2::new(10., 0.);
            touch(&mut app, window, TouchPhase::Started, center);
            app.update();
            app.world_mut()
                .resource_mut::<Time<Real>>()
                .advance_by(Duration::from_millis(400));
            // The finger drifts until the hold presses Attack, which must land on the hold's ray.
            for position in [hold, center - Vec2::new(5., 0.), center] {
                touch(&mut app, window, TouchPhase::Moved, position);
                let look = app.world().resource::<SemanticInputSnapshot>().look_delta();
                assert_eq!(look, [0.; 2]);
                let point = (hold / Vec2::new(1280., 720.)).to_array();
                assert_eq!(app.world().resource::<FreeformPickPoint>().0, Some(point));
            }
            assert!(
                app.world()
                    .resource::<SemanticInputSnapshot>()
                    .phase(Action::Attack)
                    .pressed
            );
        } else {
            // Cross the look threshold before comparing the same path from the same position.
            touch(
                &mut app,
                window,
                TouchPhase::Started,
                center - Vec2::new(100., 0.),
            );
            touch(&mut app, window, TouchPhase::Moved, center);
        }
        [
            (TouchPhase::Moved, Vec2::new(650., 350.), Crosshair::Block),
            (TouchPhase::Moved, Vec2::new(720., 375.), Crosshair::Miss),
            (TouchPhase::Moved, Vec2::new(710., 365.), Crosshair::Block),
            (TouchPhase::Ended, Vec2::new(715., 360.), Crosshair::Block),
        ]
        .map(|(phase, position, target)| {
            app.world_mut().resource_mut::<MeleeTarget>().crosshair = Some(target);
            touch(&mut app, window, phase, position);
            let snapshot = app.world().resource::<SemanticInputSnapshot>();
            let attack = snapshot.phase(Action::Attack);
            assert!(!attack.pressed);
            assert_eq!(attack.held, mining && phase != TouchPhase::Ended);
            let point = (phase != TouchPhase::Ended)
                .then(|| (position / Vec2::new(1280., 720.)).to_array());
            assert_eq!(app.world().resource::<FreeformPickPoint>().0, point);
            snapshot.look_delta()
        })
    };
    let look = drag(false);
    assert!(look.iter().all(|[x, y]| *x != 0. && *y != 0.));
    assert_eq!(drag(true), look);
}

/// A grounded player with both touch toggles enabled.
fn toggle_world() -> (World, client_session::CapturedPackets) {
    let (mut world, captured) = crate::block_use::published_tests::floor_fixture(
        [4.5, 2.620_01, 8.32],
        bevy::prelude::Quat::IDENTITY,
    );
    let mut settings = RuntimeSettings::default();
    let mut user = settings.user_settings_update().1.clone();
    user.gameplay.touch_toggle_sprint = true;
    user.gameplay.touch_toggle_sneak = true;
    settings.replace_user_settings(user);
    world.insert_resource(settings);
    (world, captured)
}

/// Advance one tick and check the sprint and crouch requests sent to the server.
fn assert_movement_tick(
    world: &mut World,
    input: SemanticInputSnapshot,
    expected: PlayerInputFlags,
) {
    use client_interaction::movement::MovementTicker;
    world.insert_resource(input);
    world
        .resource_mut::<Time<Real>>()
        .advance_by(simulation_clock::TICK_DURATION);
    world
        .run_system_cached(crate::movement::advance_local_physics)
        .unwrap();
    let packets = world.resource::<MovementTicker>().pending_snapshots();
    let flags = packets.last().unwrap().flags;
    let mask = PlayerInputFlags::SPRINT_DOWN
        | PlayerInputFlags::SNEAKING
        | PlayerInputFlags::PERSIST_SNEAK;
    assert_eq!(flags.bits() & mask.bits(), expected.bits());
}

/// Find a point inside a painted control in the gameplay app's window, and the control's bounds.
fn painted_control(app: &App, control: u16) -> (Vec2, semantic_input::TouchBounds) {
    let view = app.world().resource::<UiPresentationResource>();
    let size = Vec2::new(1280., 720.);
    (0..400)
        .map(|i| [(i % 20) as f32 / 20., (i / 20) as f32 / 20.])
        .find_map(|at| {
            let hit = view.gameplay_touch_region(at, size.to_array())?;
            (hit.hit_id == control).then(|| (Vec2::from_array(at) * size, hit.bounds))
        })
        .expect("the painted control takes touches")
}

#[test]
fn touch_movement_buttons_toggle_once_per_tap() {
    use client_interaction::movement::{LocalPhysicsController, LocomotionState};
    use semantic_input::{InputMode, ReleaseReason, finalized::MovementOverlay, touch};
    let snapshot = |app: &App| app.world().resource::<SemanticInputSnapshot>().clone();
    let eye_height = |world: &World| {
        world
            .resource::<LocalPhysicsController>()
            .render_eye_position()
            .unwrap()[1]
    };

    // Exercise both router selection and an explicit touch preference.
    for preference in [None, Some(InputMode::Touch)] {
        let (mut app, window) = touch_app(client_ui::test_support::mini_hud_presentation());
        if let Some(mode) = preference {
            app.insert_resource(client_state::EffectiveGameplayInputMode(mode));
        }
        let (mut world, _captured) = toggle_world();
        let standing = eye_height(&world);
        let idle = PlayerInputFlags::PERSIST_SNEAK;
        for (button, flag) in [
            (touch::SNEAK, PlayerInputFlags::SNEAKING),
            (touch::SPRINT, PlayerInputFlags::SPRINT_DOWN),
        ] {
            let (position, _) = painted_control(&app, button);
            let tap = |app: &mut App, world: &mut World, expected| {
                for phase in [TouchPhase::Started, TouchPhase::Ended] {
                    touch(app, window, phase, position);
                    assert_movement_tick(world, snapshot(app), expected);
                }
            };
            tap(&mut app, &mut world, idle | flag);

            // Steering from a mod after lift must not switch devices or undo the tap.
            app.update();
            let mut input = snapshot(&app);
            MovementOverlay::default().remap(&mut input, Some(([Some(0.25), None], [false; 3])));
            assert_movement_tick(&mut world, input, idle | flag);
            if button == touch::SNEAK {
                assert!(eye_height(&world) < standing - 0.1);
            }

            // A screen that takes the input keeps crouch on and ends sprint.
            app.world_mut()
                .resource_mut::<crate::semantic_controls::SemanticInputRuntime>()
                .release_all(ReleaseReason::UiFocusTaken);
            app.update();
            let input = snapshot(&app);
            assert!(input.snapshot().unwrap().authority_released);
            let crouch = button == touch::SNEAK;
            assert_movement_tick(&mut world, input, if crouch { idle | flag } else { idle });
            let highlighted = world.resource::<LocomotionState>().latched_buttons();
            assert_eq!(highlighted, (false, crouch));

            if !crouch {
                tap(&mut app, &mut world, idle | flag);
            }
            tap(&mut app, &mut world, idle);
        }
    }
}

/// The sprint toggle lasts while the stick finger is down, even in the dead zone, and ends when
/// it lifts. Crouch stays on.
#[test]
fn lifting_the_stick_finger_ends_the_sprint_toggle() {
    use semantic_input::touch;

    let (mut app, window) = touch_app(client_ui::test_support::mini_hud_presentation());
    let (mut world, _captured) = toggle_world();
    let (crouch, _) = painted_control(&app, touch::SNEAK);
    let (sprint, _) = painted_control(&app, touch::SPRINT);
    let (_, stick) = painted_control(&app, touch::JOYSTICK);
    let centre =
        (Vec2::from_array(stick.min) + Vec2::from_array(stick.max)) / 2. * Vec2::new(1280., 720.);
    let forward = centre - Vec2::new(0., 200.);

    let crouching = PlayerInputFlags::PERSIST_SNEAK | PlayerInputFlags::SNEAKING;
    let both = crouching | PlayerInputFlags::SPRINT_DOWN;
    for (phase, position, expected) in [
        (TouchPhase::Started, crouch, crouching),
        (TouchPhase::Ended, crouch, crouching),
        (TouchPhase::Started, sprint, both),
        (TouchPhase::Ended, sprint, both),
        (TouchPhase::Started, centre, both),
        (TouchPhase::Moved, forward, both),
        (TouchPhase::Moved, centre, both),
    ] {
        touch(&mut app, window, phase, position);
        let input = app.world().resource::<SemanticInputSnapshot>().clone();
        assert_eq!(input.movement()[1] > 0., position == forward);
        assert_movement_tick(&mut world, input, expected);
    }
    touch(&mut app, window, TouchPhase::Ended, centre);
    app.update();
    let input = app.world().resource::<SemanticInputSnapshot>().clone();
    assert_movement_tick(&mut world, input, crouching);
}

/// Hiding the touch controls lets go of the finger already on one. It takes effect before the next
/// paint, spares HUD and mod buttons, and needs a fresh press once the controls show again.
#[test]
fn hiding_touch_controls_releases_their_held_fingers() {
    use semantic_input::touch;
    use ui::mod_hud::{HiddenElements, VanillaElement};

    let hide = |app: &mut App, hidden: bool| {
        app.world_mut()
            .resource_mut::<UiPresentationResource>()
            .mod_ui_mut()
            .set_hidden_hud_elements(HiddenElements::from_elements(
                hidden.then_some(VanillaElement::TouchControls),
            ));
    };
    let motion = |app: &App| {
        let input = app.world().resource::<SemanticInputSnapshot>();
        (input.movement(), input.look_delta())
    };
    let still = ([0.; 2], [0.; 2]);
    for control in [touch::JOYSTICK, touch::LOOK_SURFACE] {
        let (mut app, window) = touch_app(client_ui::test_support::mini_hud_presentation());
        let start = if control == touch::JOYSTICK {
            let (_, stick) = painted_control(&app, control);
            (Vec2::from_array(stick.min) + Vec2::from_array(stick.max)) / 2.
                * Vec2::new(1280., 720.)
        } else {
            Vec2::new(640., 360.)
        };
        let step = |count: f32| start - Vec2::new(0., 60. * count);
        touch(&mut app, window, TouchPhase::Started, start);
        for count in [1., 2.] {
            touch(&mut app, window, TouchPhase::Moved, step(count));
        }
        assert_ne!(motion(&app), still, "{control}");

        hide(&mut app, true);
        let view = app.world().resource::<UiPresentationResource>();
        for (id, hidden) in [
            (control, true),
            (touch::JUMP, true),
            (touch::HOTBAR_1, false),
            (touch::HUD_AREA, false),
            (touch::MOD_BUTTONS.start, false),
        ] {
            assert_eq!(view.touch_control_hidden(id), hidden, "{id}");
        }
        for count in [3., 4.] {
            touch(&mut app, window, TouchPhase::Moved, step(count));
            assert_eq!(motion(&app), still, "{control}");
        }
        hide(&mut app, false);
        touch(&mut app, window, TouchPhase::Moved, step(2.));
        touch(&mut app, window, TouchPhase::Ended, step(1.));
        assert_eq!(motion(&app), still, "{control}");

        hide(&mut app, true);
        touch(&mut app, window, TouchPhase::Started, start);
        for count in [1., 2.] {
            touch(&mut app, window, TouchPhase::Moved, step(count));
            assert_eq!(motion(&app), still, "{control}");
        }
        touch(&mut app, window, TouchPhase::Ended, step(2.));

        hide(&mut app, false);
        touch(&mut app, window, TouchPhase::Started, start);
        for count in [1., 2.] {
            touch(&mut app, window, TouchPhase::Moved, step(count));
        }
        assert_ne!(motion(&app), still, "{control}");
    }
}

#[test]
fn touch_toggles_leave_physical_buttons_hold_only() {
    use semantic_input::{ControllerFrame, DeviceFrame, KeyboardMouseFrame};
    let keyboard = |keys| DeviceFrame {
        keyboard_mouse: Some(KeyboardMouseFrame {
            keys,
            ..Default::default()
        }),
        ..Default::default()
    };
    let gamepad = |buttons| DeviceFrame {
        controllers: vec![ControllerFrame {
            buttons,
            ..Default::default()
        }],
        ..Default::default()
    };
    let both = PlayerInputFlags::SNEAKING | PlayerInputFlags::SPRINT_DOWN;
    for (pressed, released, idle) in [
        (
            keyboard(vec![0xe0, 0xe1]),
            keyboard(vec![]),
            PlayerInputFlags::NONE,
        ),
        (
            gamepad(vec![1, 8]),
            gamepad(vec![]),
            PlayerInputFlags::PERSIST_SNEAK,
        ),
    ] {
        let (mut world, _captured) = toggle_world();
        let mut router = crate::semantic_controls::SemanticInputRuntime::default();
        for (frame, expected) in [(pressed, idle | both), (released, idle)] {
            let mut input = SemanticInputSnapshot::default();
            input.replace(router.route_and_finalize(frame).unwrap());
            assert_movement_tick(&mut world, input, expected);
        }
    }
}

//! Gameplay input from touches on the world and on-screen buttons.

use super::*;
use crate::{camera::freeform_pick::FreeformPickPoint, melee::MeleeTarget};
use bevy::{
    input::touch::{TouchInput, TouchPhase, touch_screen_input_system},
    prelude::{Entity, PreUpdate, Vec2, With},
};
use gameplay::melee::Crosshair;
use std::time::Duration;

fn touch(app: &mut App, window: Entity, phase: TouchPhase, position: Vec2) {
    app.world_mut().write_message(TouchInput {
        window,
        id: 1,
        phase,
        position,
        force: None,
    });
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

/// A pack's HUD button selects its slot and turns the camera when dragged only without
/// `prevent_touch_input`, and a finger that starts in an area the pack keeps off the world neither
/// looks, attacks nor picks.
#[test]
fn pack_hud_buttons_select_slots_and_areas_stay_off_the_world() {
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
    let (mut app, window) = touch_app(presentation);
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
fn toggle_world() -> (bevy::prelude::World, client_session::CapturedPackets) {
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

/// Feed the gameplay input chain's snapshot to a grounded player for one movement tick.
fn movement_tick(
    world: &mut bevy::prelude::World,
    input: &SemanticInputSnapshot,
) -> protocol::PlayerInputFlags {
    use client_interaction::movement::MovementTicker;
    world.insert_resource(input.clone());
    world
        .resource_mut::<Time<Real>>()
        .advance_by(simulation_clock::TICK_DURATION);
    world
        .run_system_cached(crate::movement::advance_local_physics)
        .unwrap();
    world
        .resource::<MovementTicker>()
        .pending_snapshots()
        .pop()
        .unwrap()
        .flags
}

#[test]
fn touch_movement_buttons_toggle_once_per_tap() {
    use client_interaction::movement::{LocalPhysicsController, LocomotionState};
    use protocol::PlayerInputFlags;
    use semantic_input::touch;

    for button in [touch::SNEAK, touch::SPRINT] {
        let (mut app, window) = touch_app(client_ui::test_support::mini_hud_presentation());
        let view = app.world().resource::<UiPresentationResource>();
        let size = [1280., 720.];
        let at = (0..400)
            .map(|i| [(i % 20) as f32 / 20., (i / 20) as f32 / 20.])
            .find(|&at| {
                view.gameplay_touch_region(at, size)
                    .is_some_and(|hit| hit.hit_id == button)
            })
            .expect("the painted button takes touches");
        let position = Vec2::from_array(at) * Vec2::from_array(size);
        let (mut world, _captured) = toggle_world();
        let eye = world
            .resource::<LocalPhysicsController>()
            .render_eye_position()
            .unwrap()[1];
        for on in [true, false, true, false] {
            for event in [
                Some(TouchPhase::Started),
                Some(TouchPhase::Ended),
                None,
                None,
            ] {
                if let Some(phase) = event {
                    touch(&mut app, window, phase, position);
                } else {
                    app.update();
                }
                let mut input = app.world().resource::<SemanticInputSnapshot>().clone();
                if event.is_none() {
                    // A mod steering after lift isn't a physical device change.
                    semantic_input::finalized::MovementOverlay::default()
                        .remap(&mut input, Some(([Some(0.25), None], [false; 3])));
                }
                let flags = movement_tick(&mut world, &input);
                assert_ne!(flags.bits() & PlayerInputFlags::PERSIST_SNEAK.bits(), 0);
                let sneak = on && button == touch::SNEAK;
                let sprint = on && button == touch::SPRINT;
                let physics = world.resource::<LocalPhysicsController>();
                assert_eq!(physics.latest_sneak_sprint().unwrap().0, sneak);
                assert_eq!(flags.bits() & PlayerInputFlags::SNEAKING.bits() != 0, sneak);
                assert_eq!(
                    flags.bits() & PlayerInputFlags::SPRINT_DOWN.bits() != 0,
                    sprint
                );
                if event.is_none() && sneak {
                    assert!(physics.render_eye_position().unwrap()[1] < eye - 0.1);
                }
                assert_eq!(
                    world.resource::<LocomotionState>().latched_buttons(),
                    (sprint, sneak)
                );
            }
            if on {
                app.world_mut()
                    .resource_mut::<crate::semantic_controls::SemanticInputRuntime>()
                    .release_all(semantic_input::ReleaseReason::UiFocusTaken);
                app.update();
                let input = app.world().resource::<SemanticInputSnapshot>();
                assert!(input.snapshot().unwrap().authority_released);
                movement_tick(&mut world, input);
                assert_eq!(
                    world.resource::<LocomotionState>().latched_buttons(),
                    (button == touch::SPRINT, button == touch::SNEAK)
                );
            }
            // Also exercise Android's explicit touch preference.
            if !on {
                app.insert_resource(client_state::EffectiveGameplayInputMode(
                    semantic_input::InputMode::Touch,
                ));
            }
        }
    }
}

#[test]
fn touch_toggles_leave_physical_buttons_hold_only() {
    use client_interaction::movement::LocomotionState;
    use protocol::PlayerInputFlags;
    use semantic_input::{ControllerFrame, DeviceFrame, KeyboardMouseFrame};
    let (mut world, _captured) = toggle_world();
    let mut router = crate::semantic_controls::SemanticInputRuntime::default();
    for gamepad in [false, true] {
        // Newly connected controllers must report neutral before their first press.
        for held in [false, true, false] {
            let snapshot = router
                .route_and_finalize(DeviceFrame {
                    keyboard_mouse: (!gamepad).then(|| KeyboardMouseFrame {
                        keys: if held { vec![0xe0, 0xe1] } else { vec![] },
                        ..Default::default()
                    }),
                    controllers: if gamepad {
                        vec![ControllerFrame {
                            buttons: if held { vec![1, 8] } else { vec![] },
                            ..Default::default()
                        }]
                    } else {
                        vec![]
                    },
                    ..Default::default()
                })
                .unwrap();
            let mut input = SemanticInputSnapshot::default();
            input.replace(snapshot);
            assert_eq!(input.phase(Action::Sneak).held, held, "gamepad={gamepad}");
            assert_eq!(input.phase(Action::Sprint).held, held, "gamepad={gamepad}");
            let flags = movement_tick(&mut world, &input);
            assert_eq!(flags.bits() & PlayerInputFlags::SNEAKING.bits() != 0, held);
            assert_eq!(
                flags.bits() & PlayerInputFlags::SPRINT_DOWN.bits() != 0,
                held
            );
            assert_eq!(
                world.resource::<LocomotionState>().latched_buttons(),
                (false, false)
            );
        }
    }
}

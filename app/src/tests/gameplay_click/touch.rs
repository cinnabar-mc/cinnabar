//! Camera and attack input from a finger dragging across blocks and air.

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

#[test]
fn mining_drag_looks_like_an_ordinary_drag_across_air_until_lift() {
    let mut app = gameplay_app(false);
    let mut presentation = client_ui::test_support::mini_hud_presentation();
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

use super::{tests::focus_app, *};
use bevy::{
    input::{
        ButtonState,
        keyboard::{Key, KeyboardInput},
    },
    prelude::DetectChanges,
    time::Real,
};
use client_shell::{
    menu::{MenuClipboard, MenuRuntime, drive_menu_input},
    ui_resources::{UiPresentationResource, UiRuntimeResource},
};
use client_ui::ui_runtime::presentation::UiPresentationRuntime;
use launcher::menu::MenuAction;
use protocol::{ContainerCloseEvent, ContainerIdentity, ContainerOpenEvent, InventoryEvent};
use ui_engine::test_support::fixture_font;

/// Builds the real pause-menu input boundary at a selected desktop scale.
fn pause_app(scale: f32) -> (App, Entity) {
    let (mut app, window) = focus_app();
    let mut menu = MenuRuntime::new(false, 2, "test".into());
    menu.open_pause();
    let mut presentation = UiPresentationRuntime::new(fixture_font()).unwrap();
    presentation.set_menu_view(Some(menu.view()));
    presentation
        .build(
            app.world().resource::<client_state::PlayerRuntime>(),
            app.world().resource::<UiRuntimeResource>(),
            0,
            [1280, 720],
            ui::DpiScale::new(scale).unwrap(),
        )
        .unwrap();
    app.init_resource::<Time<Real>>()
        .init_resource::<Touches>()
        .add_message::<KeyboardInput>()
        .insert_resource(menu)
        .insert_resource(UiPresentationResource(Box::new(presentation)))
        .insert_resource(MenuClipboard::with_access(|_| None, |_| true))
        .add_systems(
            Update,
            drive_menu_input.before(client_shell::menu::screen_focus::publish_screen_focus),
        );
    {
        let mut window = app.world_mut().get_mut::<Window>(window).unwrap();
        window.resolution.set_physical_resolution(1280, 720);
        window.resolution.set_scale_factor_override(Some(scale));
    }
    app.update();
    (app, window)
}

/// Checks the cursor request submitted to the desktop backend after a screen closes.
pub(super) fn assert_centred_capture(app: &App, entity: Entity) {
    let window = app.world().get::<Window>(entity).unwrap();
    let cursor = app.world().get::<CursorOptions>(entity).unwrap();
    assert!(window.focused);
    assert_eq!(window.cursor_position(), Some(window.size() * 0.5));
    assert_eq!(cursor.grab_mode, CursorGrabMode::Locked);
    assert!(!cursor.visible);
    assert_eq!(
        app.world().resource::<AccumulatedMouseMotion>().delta,
        Vec2::ZERO
    );
}

#[test]
fn escape_from_pause_recentres_a_pointer_outside_the_focused_window() {
    for scale in [1.0, 2.0] {
        for position in [None, Some(Vec2::new(-100.0, 300.0))] {
            let (mut app, window) = pause_app(scale);
            app.world_mut()
                .get_mut::<Window>(window)
                .unwrap()
                .set_cursor_position(position);
            assert_eq!(
                app.world().get::<Window>(window).unwrap().cursor_position(),
                None
            );
            app.world_mut()
                .resource_mut::<AccumulatedMouseMotion>()
                .delta = Vec2::new(25.0, -8.0);
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .press(KeyCode::Escape);
            app.world_mut().write_message(KeyboardInput {
                key_code: KeyCode::Escape,
                logical_key: Key::Escape,
                state: ButtonState::Pressed,
                text: None,
                repeat: false,
                window,
            });

            app.update();

            assert!(!app.world().resource::<MenuRuntime>().is_visible());
            assert_centred_capture(&app, window);
        }
    }
}

/// macOS folds the recentring warp into the next motion delta; it must not turn the camera.
/// A warp from outside the window has unknown travel, so that whole motion is dropped.
#[test]
fn recentring_warp_travel_is_removed_from_the_next_mouse_motion() {
    let player = Vec2::new(3.0, -2.0);
    // The OS backing scale sets the unit of the travel; the override must not.
    for (backing, scale) in [(1.0, 1.0), (1.0, 2.0), (2.0, 1.0), (2.0, 2.0)] {
        for start in [Some(Vec2::new(100.0, 50.0)), None] {
            let (mut app, window) = pause_app(scale);
            app.world_mut().resource_mut::<WarpMotionCarry>().enabled = true;
            {
                let mut window = app.world_mut().get_mut::<Window>(window).unwrap();
                window.resolution.set_scale_factor(backing);
                window.set_cursor_position(start);
            }
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .press(KeyCode::Escape);
            app.world_mut().write_message(KeyboardInput {
                key_code: KeyCode::Escape,
                logical_key: Key::Escape,
                state: ButtonState::Pressed,
                text: None,
                repeat: false,
                window,
            });
            app.update();
            assert_centred_capture(&app, window);

            // The window is 1280x720 physical pixels; macOS reports the travel in points.
            let (reported, expected) = match start {
                Some(start) => (
                    (Vec2::new(640.0, 360.0) - start * scale) / backing + player,
                    player,
                ),
                None => (Vec2::new(500.0, 300.0) + player, Vec2::ZERO),
            };
            for (reported, expected) in [(reported, expected), (player, player)] {
                app.world_mut()
                    .resource_mut::<AccumulatedMouseMotion>()
                    .delta = reported;
                app.update();
                assert_eq!(
                    app.world().resource::<AccumulatedMouseMotion>().delta,
                    expected,
                    "backing {backing}, scale {scale}, start {start:?}"
                );
            }
        }
    }
}

/// Travel left over from before a focus loss must not be subtracted from later motion.
#[test]
fn focus_loss_clears_pending_warp_travel_even_while_driven() {
    let player = Vec2::new(3.0, -2.0);
    for driven in [false, true] {
        let (mut app, window) = focus_app();
        app.world_mut().resource_mut::<WarpMotionCarry>().enabled = true;
        app.world_mut()
            .get_mut::<Window>(window)
            .unwrap()
            .set_cursor_position(Some(Vec2::new(100.0, 50.0)));
        app.update();
        assert_centred_capture(&app, window);
        assert_eq!(
            app.world().resource::<WarpMotionCarry>().pending,
            Some(Vec2::new(540.0, 310.0))
        );
        if driven {
            app.init_resource::<DrivenInput>();
        }

        for focused in [false, true] {
            app.world_mut().get_mut::<Window>(window).unwrap().focused = focused;
            app.update();
        }
        app.world_mut()
            .resource_mut::<AccumulatedMouseMotion>()
            .delta = player;
        app.update();

        assert_eq!(
            app.world().resource::<AccumulatedMouseMotion>().delta,
            player,
            "driven {driven}"
        );
    }
}

#[test]
fn resume_button_recentres_and_consumes_the_menu_click() {
    let (mut app, window) = pause_app(1.0);
    let presentation = app.world().resource::<UiPresentationResource>();
    let point = (0..720)
        .step_by(8)
        .flat_map(|y| {
            (0..1280)
                .step_by(8)
                .map(move |x| ui::UiPoint::new(x as f32, y as f32).unwrap())
        })
        .find(|point| presentation.hit_test_menu(*point) == Some(MenuAction::PauseResume))
        .unwrap();
    app.world_mut()
        .get_mut::<Window>(window)
        .unwrap()
        .set_cursor_position(Some(Vec2::new(point.x(), point.y())));
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Left);

    app.update();

    assert!(!app.world().resource::<MenuRuntime>().is_visible());
    assert_centred_capture(&app, window);
    assert!(
        !app.world()
            .resource::<ButtonInput<MouseButton>>()
            .pressed(MouseButton::Left)
    );
}

/// Delivers one server container event through the UI's production inventory queue.
fn inventory_event(app: &mut App, sequence: u64, event: InventoryEvent) {
    app.world_mut()
        .resource_scope(|world, mut player: Mut<client_state::PlayerRuntime>| {
            let mut runtime = world.resource_mut::<UiRuntimeResource>();
            runtime
                .enqueue_inventory_event(&mut player, 1, sequence, event)
                .unwrap();
            runtime.drain_pending_inventory(&mut player);
        });
}

/// Opens a server-owned container with the pointer outside the still-focused window.
fn container_app() -> (App, Entity) {
    let (mut app, window) = focus_app();
    app.world_mut()
        .resource_scope(|world, mut player: Mut<client_state::PlayerRuntime>| {
            let mut runtime = world.resource_mut::<UiRuntimeResource>();
            runtime.publish_inventory_authority(&mut player, protocol::InventoryAuthority::Server);
            runtime
                .publish_local_runtime_id(&mut player, 1, 42)
                .unwrap();
        });
    inventory_event(
        &mut app,
        1,
        InventoryEvent::Open(ContainerOpenEvent {
            container: ContainerIdentity::window(2),
            window_type: protocol::WINDOW_TYPE_CONTAINER,
            position: [0, 64, 0],
            runtime_entity_id: -1,
        }),
    );
    app.world_mut()
        .get_mut::<Window>(window)
        .unwrap()
        .set_cursor_position(None);
    app.update();
    assert!(app.world().resource::<UiRuntimeResource>().inventory_open());
    assert_eq!(
        app.world().get::<CursorOptions>(window).unwrap().grab_mode,
        CursorGrabMode::None
    );
    (app, window)
}

/// Closes the container from the server without a local input edge.
fn close_container(app: &mut App) {
    inventory_event(
        app,
        2,
        InventoryEvent::Close(ContainerCloseEvent {
            container: ContainerIdentity::window(2),
            window_type: protocol::WINDOW_TYPE_CONTAINER,
            server_initiated: true,
        }),
    );
    assert!(!app.world().resource::<UiRuntimeResource>().inventory_open());
}

#[test]
fn server_close_recentres_even_when_a_screen_adapter_already_requested_lock() {
    for already_locked in [false, true] {
        let (mut app, window) = container_app();
        close_container(&mut app);
        if already_locked {
            let mut cursor = app.world_mut().get_mut::<CursorOptions>(window).unwrap();
            cursor.grab_mode = CursorGrabMode::Locked;
            cursor.visible = false;
        }
        app.world_mut()
            .resource_mut::<AccumulatedMouseMotion>()
            .delta = Vec2::new(7.0, 3.0);

        app.update();

        assert_centred_capture(&app, window);
    }
}

#[test]
fn server_close_does_not_warp_or_capture_after_focus_loss() {
    let (mut app, window) = container_app();
    app.world_mut().get_mut::<Window>(window).unwrap().focused = false;
    app.update();
    close_container(&mut app);
    app.update();
    app.world_mut().get_mut::<Window>(window).unwrap().focused = true;
    app.update();

    assert_eq!(
        app.world().get::<Window>(window).unwrap().cursor_position(),
        None
    );
    assert_eq!(
        app.world().get::<CursorOptions>(window).unwrap().grab_mode,
        CursorGrabMode::None
    );
    assert!(app.world().get::<CursorOptions>(window).unwrap().visible);
}

#[test]
fn continuing_gameplay_does_not_repeat_the_centre_reset() {
    let (mut app, window) = container_app();
    close_container(&mut app);
    app.update();
    assert_centred_capture(&app, window);
    let position = Some(Vec2::new(100.0, 80.0));
    app.world_mut()
        .get_mut::<Window>(window)
        .unwrap()
        .set_cursor_position(position);
    let delta = Vec2::new(3.0, 2.0);
    app.world_mut()
        .resource_mut::<AccumulatedMouseMotion>()
        .delta = delta;

    app.world_mut().clear_trackers();
    app.update();

    assert_eq!(
        app.world().get::<Window>(window).unwrap().cursor_position(),
        position
    );
    assert_eq!(
        app.world().resource::<AccumulatedMouseMotion>().delta,
        delta
    );
    assert!(
        !app.world()
            .entity(window)
            .get_ref::<CursorOptions>()
            .unwrap()
            .is_changed()
    );
}

#[test]
fn driven_screen_return_does_not_warp_the_desktop_pointer() {
    let (mut app, window) = container_app();
    app.init_resource::<DrivenInput>();
    close_container(&mut app);

    app.update();

    assert_eq!(
        app.world().get::<Window>(window).unwrap().cursor_position(),
        None
    );
    assert_eq!(
        app.world().get::<CursorOptions>(window).unwrap().grab_mode,
        CursorGrabMode::None
    );
}

/// Checks that a pointer-owning screen retains its position without gameplay capture.
fn assert_free_pointer(app: &App, window: Entity, position: Option<Vec2>) {
    assert_eq!(
        app.world().get::<Window>(window).unwrap().cursor_position(),
        position
    );
    let cursor = app.world().get::<CursorOptions>(window).unwrap();
    assert_eq!(cursor.grab_mode, CursorGrabMode::None);
    assert!(cursor.visible);
}

/// Releasing gameplay capture leaves the backend's latest pointer position intact.
#[test]
fn opening_inventory_does_not_warp_the_pointer() {
    for scale in [1.0, 2.0] {
        let (mut app, window) = focus_app();
        {
            let mut win = app.world_mut().get_mut::<Window>(window).unwrap();
            win.resolution.set_physical_resolution(1280, 720);
            win.resolution.set_scale_factor_override(Some(scale));
        }
        app.update();
        let position = Some(Vec2::new(73.0, 91.0));
        app.world_mut()
            .get_mut::<Window>(window)
            .unwrap()
            .set_cursor_position(position);
        inventory_event(
            &mut app,
            1,
            InventoryEvent::Open(ContainerOpenEvent {
                container: ContainerIdentity::window(2),
                window_type: protocol::WINDOW_TYPE_CONTAINER,
                position: [0, 64, 0],
                runtime_entity_id: -1,
            }),
        );
        app.update();
        assert_free_pointer(&app, window, position);
    }
}

/// A replacement container and a menu layered over it retain the free pointer.
#[test]
fn replacing_and_covering_inventory_preserves_the_pointer() {
    let (mut app, window) = container_app();
    let position = Some(Vec2::new(73.0, 91.0));
    app.world_mut()
        .get_mut::<Window>(window)
        .unwrap()
        .set_cursor_position(position);
    inventory_event(
        &mut app,
        2,
        InventoryEvent::Open(ContainerOpenEvent {
            container: ContainerIdentity::window(3),
            window_type: protocol::WINDOW_TYPE_CONTAINER,
            position: [1, 64, 0],
            runtime_entity_id: -1,
        }),
    );
    app.update();
    assert_free_pointer(&app, window, position);
    let mut menu = MenuRuntime::new(false, 2, "test".into());
    menu.open_pause();
    app.insert_resource(menu);
    app.update();
    assert_free_pointer(&app, window, position);
    app.world_mut()
        .resource_mut::<MenuRuntime>()
        .set_visible(false);
    app.update();
    assert!(app.world().resource::<UiRuntimeResource>().inventory_open());
    assert_free_pointer(&app, window, position);
}

/// Opens a server menu form over whatever screen is up.
fn admit_form(app: &mut App, sequence: u64) {
    use protocol::{FormKind, FormRequestEvent, ServerFormModel, TextMenuForm};
    app.world_mut()
        .resource_mut::<UiRuntimeResource>()
        .server_forms_mut()
        .admit(
            FormRequestEvent {
                form_id: 1,
                kind: FormKind::Menu,
                title: Some("Menu".into()),
                json: "{}".into(),
                model: ServerFormModel::TextMenu(TextMenuForm {
                    title: "Menu".into(),
                    content: "Choose".into(),
                    buttons: Default::default(),
                    button_images: Default::default(),
                    omitted_images: 0,
                }),
            },
            sequence,
            1,
            false,
        );
}

/// The container draws the controller's cursor, so the OS pointer hides without being shown again
/// each frame, and returns for whatever covers the container.
#[test]
fn a_controller_hides_the_pointer_only_over_an_uncovered_container() {
    let (mut app, window) = container_app();
    let cursor = |app: &App| {
        let entity = app.world().entity(window);
        let cursor = entity.get::<CursorOptions>().unwrap();
        let changed = entity.get_change_ticks::<CursorOptions>().unwrap().changed;
        assert_eq!(cursor.grab_mode, CursorGrabMode::None);
        (cursor.visible, changed)
    };
    let controller = |app: &mut App, takes: bool| {
        let mut runtime = app.world_mut().resource_mut::<UiRuntimeResource>();
        let controller = &mut runtime.screen_state_mut().controller;
        if takes {
            controller.take([20.0; 2]);
        } else {
            controller.release();
        }
    };
    controller(&mut app, true);
    app.update();
    let (visible, hidden_at) = cursor(&app);
    assert!(!visible);
    app.update();
    assert_eq!(cursor(&app), (false, hidden_at));

    for consent in [true, false] {
        app.insert_resource(client_state::ConsentInput(consent));
        app.update();
        assert_eq!(cursor(&app).0, consent, "consent {consent}");
    }

    controller(&mut app, false);
    app.update();
    assert!(cursor(&app).0);
    controller(&mut app, true);
    app.update();
    assert!(!cursor(&app).0);

    admit_form(&mut app, 1);
    app.update();
    assert!(cursor(&app).0, "a server form covers the container");
}

/// A server form reissued while another form owns input never requests capture.
#[test]
fn reissued_server_form_preserves_the_pointer() {
    let (mut app, window) = focus_app();
    for sequence in 1..=2 {
        let position = Some(Vec2::new(73.0, 91.0));
        app.world_mut()
            .get_mut::<Window>(window)
            .unwrap()
            .set_cursor_position(position);
        admit_form(&mut app, sequence);
        app.update();
        assert_free_pointer(&app, window, position);
    }
}

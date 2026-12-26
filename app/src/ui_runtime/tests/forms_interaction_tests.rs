use super::forms_fixture::retained;
use crate::game_frame::configure_client_frame_schedule;
use bevy::{
    ecs::schedule::{IntoSystemSet, NodeId, ScheduleGraph, Schedules, SystemSet, graph::DiGraph},
    input::{
        ButtonState,
        keyboard::{Key, KeyboardInput, NativeKey},
        mouse::{AccumulatedMouseMotion, MouseWheel},
    },
    prelude::*,
    time::Real,
    window::{CursorOptions, PrimaryWindow},
};
use client_shell::ui_resources::{UiPresentationResource, UiRuntimeResource};
use client_ui::ui_runtime::{UiRuntime, flush_form_response, presentation::UiPresentationRuntime};
use {
    crate::ui_runtime::{drive_chat_keyboard_input, drive_server_form_input},
    client_shell::menu::{MenuClipboard, MenuRuntime, drive_menu_input},
    ui_engine::test_support::fixture_font,
};

mod idle_tests;
mod modifier_tests;
mod mouse_back_tests;
mod npc_dismissal_tests;

#[test]
fn production_committed_stream_poll_precedes_form_input_authority_without_moving_publication() {
    use {
        crate::{
            app::configure_client_production_frame_systems,
            runtime::world::{
                drain_committed_ui_before_authority, publication::drive_world_stream,
                reconcile_world_stream_before_physics,
            },
        },
        client_state::ClientFrameSet,
    };
    let mut app = App::new();
    configure_client_frame_schedule(&mut app);
    configure_client_production_frame_systems(&mut app);
    let schedules = app.world().resource::<Schedules>();
    let graph = schedules.get(Update).unwrap().graph();
    let authority = NodeId::Set(
        graph
            .system_sets
            .get_key(ClientFrameSet::UiAuthority.intern())
            .unwrap(),
    );
    assert!(
        schedule_reaches(
            graph.dependency().graph(),
            production_system_node(graph, reconcile_world_stream_before_physics),
            authority,
        ),
        "the real stream commit must precede admission-frame form/cursor authority"
    );
    let drain = NodeId::Set(
        graph
            .system_sets
            .get_key(
                drain_committed_ui_before_authority
                    .into_system_set()
                    .intern(),
            )
            .unwrap(),
    );
    assert!(
        schedule_reaches(
            graph.dependency().graph(),
            production_system_node(graph, reconcile_world_stream_before_physics),
            drain,
        ),
        "the sole UI drain follows real committed stream reconciliation"
    );
    assert!(
        schedule_reaches(
            graph.dependency().graph(),
            production_system_node(graph, drain_committed_ui_before_authority),
            authority,
        ),
        "the actual sole committed UI consumer precedes form input"
    );
    let publication = NodeId::Set(
        graph
            .system_sets
            .get_key(ClientFrameSet::WorldPublication.intern())
            .unwrap(),
    );
    assert!(
        schedule_reaches(
            graph.hierarchy().graph(),
            publication,
            production_system_node(graph, drive_world_stream)
        ),
        "render/world publication remains in its existing later phase"
    );
}

/// Checks schedule ordering or set membership through any number of intermediate nodes.
fn schedule_reaches(graph: &DiGraph<NodeId>, from: NodeId, target: NodeId) -> bool {
    let mut pending = vec![from];
    let mut visited = Vec::new();
    while let Some(node) = pending.pop() {
        if node == target {
            return true;
        }
        if !visited.contains(&node) {
            visited.push(node);
            pending.extend(graph.neighbors(node));
        }
    }
    false
}

fn production_system_node<M>(graph: &ScheduleGraph, system: impl IntoSystemSet<M>) -> NodeId {
    let parent = NodeId::Set(
        graph
            .system_sets
            .get_key(system.into_system_set().intern())
            .unwrap(),
    );
    graph
        .systems
        .iter()
        .find_map(|(key, _, _)| {
            let child = NodeId::System(key);
            graph
                .hierarchy()
                .graph()
                .contains_edge(parent, child)
                .then_some(child)
        })
        .unwrap()
}

fn app(player_runtime: &mut client_state::PlayerRuntime) -> (App, Entity) {
    app_for(player_runtime, false)
}
fn app_for(player_runtime: &mut client_state::PlayerRuntime, unsupported: bool) -> (App, Entity) {
    let mut event = retained(7, 1);
    if unsupported && let protocol::UiEvent::Form(form) = &mut event.event {
        form.model = protocol::ServerFormModel::Unsupported(protocol::UnsupportedForm::Controls);
    }
    app_for_event(player_runtime, event)
}

/// Runs form, chat and menu input against the supplied authoritative form event.
fn app_for_event(
    player_runtime: &mut client_state::PlayerRuntime,
    event: client_ui::ui_runtime::SequencedUiEvent,
) -> (App, Entity) {
    let mut app = App::new();
    let mut menu = MenuRuntime::new(true, 2, "Test".into());
    menu.set_visible(false);
    let mut runtime = UiRuntime::new(1);
    runtime.apply(player_runtime, event).unwrap();
    let mut presentation = UiPresentationRuntime::new(fixture_font()).unwrap();
    presentation
        .build(
            player_runtime,
            &runtime,
            0,
            [1280, 720],
            ui::DpiScale::new(1.0).unwrap(),
        )
        .unwrap();
    app.add_message::<KeyboardInput>()
        .add_message::<MouseWheel>()
        .init_resource::<Time<Real>>()
        .init_resource::<Touches>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<AccumulatedMouseMotion>()
        .init_resource::<MenuClipboard>()
        .insert_resource(UiRuntimeResource(runtime))
        .insert_resource(player_runtime.clone())
        .insert_resource(UiPresentationResource(Box::new(presentation)))
        .insert_resource(menu)
        .add_systems(
            Update,
            (
                drive_server_form_input,
                drive_chat_keyboard_input,
                drive_menu_input,
            )
                .chain(),
        );
    let entity = app
        .world_mut()
        .spawn((
            Window {
                focused: true,
                ..Default::default()
            },
            CursorOptions::default(),
            PrimaryWindow,
        ))
        .id();
    (app, entity)
}
fn press(app: &mut App, entity: Entity, key: KeyCode) {
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(key);
    app.world_mut().write_message(KeyboardInput {
        key_code: key,
        logical_key: Key::Unidentified(NativeKey::Unidentified),
        state: ButtonState::Pressed,
        text: None,
        repeat: false,
        window: entity,
    });
}

#[test]
fn form_open_and_answer_frames_consume_gameplay_chat_inventory_and_pause_edges() {
    let mut player_runtime = client_state::PlayerRuntime(player_state::PlayerState::new(1));

    for (action, unsupported) in [
        (KeyCode::Enter, false),
        (KeyCode::Escape, false),
        (KeyCode::Enter, true),
        (KeyCode::Escape, true),
    ] {
        let (mut app, entity) = app_for(&mut player_runtime, unsupported);
        for key in [KeyCode::KeyT, KeyCode::KeyE, KeyCode::KeyW, action] {
            press(&mut app, entity, key);
        }
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Right);
        app.update();
        let runtime = app.world().resource::<UiRuntimeResource>();
        assert!(
            runtime.ui_focused(&player_runtime),
            "transition-frame pending answer owns semantic context"
        );
        assert!(!runtime.chat_focused());
        assert!(!runtime.inventory_open());
        assert!(!app.world().resource::<MenuRuntime>().is_visible());
        assert!(
            app.world()
                .resource::<ButtonInput<KeyCode>>()
                .get_pressed()
                .next()
                .is_none()
        );
        assert!(
            app.world()
                .resource::<ButtonInput<MouseButton>>()
                .get_pressed()
                .next()
                .is_none()
        );
        let mut packets = Vec::new();
        flush_form_response(
            &mut app.world_mut().resource_mut::<UiRuntimeResource>(),
            |_| false,
            |packet| {
                packets.push(packet);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(packets.len(), 1);
        app.world_mut()
            .resource_mut::<Time<Real>>()
            .advance_by(std::time::Duration::from_millis(
                client_ui::ui_runtime::FORM_HANDOFF_GRACE_MILLIS + 1,
            ));
        app.update(); // expires the unanswered handoff and returns cursor ownership
        assert!(
            !app.world()
                .resource::<UiRuntimeResource>()
                .ui_focused(&player_runtime)
        );
        assert!(!app.world().resource::<MenuRuntime>().is_visible());
        press(&mut app, entity, KeyCode::KeyT);
        app.update();
        assert!(
            app.world().resource::<UiRuntimeResource>().chat_focused(),
            "normal controls resume"
        );
    }
}

#[test]
fn pointer_action_is_bound_to_rendered_revision_and_keyboard_focus_selects_index() {
    let mut player_runtime = client_state::PlayerRuntime(player_state::PlayerState::new(1));

    let (mut app, entity) = app(&mut player_runtime);
    press(&mut app, entity, KeyCode::ArrowDown);
    app.update();
    assert_eq!(
        app.world()
            .resource::<UiRuntimeResource>()
            .server_forms()
            .focus(),
        1
    );
    press(&mut app, entity, KeyCode::Enter);
    app.update();
    let mut response = None;
    flush_form_response(
        &mut app.world_mut().resource_mut::<UiRuntimeResource>(),
        |_| false,
        |packet| {
            response = Some(packet);
            Ok(())
        },
    )
    .unwrap();
    let wire = protocol::encode(&response.unwrap()).unwrap();
    assert_eq!(
        wire,
        protocol::encode(&protocol::modal_form_submit_response(
            7,
            protocol::ModalFormResponseSelection::ButtonIndex(1)
        ),)
        .unwrap()
    );
}

#[test]
fn mouse_activates_visible_buttons_once_and_rejects_old_rendered_hits() {
    let mut player_runtime = client_state::PlayerRuntime(player_state::PlayerState::new(1));

    for stale in [false, true] {
        let (mut app, entity) = app(&mut player_runtime);
        let point = ui::UiPoint::new(640.0, 156.0).unwrap();
        let hit = app
            .world()
            .resource::<UiPresentationResource>()
            .hit_test_form(point)
            .unwrap();
        assert_eq!(
            hit.1,
            client_ui::ui_runtime::LocalFormAction::SubmitButton(0)
        );
        if stale {
            // Reusing an ID requires the previous form and its answer to retire first.
            let mut runtime = app.world_mut().resource_mut::<UiRuntimeResource>();
            runtime
                .respond_to_server_form(hit.0, client_ui::ui_runtime::LocalFormAction::Dismiss)
                .unwrap();
            assert!(
                flush_form_response(
                    &mut runtime,
                    |_| false,
                    |packet| {
                        assert_eq!(packet, protocol::modal_form_cancel_response(hit.0.form_id));
                        Ok(())
                    }
                )
                .unwrap()
            );
            runtime.apply(&mut player_runtime, retained(7, 2)).unwrap();
            assert_ne!(runtime.server_forms().active().unwrap().identity, hit.0);
        }
        app.world_mut()
            .get_mut::<Window>(entity)
            .unwrap()
            .set_cursor_position(Some(Vec2::new(point.x(), point.y())));
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        app.update();
        let sent = flush_form_response(
            &mut app.world_mut().resource_mut::<UiRuntimeResource>(),
            |_| false,
            |_| Ok(()),
        )
        .unwrap();
        assert_eq!(sent, !stale);
        assert!(
            !flush_form_response(
                &mut app.world_mut().resource_mut::<UiRuntimeResource>(),
                |_| false,
                |_| Ok(())
            )
            .unwrap()
        );
        if stale {
            assert!(
                app.world()
                    .resource::<UiRuntimeResource>()
                    .server_forms()
                    .active()
                    .is_some()
            );
        }
        assert!(!app.world().resource::<MenuRuntime>().is_visible());
    }
}

#[test]
fn enter_reveals_a_hidden_button_before_it_can_submit() {
    let mut player_runtime = client_state::PlayerRuntime(player_state::PlayerState::new(1));

    let mut event = retained(7, 1);
    if let protocol::UiEvent::Form(form) = &mut event.event
        && let protocol::ServerFormModel::TextMenu(menu) = &mut form.model
    {
        menu.content = "Long body\n".repeat(100).into();
        menu.omitted_images = 1;
    }
    let (mut app, entity) = app_for_event(&mut player_runtime, event);
    let identity = app
        .world()
        .resource::<UiRuntimeResource>()
        .server_forms()
        .active()
        .unwrap()
        .identity;
    assert!(
        !app.world()
            .resource::<UiPresentationResource>()
            .form_button_visible(identity, 0)
    );
    press(&mut app, entity, KeyCode::Enter);
    app.update();
    let runtime = app
        .world_mut()
        .remove_resource::<UiRuntimeResource>()
        .unwrap();
    assert!(runtime.server_forms().active().is_some());
    assert!(runtime.server_forms().scroll() > 0);
    app.world_mut()
        .resource_mut::<UiPresentationResource>()
        .build(
            &player_runtime,
            &runtime,
            0,
            [1280, 720],
            ui::DpiScale::new(1.0).unwrap(),
        )
        .unwrap();
    assert!(
        app.world()
            .resource::<UiPresentationResource>()
            .form_button_visible(identity, 0)
    );
    app.insert_resource(runtime);
    press(&mut app, entity, KeyCode::Enter);
    app.update();
    assert!(
        flush_form_response(
            &mut app.world_mut().resource_mut::<UiRuntimeResource>(),
            |_| false,
            |_| Ok(())
        )
        .unwrap()
    );
    assert!(
        !flush_form_response(
            &mut app.world_mut().resource_mut::<UiRuntimeResource>(),
            |_| false,
            |_| Ok(())
        )
        .unwrap()
    );
}

// A press then release over a button's drawn rect answers with that button's
// index, on a HiDPI window whose cursor reports logical pixels.
#[test]
fn clicking_an_engine_drawn_button_answers_its_index() {
    let mut player_runtime = client_state::PlayerRuntime(player_state::PlayerState::new(1));

    use bevy::input::mouse::MouseButtonInput;
    use {
        client_ui::test_support::mini_engine_presentation, client_ui::test_support::pack_harness,
    };
    let runtime = pack_harness::action_form(&mut player_runtime, "Menu", &["A", "B", "C"]);
    let mut presentation = mini_engine_presentation();
    let (physical, dpi) = ([2560, 1440], ui::DpiScale::new(2.0).unwrap());
    presentation
        .build(&player_runtime, &runtime, 0, physical, dpi)
        .unwrap();
    let identity = runtime.server_forms().active().unwrap().identity;
    let frame = presentation.form_engine_frame(identity).unwrap();
    let hit = frame
        .hits
        .iter()
        .find(|hit| hit.collection_index == Some(1))
        .unwrap();
    let centre = [
        frame.origin[0] + (hit.rect.x + hit.rect.w / 2.0) as f32 * frame.scale,
        frame.origin[1] + (hit.rect.y + hit.rect.h / 2.0) as f32 * frame.scale,
    ];
    let mut app = App::new();
    app.add_message::<KeyboardInput>()
        .add_message::<MouseWheel>()
        .add_message::<MouseButtonInput>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<AccumulatedMouseMotion>()
        .insert_resource(UiRuntimeResource(runtime))
        .insert_resource(player_runtime.clone())
        .insert_resource(UiPresentationResource(Box::new(presentation)))
        .add_systems(Update, drive_server_form_input);
    let mut window = Window {
        focused: true,
        ..Default::default()
    };
    window.resolution.set_scale_factor_override(Some(2.0));
    window
        .resolution
        .set_physical_resolution(physical[0], physical[1]);
    window.set_cursor_position(Some(Vec2::new(centre[0], centre[1])));
    let entity = app
        .world_mut()
        .spawn((window, CursorOptions::default(), PrimaryWindow))
        .id();
    for state in [ButtonState::Pressed, ButtonState::Released] {
        if state == ButtonState::Pressed {
            app.world_mut()
                .resource_mut::<ButtonInput<MouseButton>>()
                .press(MouseButton::Left);
        }
        app.world_mut().write_message(MouseButtonInput {
            button: MouseButton::Left,
            state,
            window: entity,
        });
        app.update();
    }
    let mut response = None;
    flush_form_response(
        &mut app.world_mut().resource_mut::<UiRuntimeResource>(),
        |_| false,
        |packet| {
            response = Some(packet);
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(
        protocol::encode(&response.expect("the click answered")).unwrap(),
        protocol::encode(&protocol::modal_form_submit_response(
            3,
            protocol::ModalFormResponseSelection::ButtonIndex(1)
        ),)
        .unwrap()
    );
}

/// A click on a screen over the form is that screen's, even once it has closed and the form reads
/// the frames after it. The frames run without a fixed tick between them, which is what keeps raw
/// edges readable into the next frame in the real app, as `TimePlugin` only swaps messages after one.
#[test]
fn a_click_on_a_screen_over_the_form_does_not_replay_on_the_form() {
    use bevy::input::mouse::MouseButtonInput;
    use {
        client_ui::test_support::mini_engine_presentation, client_ui::test_support::pack_harness,
    };
    let mut player_runtime = client_state::PlayerRuntime(player_state::PlayerState::new(1));
    let mut runtime = pack_harness::action_form(&mut player_runtime, "Menu", &["A", "B", "C"]);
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
    let hit = frame
        .hits
        .iter()
        .find(|hit| hit.collection_index == Some(1))
        .unwrap();
    let centre = Vec2::new(
        frame.origin[0] + (hit.rect.x + hit.rect.w / 2.0) as f32 * frame.scale,
        frame.origin[1] + (hit.rect.y + hit.rect.h / 2.0) as f32 * frame.scale,
    );
    assert!(runtime.credits_mut().open(1, 1, 0));
    let mut app = App::new();
    app.add_message::<KeyboardInput>()
        .add_message::<MouseWheel>()
        .add_message::<MouseButtonInput>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<AccumulatedMouseMotion>()
        .insert_resource(UiRuntimeResource(runtime))
        .insert_resource(player_runtime.clone())
        .insert_resource(UiPresentationResource(Box::new(presentation)))
        .add_systems(Update, drive_server_form_input);
    let mut window = Window {
        focused: true,
        ..Default::default()
    };
    window.resolution.set_physical_resolution(1280, 720);
    window.set_cursor_position(Some(centre));
    let entity = app
        .world_mut()
        .spawn((window, CursorOptions::default(), PrimaryWindow))
        .id();
    for state in [ButtonState::Pressed, ButtonState::Released] {
        app.world_mut().write_message(MouseButtonInput {
            button: MouseButton::Left,
            state,
            window: entity,
        });
    }
    app.world_mut().run_schedule(Update);
    let mut runtime = app.world_mut().resource_mut::<UiRuntimeResource>();
    runtime.credits_mut().skip(0);
    let closed = runtime.credits_mut().flush(Some(1), |_| Ok(()));
    assert_eq!(closed, Ok(true));
    assert!(!runtime.credits().owns_input());
    app.world_mut().run_schedule(Update);
    let mut response = None;
    flush_form_response(
        &mut app.world_mut().resource_mut::<UiRuntimeResource>(),
        |_| false,
        |packet| {
            response = Some(packet);
            Ok(())
        },
    )
    .unwrap();
    assert!(response.is_none(), "the click answered the form under it");
}

// A key held from gameplay auto-repeats; repeats must never press form buttons (pages skipped).
#[test]
fn held_keys_auto_repeating_into_an_open_form_do_not_answer_it() {
    use bevy::input::mouse::MouseButtonInput;
    use client_ui::test_support::pack_harness;
    let mut player_runtime = client_state::PlayerRuntime(player_state::PlayerState::new(1));
    let runtime = pack_harness::action_form(&mut player_runtime, "Menu", &["A", "B", "C"]);
    // Vanilla's form screen carries the real key mappings; skipped without the installed pack.
    let Some(mut presentation) = pack_harness::engine_presentation() else {
        return;
    };
    let (physical, dpi) = ([2560, 1440], ui::DpiScale::new(2.0).unwrap());
    presentation
        .build(&player_runtime, &runtime, 0, physical, dpi)
        .unwrap();
    let identity = runtime.server_forms().active().unwrap().identity;
    let frame = presentation.form_engine_frame(identity).unwrap();
    let hit = frame
        .hits
        .iter()
        .find(|hit| hit.collection_index == Some(1))
        .unwrap();
    let centre = [
        frame.origin[0] + (hit.rect.x + hit.rect.w / 2.0) as f32 * frame.scale,
        frame.origin[1] + (hit.rect.y + hit.rect.h / 2.0) as f32 * frame.scale,
    ];
    let mut app = App::new();
    app.add_message::<KeyboardInput>()
        .add_message::<MouseWheel>()
        .add_message::<MouseButtonInput>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<AccumulatedMouseMotion>()
        .insert_resource(UiRuntimeResource(runtime))
        .insert_resource(player_runtime)
        .insert_resource(UiPresentationResource(Box::new(presentation)))
        .add_systems(Update, drive_server_form_input);
    let mut window = Window {
        focused: true,
        ..Default::default()
    };
    window.resolution.set_scale_factor_override(Some(2.0));
    window
        .resolution
        .set_physical_resolution(physical[0], physical[1]);
    window.set_cursor_position(Some(Vec2::new(centre[0], centre[1])));
    let entity = app
        .world_mut()
        .spawn((window, CursorOptions::default(), PrimaryWindow))
        .id();
    // Space held for a jump keeps auto-repeating after the form opens.
    for _ in 0..4 {
        app.world_mut().write_message(KeyboardInput {
            key_code: KeyCode::Space,
            logical_key: Key::Space,
            state: ButtonState::Pressed,
            text: Some(" ".into()),
            repeat: true,
            window: entity,
        });
        app.update();
    }
    let mut response = None;
    flush_form_response(
        &mut app.world_mut().resource_mut::<UiRuntimeResource>(),
        |_| false,
        |packet| {
            response = Some(packet);
            Ok(())
        },
    )
    .unwrap();
    assert!(response.is_none(), "an auto-repeated key answered the form");
}

// Reissuing a page while its button is held must not transfer that click to the new revision.
#[test]
fn a_release_after_the_next_page_arrives_does_not_click_it() {
    use bevy::input::mouse::MouseButtonInput;
    use client_ui::test_support::pack_harness;
    use client_ui::ui_runtime::SequencedUiEvent;
    use protocol::{FormKind, FormRequestEvent, ServerFormModel, TextMenuForm, UiEvent};
    use std::sync::Arc;
    let mut presentation = client_ui::test_support::mini_engine_presentation();
    let mut player_runtime = client_state::PlayerRuntime(player_state::PlayerState::new(1));
    let runtime = pack_harness::action_form(&mut player_runtime, "Menu", &["A", "B", "C"]);
    let (physical, dpi) = ([1280, 720], ui::DpiScale::new(1.0).unwrap());
    presentation
        .build(&player_runtime, &runtime, 0, physical, dpi)
        .unwrap();
    let identity = runtime.server_forms().active().unwrap().identity;
    let frame = presentation.form_engine_frame(identity).unwrap();
    let hit = frame
        .hits
        .iter()
        .find(|hit| hit.collection_index == Some(1))
        .unwrap();
    let centre = [
        frame.origin[0] + (hit.rect.x + hit.rect.w / 2.0) as f32 * frame.scale,
        frame.origin[1] + (hit.rect.y + hit.rect.h / 2.0) as f32 * frame.scale,
    ];
    let mut app = App::new();
    app.add_message::<KeyboardInput>()
        .add_message::<MouseWheel>()
        .add_message::<MouseButtonInput>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<AccumulatedMouseMotion>()
        .insert_resource(UiRuntimeResource(runtime))
        .insert_resource(player_runtime)
        .insert_resource(UiPresentationResource(Box::new(presentation)))
        .add_systems(Update, drive_server_form_input);
    let mut window = Window {
        focused: true,
        ..Default::default()
    };
    window
        .resolution
        .set_physical_resolution(physical[0], physical[1]);
    window.set_cursor_position(Some(Vec2::new(centre[0], centre[1])));
    let entity = app
        .world_mut()
        .spawn((window, CursorOptions::default(), PrimaryWindow))
        .id();
    let send = |app: &mut App, state: ButtonState| {
        {
            let mut mouse = app.world_mut().resource_mut::<ButtonInput<MouseButton>>();
            match state {
                ButtonState::Pressed => mouse.press(MouseButton::Left),
                ButtonState::Released => mouse.release(MouseButton::Left),
            }
        }
        app.world_mut().write_message(MouseButtonInput {
            button: MouseButton::Left,
            state,
            window: entity,
        });
        app.update();
    };
    let take = |app: &mut App| {
        let mut sent = Vec::new();
        flush_form_response(
            &mut app.world_mut().resource_mut::<UiRuntimeResource>(),
            |_| false,
            |packet| {
                sent.push(packet);
                Ok(())
            },
        )
        .unwrap();
        sent
    };
    send(&mut app, ButtonState::Pressed);
    let first = take(&mut app);
    assert!(first.is_empty(), "pointer selection waits for release");
    // The first page closes before the server sends the next request.
    // Its held pointer must not transfer to the next page, even with the same ID.
    app.world_mut()
        .resource_mut::<UiRuntimeResource>()
        .respond_to_server_form(identity, client_ui::ui_runtime::LocalFormAction::Dismiss)
        .unwrap();
    assert_eq!(
        take(&mut app),
        vec![protocol::modal_form_cancel_response(identity.form_id)]
    );
    app.world_mut()
        .resource_scope(|world, mut runtime: Mut<UiRuntimeResource>| {
            let mut player_runtime = world
                .remove_resource::<client_state::PlayerRuntime>()
                .unwrap();
            runtime
                .apply(
                    &mut player_runtime,
                    SequencedUiEvent {
                        session_id: 1,
                        fifo_sequence: 2,
                        local_millis: 0,
                        server_tick: None,
                        event: UiEvent::Form(FormRequestEvent {
                            form_id: identity.form_id,
                            kind: FormKind::Menu,
                            title: Some(Arc::from("Next")),
                            json: Arc::from("{}"),
                            model: ServerFormModel::TextMenu(TextMenuForm {
                                title: "Next".into(),
                                content: "".into(),
                                buttons: ["A", "B", "C"]
                                    .iter()
                                    .map(|text| protocol::FormText::from(*text))
                                    .collect(),
                                button_images: Vec::new().into(),
                                omitted_images: 0,
                            }),
                        }),
                    },
                )
                .unwrap();
            world
                .resource_mut::<UiPresentationResource>()
                .build(&player_runtime, &runtime, 16, physical, dpi)
                .unwrap();
            world.insert_resource(player_runtime);
        });
    app.update();
    send(&mut app, ButtonState::Released);
    let second = take(&mut app);
    assert!(
        second.is_empty(),
        "the old press must not answer the reissued page: {second:?}"
    );
    send(&mut app, ButtonState::Pressed);
    send(&mut app, ButtonState::Released);
    assert_eq!(
        take(&mut app),
        vec![protocol::modal_form_submit_response(
            identity.form_id,
            protocol::ModalFormResponseSelection::ButtonIndex(1),
        )],
        "a fresh click answers the new page exactly once"
    );
}

// With no form open, a left click stays gameplay's: the form input system never swallows it.
#[test]
fn a_click_without_a_form_reaches_gameplay() {
    let player_runtime = client_state::PlayerRuntime(player_state::PlayerState::new(1));

    use bevy::input::mouse::MouseButtonInput;
    let mut app = App::new();
    let runtime = UiRuntime::new(1);
    let mut presentation = UiPresentationRuntime::new(fixture_font()).unwrap();
    presentation
        .build(
            &player_runtime,
            &runtime,
            0,
            [1280, 720],
            ui::DpiScale::new(1.0).unwrap(),
        )
        .unwrap();
    app.add_message::<KeyboardInput>()
        .add_message::<MouseWheel>()
        .add_message::<MouseButtonInput>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<AccumulatedMouseMotion>()
        .insert_resource(UiRuntimeResource(runtime))
        .insert_resource(player_runtime.clone())
        .insert_resource(UiPresentationResource(Box::new(presentation)))
        .add_systems(Update, drive_server_form_input);
    let entity = app
        .world_mut()
        .spawn((
            Window {
                focused: true,
                ..Default::default()
            },
            CursorOptions::default(),
            PrimaryWindow,
        ))
        .id();
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Left);
    app.world_mut().write_message(MouseButtonInput {
        button: MouseButton::Left,
        state: ButtonState::Pressed,
        window: entity,
    });
    app.update();
    assert!(
        app.world()
            .resource::<ButtonInput<MouseButton>>()
            .just_pressed(MouseButton::Left),
        "the swing click must survive the form input system"
    );
}

/// A form input app over a custom form holding a toggle and an empty edit box, with the
/// physical-pixel centres of both controls.
struct CustomFormApp {
    app: App,
    entity: Entity,
    toggle: Vec2,
    edit_box: Vec2,
}

/// Builds [`CustomFormApp`] with `configure` adding its systems, or `None` without local carriers.
fn custom_form_app(configure: impl FnOnce(&mut App)) -> Option<CustomFormApp> {
    use client_ui::test_support::pack_harness;
    use json_ui::HitKind;
    use protocol::{CustomForm, CustomFormElement, FormRequestEvent, ServerFormModel, UiEvent};
    use std::sync::Arc;
    let mut player_runtime = client_state::PlayerRuntime(player_state::PlayerState::new(1));
    let mut presentation = pack_harness::engine_presentation()?;
    let mut runtime = UiRuntime::new(1);
    runtime
        .apply(
            &mut player_runtime,
            client_ui::ui_runtime::SequencedUiEvent {
                session_id: 1,
                fifo_sequence: 1,
                local_millis: 0,
                server_tick: None,
                event: UiEvent::Form(FormRequestEvent {
                    form_id: 3,
                    kind: protocol::FormKind::Custom,
                    title: Some(Arc::from("T")),
                    json: Arc::from("{}"),
                    model: ServerFormModel::Custom(CustomForm {
                        icon: None,
                        title: "T".into(),
                        elements: vec![
                            CustomFormElement::Toggle {
                                control_locked: Default::default(),
                                text: "On".into(),
                                default: false,
                                tooltip: None,
                            },
                            CustomFormElement::Input {
                                control_locked: Default::default(),
                                text: "Name".into(),
                                placeholder: "".into(),
                                default: Arc::from(""),
                                tooltip: None,
                            },
                        ]
                        .into(),
                        submit: None,
                    }),
                }),
            },
        )
        .unwrap();
    let (physical, dpi) = ([2560, 1440], ui::DpiScale::new(2.0).unwrap());
    presentation
        .build(&player_runtime, &runtime, 0, physical, dpi)
        .unwrap();
    let identity = runtime.server_forms().active().unwrap().identity;
    let frame = presentation.form_engine_frame(identity).unwrap().clone();
    let centre = |kind: HitKind| {
        let hit = frame.hits.iter().find(|hit| hit.kind == kind).unwrap();
        Vec2::new(
            frame.origin[0] + (hit.rect.x + hit.rect.w / 2.0) as f32 * frame.scale,
            frame.origin[1] + (hit.rect.y + hit.rect.h / 2.0) as f32 * frame.scale,
        )
    };
    let mut app = App::new();
    app.add_message::<KeyboardInput>()
        .add_message::<MouseWheel>()
        .add_message::<bevy::input::mouse::MouseButtonInput>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<AccumulatedMouseMotion>()
        .insert_resource(UiRuntimeResource(runtime))
        .insert_resource(player_runtime)
        .insert_resource(UiPresentationResource(Box::new(presentation)));
    configure(&mut app);
    let mut window = Window {
        focused: true,
        ..Default::default()
    };
    window.resolution.set_scale_factor_override(Some(2.0));
    window
        .resolution
        .set_physical_resolution(physical[0], physical[1]);
    let entity = app
        .world_mut()
        .spawn((window, CursorOptions::default(), PrimaryWindow))
        .id();
    Some(CustomFormApp {
        app,
        entity,
        toggle: centre(HitKind::Toggle),
        edit_box: centre(HitKind::EditBox),
    })
}

/// Moves the cursor to `at`, then presses and releases the left button over two frames.
fn click_at(app: &mut App, entity: Entity, at: Vec2) {
    use bevy::input::mouse::MouseButtonInput;
    let mut windows = app.world_mut().query::<&mut Window>();
    windows
        .single_mut(app.world_mut())
        .unwrap()
        .set_cursor_position(Some(at));
    app.update();
    for state in [ButtonState::Pressed, ButtonState::Released] {
        if state == ButtonState::Pressed {
            app.world_mut()
                .resource_mut::<ButtonInput<MouseButton>>()
                .press(MouseButton::Left);
        }
        app.world_mut().write_message(MouseButtonInput {
            button: MouseButton::Left,
            state,
            window: entity,
        });
        app.update();
    }
}

/// The active form's edited values.
fn form_values(app: &App) -> Vec<client_ui::ui_runtime::forms::FormValue> {
    app.world()
        .resource::<UiRuntimeResource>()
        .server_forms()
        .engine()
        .values
        .clone()
}

/// A typed key event for `key` carrying `text`.
fn typed(entity: Entity, key: KeyCode, state: ButtonState, text: Option<&str>) -> KeyboardInput {
    KeyboardInput {
        key_code: key,
        logical_key: Key::Character(text.unwrap_or_default().into()),
        state,
        text: text.map(Into::into),
        repeat: false,
        window: entity,
    }
}

// A custom form's toggle and edit box keep their values through the mapping dispatcher.
#[test]
fn custom_form_toggle_and_input_edit_their_values() {
    use client_ui::ui_runtime::forms::FormValue;
    let Some(CustomFormApp {
        mut app,
        entity,
        toggle,
        edit_box,
    }) = custom_form_app(|app| {
        app.add_systems(Update, drive_server_form_input);
    })
    else {
        eprintln!(
            "skipping custom_form_toggle_and_input_edit_their_values: fixture unavailable; requires installed local carriers (make assets)"
        );
        return;
    };
    click_at(&mut app, entity, toggle);
    assert_eq!(form_values(&app)[0], FormValue::Toggle(true));
    click_at(&mut app, entity, edit_box);
    app.world_mut().write_message(typed(
        entity,
        KeyCode::KeyX,
        ButtonState::Pressed,
        Some("x"),
    ));
    app.update();
    assert_eq!(form_values(&app)[1], FormValue::Text("x".into()));
}

#[test]
fn explicit_form_return_survives_pending_response_after_overlay_focus_loss() {
    let mut player = client_state::PlayerRuntime(player_state::PlayerState::new(1));
    for key in [KeyCode::Enter, KeyCode::Escape] {
        let (mut app, window) = app(&mut player);
        let mut focus = client_state::CursorFocus::default();
        focus.begin_frame(false);
        app.insert_resource(focus)
            .init_resource::<client_state::ScreenFocus>()
            .insert_resource(client_presentation::camera::AutoFly::new(false))
            .add_systems(
                Update,
                (
                    client_shell::menu::screen_focus::publish_screen_focus,
                    crate::camera::update_cursor_capture,
                )
                    .chain()
                    .after(drive_menu_input),
            );
        app.update();
        {
            let mut focus = app.world_mut().resource_mut::<client_state::CursorFocus>();
            focus.begin_frame(true);
            focus.record_activation(true);
        }
        press(&mut app, window, key);
        app.update();
        if key == KeyCode::Enter {
            assert!(
                app.world()
                    .resource::<UiRuntimeResource>()
                    .server_forms()
                    .handoff_pending()
            );
        } else {
            assert!(
                app.world()
                    .resource::<UiRuntimeResource>()
                    .server_forms()
                    .active()
                    .is_none()
            );
        }
        assert!(
            app.world()
                .resource::<UiRuntimeResource>()
                .server_forms()
                .owns_input()
        );
        assert_eq!(
            app.world().get::<CursorOptions>(window).unwrap().grab_mode,
            bevy::window::CursorGrabMode::None
        );
        flush_form_response(
            &mut app.world_mut().resource_mut::<UiRuntimeResource>(),
            |_| false,
            |_| Ok(()),
        )
        .unwrap();
        app.world_mut()
            .resource_mut::<client_state::CursorFocus>()
            .begin_frame(true);
        app.world_mut()
            .resource_mut::<Time<Real>>()
            .advance_by(std::time::Duration::from_millis(
                client_ui::ui_runtime::FORM_HANDOFF_GRACE_MILLIS + 1,
            ));
        app.update();
        let cursor = app.world().get::<CursorOptions>(window).unwrap();
        assert_eq!(cursor.grab_mode, bevy::window::CursorGrabMode::Locked);
        assert!(!cursor.visible);
    }
}

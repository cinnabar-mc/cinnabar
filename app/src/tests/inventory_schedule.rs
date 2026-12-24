use crate::game_frame::configure_client_frame_schedule;
use crate::ui_runtime::outbound::flush_inventory_network;
use client_shell::ui_resources::{UiPresentationResource, UiRuntimeResource};
use client_state::PlayerRuntime;
use std::{collections::HashSet, sync::Arc};

use bevy::{
    ecs::schedule::{IntoSystemSet, NodeId, ScheduleGraph, Schedules, SystemSet},
    input::{
        ButtonInput, ButtonState,
        keyboard::{Key, KeyCode, KeyboardInput},
        mouse::AccumulatedMouseMotion,
        touch::Touches,
    },
    prelude::{App, IntoScheduleConfigs, MouseButton, ResMut, Resource, Update},
    time::{Real, Time},
    window::{CursorGrabMode, CursorOptions, PrimaryWindow, Window},
};
use protocol::{
    ContainerIdentity, ContainerOpenEvent, InventoryAuthority, InventoryContentEvent,
    InventoryEvent, ItemRegistryEvent, NetworkItemStack,
};
use semantic_input::Action;

use ui::UiPoint;
use ui_screens::container_actions::InventoryCellHit;
use {
    crate::{
        app::configure_client_production_frame_systems,
        runtime::network::receive_network_events,
        semantic_controls::{
            PendingDeviceFrame, SemanticInputRuntime, SemanticRouteState, SemanticTouchTargets,
            collect_raw_input, finalize_semantic_input_after_ui_authority, route_semantic_input,
            synchronize_semantic_input_authority,
        },
        ui_runtime::{
            drain_inventory_authority, drive_chat_keyboard_input, drive_inventory_ui_actions,
        },
    },
    client_shell::menu::{MenuClipboard, MenuRuntime, drive_menu_input},
    client_state::{ClientFrameSet, RuntimeSettings, SemanticInputSnapshot},
    ui_engine::test_support::fixture_font,
};
use {
    client_ui::ui_runtime::{UiRuntime, flush_inventory_send, presentation::UiPresentationRuntime},
    inventory::inventory_ledger::InventoryPendingState,
};

#[test]
fn production_schedule_drains_content_before_click_and_admits_only_in_network_send() {
    let mut app = App::new();
    configure_client_frame_schedule(&mut app);
    configure_client_production_frame_systems(&mut app);
    let schedules = app.world().resource::<Schedules>();
    let graph = schedules
        .get(Update)
        .expect("production Update schedule")
        .graph();

    assert_system_in_stage(
        graph,
        drain_inventory_authority,
        "drain_inventory_authority",
        ClientFrameSet::UiAuthority,
    );
    assert!(graph.dependency().graph().contains_edge(
        system_node(graph, receive_network_events, "receive_network_events"),
        system_set_node(
            drain_inventory_authority,
            graph,
            "drain_inventory_authority",
        ),
    ));
    assert_system_in_stage(
        graph,
        drive_inventory_ui_actions,
        "drive_inventory_ui_actions",
        ClientFrameSet::UiAuthority,
    );
    assert_system_in_stage(
        graph,
        drive_chat_keyboard_input,
        "drive_chat_keyboard_input",
        ClientFrameSet::UiAuthority,
    );
    assert_system_in_stage(
        graph,
        flush_inventory_network,
        "flush_inventory_network",
        ClientFrameSet::NetworkSend,
    );
    assert!(graph.dependency().graph().contains_edge(
        system_node(
            graph,
            drain_inventory_authority,
            "drain_inventory_authority"
        ),
        system_node(
            graph,
            drive_chat_keyboard_input,
            "drive_chat_keyboard_input"
        ),
    ));
    // Window hotkeys and live settings may run between these input owners.
    // The authority contract requires their order, including indirect edges.
    assert!(
        dependency_path_exists(
            graph,
            system_node(
                graph,
                drive_chat_keyboard_input,
                "drive_chat_keyboard_input"
            ),
            system_node(graph, drive_menu_input, "drive_menu_input"),
        ),
        "chat keyboard input must finish before menu input",
    );
    assert!(
        dependency_path_exists(
            graph,
            system_node(graph, drive_menu_input, "drive_menu_input"),
            system_node(
                graph,
                drive_inventory_ui_actions,
                "drive_inventory_ui_actions"
            ),
        ),
        "menu input must finish before inventory UI actions",
    );
    assert!(graph.dependency().graph().contains_edge(
        stage_node(graph, ClientFrameSet::Interaction),
        stage_node(graph, ClientFrameSet::NetworkSend),
    ));
}

#[test]
fn supported_open_suppresses_gameplay_before_content_and_escape_closes_before_menu() {
    let mut player_runtime = PlayerRuntime(player_state::PlayerState::new(1));

    let mut runtime = UiRuntime::new(1);
    runtime.publish_inventory_authority(&mut player_runtime, InventoryAuthority::Server);
    runtime
        .publish_local_runtime_id(&mut player_runtime, 1, 42)
        .unwrap();
    let mut app = App::new();
    configure_client_frame_schedule(&mut app);
    app.init_resource::<Time<Real>>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<AccumulatedMouseMotion>()
        .init_resource::<Touches>()
        .init_resource::<MenuClipboard>()
        .add_message::<KeyboardInput>()
        .insert_resource(UiRuntimeResource(runtime))
        .insert_resource(player_runtime.clone())
        .insert_resource(UiPresentationResource(Box::new(
            UiPresentationRuntime::new(fixture_font()).unwrap(),
        )))
        .insert_resource(MenuRuntime::new(false, 2, "Tester".to_owned()))
        .insert_resource(SameFrameIngress(Some(InventoryEvent::Open(
            ContainerOpenEvent {
                container: ContainerIdentity::window(1),
                window_type: 0,
                position: [0, 64, 0],
                runtime_entity_id: -1,
            },
        ))))
        .init_resource::<OpenSuppressionObserved>()
        .add_systems(
            Update,
            (
                route_same_frame_inventory_ingress,
                drain_inventory_authority,
                observe_open_suppression,
                drive_chat_keyboard_input,
                drive_menu_input,
            )
                .chain()
                .in_set(ClientFrameSet::UiAuthority),
        );
    let window = app
        .world_mut()
        .spawn((Window::default(), CursorOptions::default(), PrimaryWindow))
        .id();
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

    assert!(app.world().resource::<OpenSuppressionObserved>().0);
    assert!(!app.world().resource::<UiRuntimeResource>().inventory_open());
    assert!(
        app.world()
            .resource::<PlayerRuntime>()
            .inventory
            .ledger()
            .pending_batch()
            .unwrap()
            .is_some()
    );
    assert!(!app.world().resource::<MenuRuntime>().is_visible());
}

#[test]
fn scheduled_mouse_press_uses_same_frame_complete_and_partial_inventory_ingress() {
    let mut player_runtime = PlayerRuntime(player_state::PlayerState::new(1));

    for complete in [true, false] {
        run_scheduled_ingress_click(&mut player_runtime, complete);
    }
}

#[test]
fn keyboard_open_does_not_replay_its_click_and_next_fresh_click_is_inventory_owned() {
    let mut player_runtime = PlayerRuntime(player_state::PlayerState::new(1));

    let current = stack(6, 2, 55);
    let mut runtime = UiRuntime::new(1);
    runtime.publish_inventory_authority(&mut player_runtime, InventoryAuthority::Server);
    runtime
        .publish_local_runtime_id(&mut player_runtime, 1, 42)
        .unwrap();
    runtime
        .inventory_ledger_mut(&mut player_runtime)
        .apply(&content(current.clone()));

    let presentation = UiPresentationRuntime::new(fixture_font()).unwrap();
    let physical_size = [1280, 720];
    let pointer = (0..physical_size[1])
        .find_map(|y| {
            (0..physical_size[0]).find_map(|x| {
                let point = UiPoint::new(x as f32, y as f32).unwrap();
                let gui = presentation.inventory_gui_point(point, physical_size, 1.0)?;
                (presentation.inventory_slot_hit(gui, physical_size, 1.0) == Some(0))
                    .then_some(bevy::math::Vec2::new(x as f32, y as f32))
            })
        })
        .expect("slot zero has a physical hit point");
    let mut window = Window {
        focused: true,
        resolution: bevy::window::WindowResolution::new(1280, 720),
        ..Default::default()
    };
    window.set_cursor_position(Some(pointer));

    let mut app = App::new();
    configure_client_frame_schedule(&mut app);
    app.init_resource::<Time<Real>>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<AccumulatedMouseMotion>()
        .init_resource::<Touches>()
        .init_resource::<MenuClipboard>()
        .init_resource::<SemanticInputRuntime>()
        .init_resource::<SemanticInputSnapshot>()
        .init_resource::<PendingDeviceFrame>()
        .init_resource::<SemanticRouteState>()
        .init_resource::<SemanticTouchTargets>()
        .init_resource::<RuntimeSettings>()
        .add_message::<KeyboardInput>()
        .insert_resource(UiRuntimeResource(runtime))
        .insert_resource(player_runtime.clone())
        .insert_resource(UiPresentationResource(Box::new(presentation)))
        .insert_resource(MenuRuntime::new(false, 2, "Tester".to_owned()))
        .add_systems(Update, collect_raw_input.in_set(ClientFrameSet::RawInput))
        .add_systems(
            Update,
            route_semantic_input.in_set(ClientFrameSet::SemanticSample),
        )
        .add_systems(
            Update,
            (
                drive_chat_keyboard_input,
                drive_menu_input,
                drive_inventory_ui_actions,
                client_shell::menu::screen_focus::publish_screen_focus,
                synchronize_semantic_input_authority,
            )
                .chain()
                .in_set(ClientFrameSet::UiAuthority),
        )
        .add_systems(
            Update,
            finalize_semantic_input_after_ui_authority.in_set(ClientFrameSet::SemanticFinalize),
        );
    let window = app
        .world_mut()
        .spawn((window, CursorOptions::default(), PrimaryWindow))
        .id();
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::KeyE);
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Left);
    app.world_mut().write_message(KeyboardInput {
        key_code: KeyCode::KeyE,
        logical_key: Key::Character("e".into()),
        state: ButtonState::Pressed,
        text: Some("e".into()),
        repeat: false,
        window,
    });

    app.update();
    let runtime = app.world().resource::<UiRuntimeResource>();
    assert!(runtime.inventory_open());
    assert_eq!(
        app.world()
            .resource::<PlayerRuntime>()
            .inventory
            .ledger()
            .pending_state(),
        None
    );
    assert_eq!(
        app.world()
            .resource::<PlayerRuntime>()
            .inventory
            .ledger()
            .cursor_stack(),
        None
    );
    assert!(
        !app.world()
            .resource::<ButtonInput<MouseButton>>()
            .just_pressed(MouseButton::Left),
        "the click accompanying the open transition is consumed"
    );
    assert_eq!(
        app.world()
            .resource::<SemanticInputSnapshot>()
            .phase(Action::Attack),
        Default::default(),
        "the inventory-opening click cannot become gameplay attack"
    );
    assert!(
        crate::tests::with_ui_player(&mut app, |runtime, player| flush_inventory_send(
            player,
            runtime,
            10,
            |_| Ok::<_, ()>(())
        ))
        .unwrap(),
        "the personal open notification is admitted before a gesture"
    );

    {
        let mut cursor = app.world_mut().get_mut::<CursorOptions>(window).unwrap();
        cursor.grab_mode = CursorGrabMode::Locked;
        cursor.visible = false;
    }
    {
        let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        keys.press(KeyCode::Escape);
        keys.press(KeyCode::KeyE);
    }
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Left);
    for (key_code, logical_key) in [
        (KeyCode::Escape, Key::Escape),
        (KeyCode::KeyE, Key::Character("e".into())),
    ] {
        app.world_mut().write_message(KeyboardInput {
            key_code,
            logical_key,
            state: ButtonState::Pressed,
            text: None,
            repeat: false,
            window,
        });
    }

    app.update();
    let runtime = app.world().resource::<UiRuntimeResource>();
    assert!(
        runtime.inventory_open(),
        "the frame's last key keeps the latest open intent while the open reply is pending"
    );
    assert_eq!(
        app.world()
            .resource::<PlayerRuntime>()
            .inventory
            .ledger()
            .pending_state(),
        None
    );
    assert_eq!(
        app.world()
            .resource::<PlayerRuntime>()
            .inventory
            .ledger()
            .cursor_stack(),
        None
    );
    assert_eq!(
        app.world()
            .resource::<SemanticInputSnapshot>()
            .phase(Action::Attack),
        Default::default(),
        "a close-and-reopen frame must revoke its captured pointer sample"
    );
    assert!(
        !app.world()
            .resource::<ButtonInput<MouseButton>>()
            .pressed(MouseButton::Left),
        "a close-and-reopen frame must consume its pointer edge"
    );

    crate::tests::with_ui_player(&mut app, |runtime, player_runtime| {
        runtime
            .inventory_ledger_mut(player_runtime)
            .apply(&InventoryEvent::Open(ContainerOpenEvent {
                container: ContainerIdentity::window(2),
                window_type: -1,
                position: [0, 64, 0],
                runtime_entity_id: -1,
            }));
        assert!(runtime.inventory_open());
        assert!(
            !flush_inventory_send(player_runtime, runtime, 20, |_| Ok::<_, ()>(())).unwrap(),
            "the reply confirms the still-wanted window without a close cycle"
        );
    });
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Left);
    app.update();
    let mut predicted = current.clone();
    predicted.stack_network_id = app
        .world()
        .resource::<PlayerRuntime>()
        .inventory
        .ledger()
        .pending_request_id()
        .unwrap();
    assert_eq!(
        app.world()
            .resource::<PlayerRuntime>()
            .inventory
            .ledger()
            .cursor_stack(),
        Some(&predicted)
    );
    assert_eq!(
        app.world()
            .resource::<PlayerRuntime>()
            .inventory
            .ledger()
            .pending_state(),
        Some(InventoryPendingState::AwaitingTransport)
    );
    assert!(
        !app.world()
            .resource::<ButtonInput<MouseButton>>()
            .just_pressed(MouseButton::Left),
        "the inventory-owned click cannot leak to later gameplay systems"
    );
}

#[test]
fn closing_inventory_with_a_click_cannot_publish_attack_after_semantic_finalization() {
    for key_code in [KeyCode::KeyE, KeyCode::Escape] {
        let mut player_runtime = PlayerRuntime(player_state::PlayerState::new(1));
        let mut runtime = UiRuntime::new(1);
        runtime.publish_inventory_authority(&mut player_runtime, InventoryAuthority::Server);
        open_personal_inventory(&mut player_runtime, &mut runtime);

        let mut app = App::new();
        configure_client_frame_schedule(&mut app);
        app.init_resource::<Time<Real>>()
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<AccumulatedMouseMotion>()
            .init_resource::<Touches>()
            .init_resource::<MenuClipboard>()
            .init_resource::<SemanticInputRuntime>()
            .init_resource::<SemanticInputSnapshot>()
            .init_resource::<PendingDeviceFrame>()
            .init_resource::<SemanticRouteState>()
            .init_resource::<SemanticTouchTargets>()
            .init_resource::<RuntimeSettings>()
            .add_message::<KeyboardInput>()
            .insert_resource(UiRuntimeResource(runtime))
            .insert_resource(player_runtime.clone())
            .insert_resource(UiPresentationResource(Box::new(
                UiPresentationRuntime::new(fixture_font()).unwrap(),
            )))
            .insert_resource(MenuRuntime::new(false, 2, "Tester".to_owned()))
            .add_systems(Update, collect_raw_input.in_set(ClientFrameSet::RawInput))
            .add_systems(
                Update,
                route_semantic_input.in_set(ClientFrameSet::SemanticSample),
            )
            .add_systems(
                Update,
                (
                    drive_chat_keyboard_input,
                    drive_menu_input,
                    drive_inventory_ui_actions,
                    client_shell::menu::screen_focus::publish_screen_focus,
                    synchronize_semantic_input_authority,
                )
                    .chain()
                    .in_set(ClientFrameSet::UiAuthority),
            )
            .add_systems(
                Update,
                finalize_semantic_input_after_ui_authority.in_set(ClientFrameSet::SemanticFinalize),
            );
        let window = app
            .world_mut()
            .spawn((Window::default(), CursorOptions::default(), PrimaryWindow))
            .id();

        // Establish the same UiFocused authority that production retained
        // while the inventory was already open.
        app.update();
        {
            let mut cursor = app.world_mut().get_mut::<CursorOptions>(window).unwrap();
            cursor.grab_mode = CursorGrabMode::Locked;
            cursor.visible = false;
        }
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(key_code);
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        app.world_mut().write_message(KeyboardInput {
            key_code,
            logical_key: if key_code == KeyCode::Escape {
                Key::Escape
            } else {
                Key::Character("e".into())
            },
            state: ButtonState::Pressed,
            text: None,
            repeat: false,
            window,
        });

        app.update();

        assert!(!app.world().resource::<UiRuntimeResource>().inventory_open());
        assert_eq!(
            app.world()
                .resource::<SemanticInputSnapshot>()
                .phase(Action::Attack),
            Default::default(),
            "{key_code:?} close must revoke the pre-UI pointer sample"
        );
        assert!(
            !app.world()
                .resource::<ButtonInput<MouseButton>>()
                .pressed(MouseButton::Left),
            "{key_code:?} close must consume its simultaneous click"
        );

        app.update();
        assert_eq!(
            app.world()
                .resource::<SemanticInputSnapshot>()
                .phase(Action::Attack),
            Default::default(),
            "{key_code:?} close click cannot replay on the next gameplay frame"
        );
    }
}

#[test]
fn focus_loss_preserves_inventory_without_routing_pointer_actions() {
    for (menu_visible, window_focused) in [(true, true), (false, false)] {
        let mut player_runtime = PlayerRuntime(player_state::PlayerState::new(1));
        let current = stack(6, 2, 55);
        let mut runtime = UiRuntime::new(1);
        runtime.publish_inventory_authority(&mut player_runtime, InventoryAuthority::Server);
        runtime
            .inventory_ledger_mut(&mut player_runtime)
            .apply(&content(current));
        open_personal_inventory(&mut player_runtime, &mut runtime);

        let mut app = App::new();
        app.init_resource::<Time<Real>>()
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<AccumulatedMouseMotion>()
            .init_resource::<Touches>()
            .init_resource::<MenuClipboard>()
            .add_message::<KeyboardInput>()
            .insert_resource(UiRuntimeResource(runtime))
            .insert_resource(player_runtime.clone())
            .insert_resource(UiPresentationResource(Box::new(
                UiPresentationRuntime::new(fixture_font()).unwrap(),
            )))
            .insert_resource(MenuRuntime::new(menu_visible, 2, "Tester".to_owned()))
            .add_systems(
                Update,
                (
                    drive_chat_keyboard_input,
                    drive_menu_input,
                    drive_inventory_ui_actions,
                )
                    .chain(),
            );
        app.world_mut().spawn((
            Window {
                focused: window_focused,
                ..Default::default()
            },
            CursorOptions::default(),
            PrimaryWindow,
        ));
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);

        app.update();

        let runtime = app.world().resource::<UiRuntimeResource>();
        assert_eq!(
            app.world()
                .resource::<PlayerRuntime>()
                .inventory
                .ledger()
                .pending_state(),
            None
        );
        assert_eq!(
            app.world()
                .resource::<PlayerRuntime>()
                .inventory
                .ledger()
                .cursor_stack(),
            None
        );
        if menu_visible {
            assert!(
                !runtime.inventory_open(),
                "the visible menu tears down personal inventory ownership"
            );
            assert!(
                !app.world()
                    .resource::<PlayerRuntime>()
                    .inventory
                    .ledger()
                    .personal_inventory_desired_open(),
                "menu authority cannot leave a personal window desired"
            );
            assert!(
                !app.world()
                    .resource::<ButtonInput<MouseButton>>()
                    .pressed(MouseButton::Left),
                "the visible menu must consume its pointer before inventory routing"
            );
        } else {
            assert!(
                runtime.inventory_open(),
                "focus loss preserves the open inventory"
            );
            assert!(!app.world().resource::<MenuRuntime>().is_visible());
        }
    }
}

#[test]
fn pause_opening_escape_is_not_replayed_as_back_on_the_next_frame() {
    let mut app = App::new();
    app.insert_resource(PlayerRuntime(player_state::PlayerState::new(1)));
    app.init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<Touches>()
        .init_resource::<MenuClipboard>()
        .add_message::<KeyboardInput>()
        .insert_resource(UiPresentationResource(Box::new(
            UiPresentationRuntime::new(fixture_font()).unwrap(),
        )))
        .insert_resource(MenuRuntime::new(false, 2, "Tester".to_owned()))
        .add_systems(Update, drive_menu_input);
    let window = app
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
    assert!(app.world().resource::<MenuRuntime>().is_visible());
    app.update();
    assert!(app.world().resource::<MenuRuntime>().is_visible());
}

#[test]
fn same_frame_storage_open_and_content_drive_real_button_input_before_network_send() {
    let mut player_runtime = PlayerRuntime(player_state::PlayerState::new(1));

    let current = stack(6, 3, 91);
    let mut runtime = UiRuntime::new(1);
    runtime.publish_inventory_authority(&mut player_runtime, InventoryAuthority::Server);
    let presentation = UiPresentationRuntime::new(fixture_font()).unwrap();
    let physical_size = [1280, 720];
    let pointer = (0..physical_size[1])
        .find_map(|y| {
            (0..physical_size[0]).find_map(|x| {
                let point = UiPoint::new(x as f32, y as f32).unwrap();
                let gui = presentation.inventory_gui_point(point, physical_size, 1.0)?;
                (presentation.inventory_cell_hit(
                    gui,
                    physical_size,
                    1.0,
                    client_ui::ui_runtime::presentation::inventory_pointer::InventoryScreen::Storage(
                        27,
                    ),
                ) == Some(InventoryCellHit::Storage(2)))
                .then_some(bevy::math::Vec2::new(x as f32, y as f32))
            })
        })
        .expect("storage slot two has a physical hit point");
    let mut window = Window {
        focused: true,
        resolution: bevy::window::WindowResolution::new(1280, 720),
        ..Default::default()
    };
    window.set_cursor_position(Some(pointer));
    let mut slots = vec![NetworkItemStack::default(); 27];
    slots[2] = current.clone();
    let ingress = vec![
        InventoryEvent::Open(ContainerOpenEvent {
            container: ContainerIdentity::window(1),
            window_type: 0,
            position: [0, 64, 0],
            runtime_entity_id: -1,
        }),
        InventoryEvent::Content(InventoryContentEvent {
            container: ContainerIdentity {
                window_id: Some(1),
                slot_type: Some(7),
                dynamic_id: None,
            },
            slots: Arc::from(slots),
            storage_item: NetworkItemStack::default(),
        }),
    ];

    let mut app = App::new();
    configure_client_frame_schedule(&mut app);
    app.init_resource::<Time<Real>>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<AccumulatedMouseMotion>()
        .init_resource::<Touches>()
        .init_resource::<MenuClipboard>()
        .add_message::<bevy::input::keyboard::KeyboardInput>()
        .insert_resource(UiRuntimeResource(runtime))
        .insert_resource(player_runtime.clone())
        .insert_resource(UiPresentationResource(Box::new(presentation)))
        .insert_resource(MenuRuntime::new(false, 2, "Tester".to_owned()))
        .insert_resource(SameFrameStorageIngress(ingress))
        .init_resource::<AdmissionObserved>()
        .add_systems(
            Update,
            (
                route_same_frame_storage_ingress,
                drain_inventory_authority,
                drive_chat_keyboard_input,
                drive_menu_input,
                drive_inventory_ui_actions,
            )
                .chain()
                .in_set(ClientFrameSet::UiAuthority),
        )
        .add_systems(
            Update,
            admit_inventory_request.in_set(ClientFrameSet::NetworkSend),
        );
    app.world_mut()
        .spawn((window, CursorOptions::default(), PrimaryWindow));
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Left);
    app.update();

    assert!(app.world().resource::<AdmissionObserved>().0);
    let runtime = app.world().resource::<UiRuntimeResource>();
    assert!(runtime.inventory_open());
    let mut predicted = current.clone();
    predicted.stack_network_id = app
        .world()
        .resource::<PlayerRuntime>()
        .inventory
        .ledger()
        .pending_request_id()
        .unwrap();
    assert_eq!(
        app.world()
            .resource::<PlayerRuntime>()
            .inventory
            .ledger()
            .cursor_stack(),
        Some(&predicted)
    );
    assert_eq!(
        app.world()
            .resource::<PlayerRuntime>()
            .inventory
            .ledger()
            .pending_state(),
        Some(InventoryPendingState::AwaitingResponse)
    );
    assert!(
        !app.world()
            .resource::<ButtonInput<MouseButton>>()
            .just_pressed(MouseButton::Left),
        "the storage-owned click cannot leak past UI authority"
    );
}

#[test]
fn same_frame_registry_and_inventory_authority_precede_occupied_merge_input() {
    let mut player_runtime = PlayerRuntime(player_state::PlayerState::new(1));

    let mut runtime = UiRuntime::new(1);
    runtime.publish_inventory_authority(&mut player_runtime, InventoryAuthority::Server);
    open_personal_inventory(&mut player_runtime, &mut runtime);
    let presentation = UiPresentationRuntime::new(fixture_font()).unwrap();
    let physical_size = [1280, 720];
    let pointer = (0..physical_size[1])
        .find_map(|y| {
            (0..physical_size[0]).find_map(|x| {
                let point = UiPoint::new(x as f32, y as f32).unwrap();
                let gui = presentation.inventory_gui_point(point, physical_size, 1.0)?;
                (presentation.inventory_slot_hit(gui, physical_size, 1.0) == Some(0))
                    .then_some(bevy::math::Vec2::new(x as f32, y as f32))
            })
        })
        .expect("slot zero has a physical hit point");
    let mut window = Window {
        focused: true,
        resolution: bevy::window::WindowResolution::new(1280, 720),
        ..Default::default()
    };
    window.set_cursor_position(Some(pointer));
    let ingress = SameFrameMergeIngress {
        registry: Some(protocol::test_support::items::component_item_registry(
            "minecraft:apple",
            6,
            protocol::ITEM_DEFAULT_MAX_STACK_SIZE,
            0,
        )),
        inventory: vec![content(stack(6, 60, 60)), cursor_content(stack(6, 33, 33))],
    };

    let mut app = App::new();
    configure_client_frame_schedule(&mut app);
    app.init_resource::<Time<Real>>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<AccumulatedMouseMotion>()
        .init_resource::<Touches>()
        .init_resource::<MenuClipboard>()
        .add_message::<bevy::input::keyboard::KeyboardInput>()
        .insert_resource(UiRuntimeResource(runtime))
        .insert_resource(player_runtime.clone())
        .insert_resource(UiPresentationResource(Box::new(presentation)))
        .insert_resource(MenuRuntime::new(false, 2, "Tester".to_owned()))
        .insert_resource(ingress)
        .init_resource::<AdmissionObserved>()
        .add_systems(
            Update,
            (
                route_same_frame_merge_ingress,
                drain_inventory_authority,
                drive_chat_keyboard_input,
                drive_menu_input,
                drive_inventory_ui_actions,
            )
                .chain()
                .in_set(ClientFrameSet::UiAuthority),
        )
        .add_systems(
            Update,
            admit_inventory_request.in_set(ClientFrameSet::NetworkSend),
        );
    app.world_mut()
        .spawn((window, CursorOptions::default(), PrimaryWindow));
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Left);

    // The same-frame cursor stack is already held, so the press itself merges it.
    app.update();

    assert!(app.world().resource::<AdmissionObserved>().0);
    let ledger = app.world().resource::<PlayerRuntime>().inventory.ledger();
    assert_eq!(ledger.displayed_stack(0).map(|stack| stack.count), Some(64));
    assert_eq!(ledger.cursor_stack().map(|stack| stack.count), Some(29));
}

fn run_scheduled_ingress_click(player_runtime: &mut PlayerRuntime, complete: bool) {
    *player_runtime = PlayerRuntime(player_state::PlayerState::new(1));
    let stale = stack(5, 1, 44);
    let current = stack(6, 2, 55);
    let mut runtime = UiRuntime::new(1);
    runtime.publish_inventory_authority(player_runtime, InventoryAuthority::Server);
    runtime
        .inventory_ledger_mut(player_runtime)
        .apply(&content(stale));
    open_personal_inventory(player_runtime, &mut runtime);

    let presentation = UiPresentationRuntime::new(fixture_font()).unwrap();
    let physical_size = [1280, 720];
    let pointer = (0..physical_size[1])
        .find_map(|y| {
            (0..physical_size[0]).find_map(|x| {
                let point = UiPoint::new(x as f32, y as f32).unwrap();
                let gui = presentation.inventory_gui_point(point, physical_size, 1.0)?;
                (presentation.inventory_slot_hit(gui, physical_size, 1.0) == Some(0))
                    .then_some(bevy::math::Vec2::new(x as f32, y as f32))
            })
        })
        .expect("slot zero has a physical hit point");
    let mut window = Window {
        focused: true,
        resolution: bevy::window::WindowResolution::new(1280, 720),
        ..Default::default()
    };
    window.set_cursor_position(Some(pointer));

    let mut app = App::new();
    configure_client_frame_schedule(&mut app);
    app.init_resource::<Time<Real>>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<AccumulatedMouseMotion>()
        .init_resource::<Touches>()
        .init_resource::<MenuClipboard>()
        .add_message::<bevy::input::keyboard::KeyboardInput>()
        .insert_resource(UiRuntimeResource(runtime))
        .insert_resource(player_runtime.clone())
        .insert_resource(UiPresentationResource(Box::new(presentation)))
        .insert_resource(MenuRuntime::new(false, 2, "Tester".to_owned()))
        .insert_resource(SameFrameIngress(Some(if complete {
            content(current.clone())
        } else {
            partial_content(current.clone())
        })))
        .init_resource::<AdmissionObserved>()
        .add_systems(
            Update,
            (
                route_same_frame_inventory_ingress,
                drain_inventory_authority,
                drive_chat_keyboard_input,
                drive_menu_input,
                drive_inventory_ui_actions,
            )
                .chain()
                .in_set(ClientFrameSet::UiAuthority),
        )
        .add_systems(
            Update,
            admit_inventory_request.in_set(ClientFrameSet::NetworkSend),
        );
    app.world_mut()
        .spawn((window, CursorOptions::default(), PrimaryWindow));
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Left);

    app.update();

    assert!(app.world().resource::<AdmissionObserved>().0);
    let mut predicted = current.clone();
    predicted.stack_network_id = app
        .world()
        .resource::<PlayerRuntime>()
        .inventory
        .ledger()
        .pending_request_id()
        .unwrap();
    assert_eq!(
        app.world()
            .resource::<PlayerRuntime>()
            .inventory
            .ledger()
            .cursor_stack(),
        Some(&predicted)
    );
    assert_eq!(
        app.world()
            .resource::<PlayerRuntime>()
            .inventory
            .ledger()
            .pending_state(),
        Some(InventoryPendingState::AwaitingResponse)
    );
    assert!(
        !app.world()
            .resource::<ButtonInput<MouseButton>>()
            .just_pressed(MouseButton::Left),
        "the inventory-owned click cannot leak past UI authority"
    );
}

#[derive(Resource)]
struct SameFrameIngress(Option<InventoryEvent>);

#[derive(Resource)]
struct SameFrameStorageIngress(Vec<InventoryEvent>);

#[derive(Resource)]
struct SameFrameMergeIngress {
    registry: Option<ItemRegistryEvent>,
    inventory: Vec<InventoryEvent>,
}

#[derive(Default, Resource)]
struct AdmissionObserved(bool);

#[derive(Default, Resource)]
struct OpenSuppressionObserved(bool);

fn observe_open_suppression(
    player_runtime: bevy::prelude::Res<PlayerRuntime>,
    runtime: bevy::prelude::Res<UiRuntimeResource>,
    mut observed: ResMut<OpenSuppressionObserved>,
) {
    observed.0 = runtime.inventory_open() && runtime.ui_focused(&player_runtime);
}

fn route_same_frame_inventory_ingress(
    mut player_runtime: bevy::prelude::ResMut<PlayerRuntime>,
    mut ingress: ResMut<SameFrameIngress>,
    mut runtime: ResMut<UiRuntimeResource>,
) {
    if let Some(event) = ingress.0.take() {
        runtime
            .enqueue_inventory_event(&mut player_runtime, 1, 1, event)
            .unwrap();
    }
}

fn route_same_frame_storage_ingress(
    mut player_runtime: bevy::prelude::ResMut<PlayerRuntime>,
    mut ingress: ResMut<SameFrameStorageIngress>,
    mut runtime: ResMut<UiRuntimeResource>,
) {
    for (index, event) in ingress.0.drain(..).enumerate() {
        runtime
            .enqueue_inventory_event(&mut player_runtime, 1, index as u64 + 1, event)
            .unwrap();
    }
}

fn route_same_frame_merge_ingress(
    mut player_runtime: bevy::prelude::ResMut<PlayerRuntime>,
    mut ingress: ResMut<SameFrameMergeIngress>,
    mut runtime: ResMut<UiRuntimeResource>,
) {
    if let Some(registry) = ingress.registry.take() {
        runtime
            .enqueue_item_registry_event(&mut player_runtime, 1, 1, registry)
            .unwrap();
    }
    for (index, event) in ingress.inventory.drain(..).enumerate() {
        runtime
            .enqueue_inventory_event(&mut player_runtime, 1, index as u64 + 2, event)
            .unwrap();
    }
}

fn admit_inventory_request(
    mut player_runtime: bevy::prelude::ResMut<PlayerRuntime>,
    mut runtime: ResMut<UiRuntimeResource>,
    mut observed: ResMut<AdmissionObserved>,
) {
    observed.0 =
        flush_inventory_send(&mut player_runtime, &mut runtime, 10, |_| Ok::<_, ()>(())).unwrap();
}

fn open_personal_inventory(player_runtime: &mut PlayerRuntime, runtime: &mut UiRuntime) {
    runtime
        .publish_local_runtime_id(player_runtime, runtime.session_id(), 42)
        .unwrap();
    runtime.toggle_inventory(player_runtime, None);
    assert!(runtime.inventory_open());
    assert!(
        runtime
            .inventory_ledger_mut(player_runtime)
            .mark_transport_enqueued(0)
    );
    runtime
        .inventory_ledger_mut(player_runtime)
        .apply(&InventoryEvent::Open(ContainerOpenEvent {
            container: ContainerIdentity::window(2),
            window_type: -1,
            position: [0, 64, 0],
            runtime_entity_id: -1,
        }));
}

fn content(first: NetworkItemStack) -> InventoryEvent {
    InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity::window(0),
        slots: Arc::from(
            (0..36)
                .map(|index| {
                    if index == 0 {
                        first.clone()
                    } else {
                        NetworkItemStack::default()
                    }
                })
                .collect::<Vec<_>>(),
        ),
        storage_item: NetworkItemStack::default(),
    })
}

fn partial_content(first: NetworkItemStack) -> InventoryEvent {
    InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity::window(0),
        slots: Arc::from([first]),
        storage_item: NetworkItemStack::default(),
    })
}

/// Restates the held cursor through the fixed UI inventory slot.
fn cursor_content(stack: NetworkItemStack) -> InventoryEvent {
    InventoryEvent::Slot(protocol::InventorySlotEvent {
        identity: protocol::SlotIdentity {
            container: ContainerIdentity::window(protocol::UI_INVENTORY_WINDOW_ID),
            slot: 0,
        },
        stack,
        storage_item: None,
    })
}

fn stack(network_id: i32, count: u16, stack_network_id: i32) -> NetworkItemStack {
    NetworkItemStack {
        network_id,
        count,
        stack_network_id,
        ..NetworkItemStack::default()
    }
}

mod graph;
mod input_owner;
use graph::*;

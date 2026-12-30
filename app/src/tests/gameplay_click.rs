//! A left click during gameplay must reach the attack producers through the production input chain.
mod books;
mod latency;
mod touch;
use bevy::{
    input::{ButtonInput, keyboard::KeyboardInput, mouse::AccumulatedMouseMotion, touch::Touches},
    prelude::{App, MouseButton},
    time::{Real, Time},
    window::{CursorGrabMode, CursorOptions, PrimaryWindow, Window},
};
use client_shell::ui_resources::{UiPresentationResource, UiRuntimeResource};
use client_state::PlayerRuntime;
use semantic_input::Action;

use bevy::prelude::{IntoScheduleConfigs, Update};

use client_ui::ui_runtime::{UiRuntime, presentation::UiPresentationRuntime};
use {
    crate::{
        game_frame::configure_client_frame_schedule,
        semantic_controls::{
            collect_raw_input, finalize_semantic_input_after_ui_authority, route_semantic_input,
            synchronize_semantic_input_authority,
        },
        ui_runtime::{
            drain_inventory_authority, drive_chat_keyboard_input, drive_chat_ui_actions,
            drive_inventory_ui_actions, drive_server_form_input, drive_sign_editor,
            drive_world_inventory_keys, gameplay_touch::drive_gameplay_touch_targets,
        },
    },
    client_shell::menu::{MenuClipboard, MenuRuntime, drive_menu_input},
    client_state::{ClientFrameSet, RuntimeSettings, SemanticInputSnapshot},
    session_world::ClientWorld,
    ui_engine::test_support::fixture_font,
};

/// Builds the production input chain with a focused gameplay window.
pub(crate) fn gameplay_app(menu_visible: bool) -> App {
    let mut player_runtime = PlayerRuntime(player_state::PlayerState::new(1));
    let mut app = App::new();
    configure_client_frame_schedule(&mut app);
    // The production RawInput/SemanticSample/UiAuthority/SemanticFinalize registrations.
    app.add_message::<bevy::input::mouse::MouseWheel>()
        .add_message::<bevy::input::keyboard::KeyboardFocusLost>()
        .init_resource::<client_shell::ui_resources::FrameInputOwner>()
        .add_systems(
            Update,
            (drive_gameplay_touch_targets, collect_raw_input)
                .chain()
                .in_set(ClientFrameSet::RawInput),
        )
        .add_systems(
            Update,
            route_semantic_input.in_set(ClientFrameSet::SemanticSample),
        )
        .add_systems(
            Update,
            (
                crate::ui_runtime::input_owner::decide_input_owner,
                drive_sign_editor,
                drive_server_form_input,
                crate::ui_runtime::emotes::drive_emote_input,
                drive_chat_ui_actions,
                drain_inventory_authority,
                drive_chat_keyboard_input,
                drive_menu_input.run_if(client_shell::input_activity::menu_input_due),
                drive_inventory_ui_actions,
                // Connection and store drivers own no input and are left out.
                client_shell::menu::screen_focus::publish_screen_focus,
                synchronize_semantic_input_authority,
                drive_world_inventory_keys,
            )
                .chain()
                .in_set(ClientFrameSet::UiAuthority),
        )
        .add_systems(
            Update,
            finalize_semantic_input_after_ui_authority.in_set(ClientFrameSet::SemanticFinalize),
        );
    let mut runtime = UiRuntime::new(1);
    let local_runtime_id = 42;
    runtime
        .publish_local_runtime_id(&mut player_runtime, 1, local_runtime_id)
        .unwrap();
    app.init_resource::<Time<Real>>()
        .init_resource::<Time>()
        .init_resource::<client_state::ScreenInputConsumed>()
        .init_resource::<ButtonInput<bevy::input::keyboard::KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<AccumulatedMouseMotion>()
        .init_resource::<Touches>()
        .init_resource::<MenuClipboard>()
        .init_resource::<crate::semantic_controls::SemanticInputRuntime>()
        .init_resource::<SemanticInputSnapshot>()
        .init_resource::<crate::semantic_controls::PendingDeviceFrame>()
        .init_resource::<crate::semantic_controls::SemanticRouteState>()
        .init_resource::<crate::semantic_controls::SemanticTouchTargets>()
        .init_resource::<RuntimeSettings>()
        .insert_resource(ClientWorld::with_stream(chunk_pipeline::WorldStream::new(
            protocol::WorldBootstrap {
                dimension: 0,
                local_player_runtime_id: local_runtime_id,
                local_player_unique_id: 1,
                player_position: [0.0, 70.0, 0.0],
                world_spawn_position: [0, 70, 0],
                air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
                block_network_ids_are_hashes: false,
            },
        )))
        .init_resource::<client_presentation::local_player::LocalPlayerFrameCarrier>()
        .init_resource::<client_presentation::local_player::InteractionOriginSnapshot>()
        .add_message::<KeyboardInput>()
        .insert_resource(UiRuntimeResource(runtime))
        .insert_resource(player_runtime.clone())
        .insert_resource(UiPresentationResource(Box::new(
            UiPresentationRuntime::new(fixture_font()).unwrap(),
        )))
        .insert_resource(MenuRuntime::new(menu_visible, 2, "Tester".to_owned()));
    app.world_mut().spawn((
        Window {
            focused: true,
            ..Default::default()
        },
        CursorOptions {
            grab_mode: CursorGrabMode::Locked,
            visible: false,
            ..Default::default()
        },
        PrimaryWindow,
    ));
    app
}

fn click_phase(app: &mut App) -> semantic_input::ActionPhase {
    app.update();
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Left);
    app.update();
    app.world()
        .resource::<SemanticInputSnapshot>()
        .phase(Action::Attack)
}

/// A gameplay click becomes an attack press; with a menu open it does not.
#[test]
fn a_gameplay_click_reaches_attack_only_without_a_menu() {
    assert!(click_phase(&mut gameplay_app(false)).pressed);
    assert!(!click_phase(&mut gameplay_app(true)).pressed);
}

#[test]
fn quiet_frames_keep_mouse_look_and_wake_the_menu_on_input() {
    use bevy::input::keyboard::KeyCode;
    let mut app = gameplay_app(false);
    for _ in 0..4 {
        app.update();
    }
    app.world_mut()
        .resource_mut::<AccumulatedMouseMotion>()
        .delta = bevy::math::Vec2::new(12.0, -3.0);
    app.update();
    assert_ne!(
        app.world().resource::<SemanticInputSnapshot>().look_delta(),
        [0.0; 2]
    );
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::Escape);
    app.update();
    assert!(app.world().resource::<MenuRuntime>().is_visible());
}

#[test]
fn consent_discards_semantic_input_collected_before_approval() {
    let mut app = gameplay_app(false);
    app.update();
    app.insert_resource(client_state::ConsentInput(true));
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Left);
    app.update();
    let snapshot = app.world().resource::<SemanticInputSnapshot>();
    assert!(!snapshot.phase(Action::Attack).pressed);
    assert!(!snapshot.phase(Action::Attack).held);
    assert_eq!(snapshot.movement(), [0.0; 2]);
}

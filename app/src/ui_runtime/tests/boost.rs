use std::time::Duration;

use bevy::{prelude::*, window::PrimaryWindow};
use client_presentation::camera::FlyCamera;
use client_runtime::blob_cache::ClientBlobCacheOwner;
use client_shell::{
    menu::MenuRuntime,
    ui_resources::{FrameInputOwner, UiPresentationResource, UiRuntimeResource},
};
use client_state::{PlayerRuntime, RuntimeSettings};
use client_ui::ui_runtime::{UiRuntime, presentation::forms::ServerUiPack, scene_stack::Scene};
use launcher::menu::{
    MenuAction, MenuScreen,
    boost::{Action, Goal, Profile, Status, View},
    settings_options::{SettingId, layout::VideoTab},
    settings_sections::SettingSection,
};

use crate::{
    present_mode::{DisplayRefresh, PresentModeRuntime, apply_present_mode},
    runtime::world::ClientWorld,
    shell_adapters::drive_menu_services,
    ui_runtime::input_owner::decide_input_owner,
};

fn boost_app() -> (App, Entity) {
    let mut app = App::new();
    let mut menu = MenuRuntime::new(false, 2, "Boost".into());
    menu.open_pause();
    menu.activate(MenuAction::PauseSettings);
    menu.activate(MenuAction::SettingsSection(
        SettingSection::Video.definition().index,
    ));
    menu.activate(MenuAction::SettingsTab(VideoTab::Performance));
    menu.set_named_option(SettingId::RenderResolution, 100);
    menu.set_named_option(SettingId::MaxFramerate, 60);
    menu.activate(MenuAction::Boost(Action::Open));
    let mut presentation = client_ui::test_support::mini_engine_presentation();
    presentation.startup_mut().release(1);
    app.insert_resource(menu)
        .insert_resource(UiPresentationResource(presentation))
        .insert_resource(UiRuntimeResource(UiRuntime::new(1)))
        .init_resource::<FrameInputOwner>()
        .insert_resource(PlayerRuntime(player_state::PlayerState::new(1)))
        .insert_resource(ClientWorld {
            stream: Some(chunk_pipeline::WorldStream::new(protocol::WorldBootstrap {
                dimension: 0,
                local_player_runtime_id: 1,
                local_player_unique_id: 1,
                player_position: [0.0; 3],
                world_spawn_position: [0; 3],
                air_network_id: 0,
                block_network_ids_are_hashes: false,
            })),
            ..Default::default()
        })
        .insert_resource(PresentModeRuntime::from_startup(false, false, false, false))
        .init_resource::<ClientBlobCacheOwner>()
        .init_resource::<RuntimeSettings>()
        .init_resource::<Time<Real>>()
        .add_systems(
            Update,
            (decide_input_owner, apply_present_mode, drive_menu_services).chain(),
        );
    let window = app
        .world_mut()
        .spawn((
            Window {
                focused: true,
                ..Default::default()
            },
            PrimaryWindow,
        ))
        .id();
    app.world_mut()
        .spawn((FlyCamera::default(), Camera::default(), Transform::IDENTITY));
    set_refresh(&mut app, 120);
    app.update();
    (app, window)
}

fn set_refresh(app: &mut App, hz: u32) {
    app.insert_resource(DisplayRefresh(render_model::DisplayTiming {
        refresh: render_model::FrameRate::from_hz(hz),
        ..Default::default()
    }));
}

fn view(app: &App) -> View {
    app.world().resource::<MenuRuntime>().view().boost
}

fn profile(app: &App) -> Profile {
    Profile::from_video(
        &app.world()
            .resource::<RuntimeSettings>()
            .user_settings_update()
            .1
            .video,
    )
}

fn activate(app: &mut App, action: Action) {
    app.world_mut()
        .resource_mut::<MenuRuntime>()
        .activate(MenuAction::Boost(action));
    app.update();
}

fn measure(app: &mut App, finished: impl Fn(&App) -> bool) {
    for _ in 0..2_200 {
        let delta = if profile(app).resolution > 75 {
            Duration::from_millis(33)
        } else {
            Duration::from_micros(16_667)
        };
        app.world_mut()
            .resource_mut::<Time<Real>>()
            .advance_by(delta);
        app.update();
        if finished(app) {
            return;
        }
    }
    panic!(
        "Boost measurement did not reach the expected state: {:?}",
        view(app)
    );
}

fn complete(app: &mut App) -> Profile {
    activate(app, Action::Start(Goal::Stable60));
    measure(app, |app| matches!(view(app).status, Status::Result(_)));
    let Status::Result(result) = view(app).status else {
        unreachable!();
    };
    assert!(result.can_apply);
    assert_eq!(result.after.profile.resolution, 75);
    result.after.profile
}

#[test]
#[cfg(not(target_os = "android"))]
fn a_different_refresh_invalidates_apply_at_the_same_window_size() {
    let (mut app, _) = boost_app();
    let original = profile(&app);
    complete(&mut app);

    set_refresh(&mut app, 60);
    activate(&mut app, Action::Apply);
    assert_eq!(profile(&app), original);
    assert!(!view(&app).can_undo);
    assert!(matches!(view(&app).status, Status::Result(result) if !result.can_apply));

    set_refresh(&mut app, 120);
    app.update();
    assert!(matches!(view(&app).status, Status::Result(result) if !result.can_apply));
}

#[test]
fn apply_waits_for_focus_and_recovers_when_the_same_scene_returns() {
    let (mut app, window) = boost_app();
    let original = profile(&app);
    let measured = complete(&mut app);

    app.world_mut().get_mut::<Window>(window).unwrap().focused = false;
    activate(&mut app, Action::Apply);
    assert!(view(&app).unavailable.is_some());
    assert_eq!(profile(&app), original);
    assert!(!view(&app).can_undo);

    app.world_mut().get_mut::<Window>(window).unwrap().focused = true;
    app.update();
    assert_eq!(view(&app).unavailable, None);
    assert!(matches!(view(&app).status, Status::Result(result) if result.can_apply));
    activate(&mut app, Action::Apply);
    assert_eq!(profile(&app), measured);
    assert!(view(&app).can_undo);
}

#[test]
#[cfg(target_os = "android")]
fn a_trial_refresh_change_does_not_interrupt_android_sampling() {
    let (mut app, _) = boost_app();
    let original = profile(&app);
    activate(&mut app, Action::Start(Goal::Stable60));
    measure(&mut app, |app| profile(app) != original);

    set_refresh(&mut app, 60);
    app.update();
    assert!(matches!(view(&app).status, Status::Sampling { .. }));
    measure(&mut app, |app| {
        matches!(view(app).status, Status::Result(_))
    });
    assert!(matches!(view(&app).status, Status::Result(result) if result.can_apply));
}

#[test]
fn an_opaque_server_form_cancels_sampling_and_restores_the_baseline() {
    let (mut app, _) = boost_app();
    let original = profile(&app);
    activate(&mut app, Action::Start(Goal::Stable60));
    measure(&mut app, |app| profile(app) != original);
    assert!(matches!(view(&app).status, Status::Sampling { .. }));

    let screen_settings = {
        let mut presentation = app.world_mut().resource_mut::<UiPresentationResource>();
        presentation.set_server_ui_pack(&ServerUiPack {
            ui_layers: vec![vec![
                (
                    "ui/_ui_defs.json".into(),
                    br#"{"ui_defs":["ui/server_form.json"]}"#.to_vec(),
                ),
                (
                    "ui/server_form.json".into(),
                    br#"{"namespace":"server_form","third_party_server_screen":{"type":"screen","render_game_behind":false}}"#.to_vec(),
                ),
            ]],
            ..Default::default()
        });
        presentation.screen_settings()
    };
    app.world_mut()
        .resource_scope(|world, mut runtime: Mut<UiRuntimeResource>| {
            runtime.set_screen_settings(screen_settings);
            runtime
                .apply(
                    &mut world.resource_mut::<PlayerRuntime>(),
                    super::forms_fixture::retained(7, 1),
                )
                .unwrap();
        });
    app.update();

    assert_eq!(
        app.world().resource::<FrameInputOwner>().0,
        Scene::Menu(MenuScreen::Settings)
    );
    assert_eq!(view(&app).status, Status::Idle);
    assert!(view(&app).unavailable.is_some());
    assert_eq!(profile(&app), original);
    assert!(!view(&app).can_undo);
}

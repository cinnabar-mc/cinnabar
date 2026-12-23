//! When live frame times may change the world resolution, using the production pacing system.

use super::*;
use crate::{frame_pacing::tests::playing_world, present_mode::PresentModeRuntime};
use bevy::{ecs::system::RunSystemOnce, window::WindowOccluded};
use render_model::{DisplayTiming, FrameRate, UNFOCUSED_FRAME_RATE, VrrStatus};

/// A focused Vanilla session at 60 Hz with dynamic resolution on and a 100% ceiling.
fn fixture() -> World {
    let mut world = World::new();
    let mut player = PlayerRuntime(player_state::PlayerState::new(1));
    player.inventory.publish_local_runtime_id(1, 42).unwrap();
    world.insert_resource(player);
    let mut user = ui::UserSettings::default();
    user.video.dynamic_resolution = true;
    user.video.render_scale_percent = 100;
    let mut settings = RuntimeSettings::default();
    settings.replace_user_settings(user);
    world.insert_resource(settings);
    world.insert_resource(playing_world());
    world.insert_resource(DisplayRefresh(DisplayTiming {
        refresh: FrameRate::from_hz(60),
        vrr: VrrStatus::Unknown,
    }));
    world.insert_resource(PresentModeRuntime::from_startup(false, false, false, false));
    world.insert_resource(FramePacingRuntime::new(false));
    world.init_resource::<FramePacing>();
    world.init_resource::<ScreenFocus>();
    world.init_resource::<Time<Real>>();
    world.init_resource::<Messages<WindowOccluded>>();
    world.init_resource::<LiveRenderScale>();
    world.init_resource::<ResolutionDriver>();
    world.spawn((
        Window {
            focused: true,
            ..Window::default()
        },
        PrimaryWindow,
    ));
    world.spawn(FlyCamera::default());
    drive(&mut world);
    world
}

fn drive(world: &mut World) -> Option<u8> {
    world.run_system_once(update_frame_pacing).unwrap();
    world.run_system_once(drive_dynamic_resolution).unwrap();
    world.resource::<LiveRenderScale>().0
}

/// Lowers the level with a GPU-bound load and returns the new percentage.
fn lower(world: &mut World) -> u8 {
    let mut driver = world.resource_mut::<ResolutionDriver>();
    let limits = driver.limits.expect("a driven session has limits");
    let slow = limits.budget * 3 / 2;
    let evidence = FrameEvidence {
        interval: slow,
        cpu: Duration::ZERO,
        gpu: Some(slow),
    };
    for step in 1..=4 {
        driver.percent =
            driver
                .policy
                .update(DynamicResolution::EVALUATION * step, limits, Some(evidence));
    }
    let percent = driver.percent;
    assert!(percent < 100);
    let mut time = world.resource_mut::<Time<Real>>();
    time.update_with_duration(Duration::ZERO);
    time.update_with_duration(Duration::from_secs(2));
    percent
}

fn held(inputs: ResolutionInputs) -> bool {
    inputs.held()
}

fn edit_video(world: &mut World, edit: impl FnOnce(&mut ui::VideoSettings)) {
    let mut settings = world.resource_mut::<RuntimeSettings>();
    let mut user = settings.user_settings_update().1.clone();
    edit(&mut user.video);
    settings.replace_user_settings(user);
}

fn window(world: &mut World) -> Entity {
    world
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .single(world)
        .unwrap()
}

fn camera(world: &mut World) -> Entity {
    world
        .query_filtered::<Entity, With<FlyCamera>>()
        .single(world)
        .unwrap()
}

/// Every excluded session must render at exactly the saved percentage.
#[test]
fn excluded_sessions_use_the_saved_value() {
    type Exclude = fn(&mut World);
    let cases: [(&str, Exclude); 7] = [
        ("off", |world| {
            edit_video(world, |video| video.dynamic_resolution = false)
        }),
        ("no world", |world| {
            world.resource_mut::<PlayerRuntime>().begin_session(2)
        }),
        ("enhanced", |world| {
            let camera = camera(world);
            world
                .entity_mut(camera)
                .insert(EnhancedRendering::default());
        }),
        ("shader pack", |world| {
            let camera = camera(world);
            world.entity_mut(camera).insert(ShaderPackRendering);
        }),
        ("override", |world| {
            world.insert_resource(RenderScaleOverride(Some(0.6)))
        }),
        ("hidden or acceptance run", |world| {
            world.insert_resource(FramePacingRuntime::new(true))
        }),
        ("fixed-clock recording", |world| {
            world
                .resource_mut::<FramePacingRuntime>()
                .set_suspended(true)
        }),
    ];
    for (name, exclude) in cases {
        let mut world = fixture();
        let lowered = lower(&mut world);
        assert_eq!(drive(&mut world), Some(lowered), "{name}");
        assert_eq!(effective_percent(&world), Some(lowered), "{name}");
        exclude(&mut world);
        assert_eq!(drive(&mut world), None, "{name}");
        let expected = if name == "override" { 60 } else { 100 };
        assert_eq!(effective_percent(&world), Some(expected), "{name}");
    }
}

/// Background pacing changes the frame budget, which must not count as a new target.
#[test]
fn loading_menus_and_background_windows_hold_the_level() {
    type Change = fn(&mut World);
    let cases: [(&str, Change); 4] = [
        ("loading", |world| {
            world.insert_resource(crate::runtime::world::ClientWorld::default())
        }),
        ("menu", |world| {
            world.resource_mut::<ScreenFocus>().menu_visible = true
        }),
        ("unfocused", |world| {
            let window = window(world);
            world.get_mut::<Window>(window).unwrap().focused = false;
        }),
        ("occluded", |world| {
            let window = window(world);
            world.write_message(WindowOccluded {
                window,
                occluded: true,
            });
        }),
    ];
    for (name, change) in cases {
        let mut world = fixture();
        let lowered = lower(&mut world);
        assert_eq!(drive(&mut world), Some(lowered), "{name}");
        assert!(!world.run_system_once(held).unwrap(), "{name}");
        change(&mut world);
        assert_eq!(drive(&mut world), Some(lowered), "{name}");
        assert!(world.run_system_once(held).unwrap(), "{name}");
        if name == "unfocused" {
            assert_eq!(
                world.resource::<FramePacing>().rate,
                Some(UNFOCUSED_FRAME_RATE)
            );
        }
    }
}

/// The slider is the ceiling, so moving it applies at once even behind the pause menu.
#[test]
fn a_new_ceiling_applies_while_a_menu_is_open() {
    let mut world = fixture();
    lower(&mut world);
    world.resource_mut::<ScreenFocus>().menu_visible = true;
    edit_video(&mut world, |video| video.render_scale_percent = 90);
    assert_eq!(drive(&mut world), Some(90));
}

#[test]
fn without_a_frame_rate_target_the_ceiling_is_used() {
    let mut world = fixture();
    world.insert_resource(ResolutionDriver::default());
    world.insert_resource(DisplayRefresh(DisplayTiming::default()));
    assert_eq!(drive(&mut world), Some(100));
    assert!(world.resource::<ResolutionDriver>().limits.is_none());
}

/// Elapsed time starts at the first update rather than at startup.
#[test]
fn the_evidence_window_is_measured_back_from_the_last_update() {
    let ms = Duration::from_millis;
    let last = Instant::now() + Duration::from_secs(60);
    assert_eq!(window_start(last, ms(5_000), ms(0)), Some(last - ms(500)));
    assert_eq!(
        window_start(last, ms(5_000), ms(4_900)),
        Some(last - ms(100))
    );
    assert_eq!(window_start(last, ms(5_000), ms(5_100)), Some(last));
}

/// Each world finds its own level, so the ended one's must not start the next.
#[test]
fn a_session_end_forgets_the_level() {
    let mut world = fixture();
    lower(&mut world);
    world
        .init_session_resource::<LiveRenderScale>()
        .init_session_resource::<ResolutionDriver>();
    drop(session_scope::end_session(&mut world));
    assert_eq!(world.resource::<LiveRenderScale>().0, None);
    assert!(world.resource::<ResolutionDriver>().limits.is_none());
}

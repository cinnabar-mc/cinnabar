use super::*;
use crate::environment;
use bevy::{prelude::*, time::Real};
use client_presentation::environment::WeatherState;
use client_world::CommittedControlEvent;
use protocol::{DaylightCycleUpdateEvent, SetTimeEvent, WorldEnvironmentBootstrap};
use render_scene::{AtmosphereFrame, WorldLighting};

/// Runs the real atmosphere publisher without rendering or a network session.
fn atmosphere_app(cycle: bool) -> App {
    let mut clock = WorldClock::default();
    let mut weather = WeatherState::default();
    client_presentation::environment::replace_session(
        &mut clock,
        &mut weather,
        WorldEnvironmentBootstrap {
            initial_time: 6_000,
            day_cycle_lock_time: 6_000,
            daylight_cycle_enabled: cycle,
            weather_cycle_enabled: true,
            rain_level: 0.0,
            lightning_level: 0.0,
        },
        0.0,
    );
    let mut app = App::new();
    app.insert_resource(clock)
        .insert_resource(weather)
        .init_resource::<VisualTimeOverride>()
        .init_resource::<environment::CameraMediumState>()
        .init_resource::<client_presentation::environment::EnvironmentContext>()
        .init_resource::<client_presentation::environment::EnvironmentProfileRoute>()
        .init_resource::<client_presentation::environment::weather::LightningFlashState>()
        .init_resource::<client_presentation::environment::weather::WeatherTickFrame>()
        .init_resource::<render_scene::AtmosphereTextureAssets>()
        .init_resource::<AtmosphereFrame>()
        .init_resource::<render_scene::AtmosphereViewInputs>()
        .init_resource::<WorldLighting>()
        .init_resource::<client_presentation::camera::VisionEffects>()
        .init_resource::<client_state::RuntimeSettings>()
        .init_resource::<Time<Real>>()
        .insert_resource(client_shell::ui_resources::UiRuntimeResource(
            client_ui::ui_runtime::UiRuntime::new(1),
        ))
        .insert_resource(client_state::PlayerRuntime(player_state::PlayerState::new(
            1,
        )))
        .add_systems(Update, environment::update_atmosphere_frame);
    app
}

/// Reads both published rendering inputs after one scheduled update.
fn output(app: &mut App) -> (AtmosphereFrame, WorldLighting) {
    app.update();
    (
        *app.world().resource::<AtmosphereFrame>(),
        *app.world().resource::<WorldLighting>(),
    )
}

#[test]
fn ordinary_world_publisher_preserves_native_nighttime_ambient_floor() {
    // Vanilla's ordinary renderer sets the lightmap's ambient flag, which
    // applies both ambient stages.
    let mut app = atmosphere_app(false);
    app.world_mut().resource_mut::<VisualTimeOverride>().0 = Some(18_000);
    let (_, lighting) = output(&mut app);
    assert!(lighting.0.ambient_adjustment);
    assert_eq!(lighting.0.brightness, 0.5);
    assert!((lighting.0.sky_darken - 0.2).abs() < 0.000_002);
    // Sky/block zero under the canopy: (.96*0+.03), gamma50%, then
    // the second .96*C+.03 stage. This is not a texture brightening factor.
    let floor = lighting.0.build()[0];
    for channel in &floor[..3] {
        assert!((channel - 0.099_459_45).abs() < 0.000_002, "{floor:?}");
    }
    app.world_mut().resource_mut::<VisualTimeOverride>().0 = Some(6_000);
    let (_, day) = output(&mut app);
    assert!(day.0.ambient_adjustment);
    assert!(day.0.build()[15 << 4][0] > 0.98);
}

#[test]
fn fixed_time_outranks_mod_output() {
    let server = *atmosphere_app(true).world().resource::<WorldClock>();
    let clock_at = |ticks| VisualTimeOverride(Some(ticks)).rendering_clock(server);
    let fixed = FixedTime(Some(13_013));
    let visual = VisualTimeOverride(Some(18_000));
    assert_eq!(rendered_clock(server, None, None, None), server);
    assert_eq!(
        rendered_clock(server, Some(&FixedTime(None)), Some(&visual), None),
        clock_at(18_000)
    );
    assert_eq!(
        rendered_clock(server, Some(&fixed), Some(&visual), None),
        clock_at(13_013)
    );

    // The atmosphere publisher draws the pinned time while a mod keeps writing its own.
    let mut app = atmosphere_app(true);
    app.world_mut().resource_mut::<VisualTimeOverride>().0 = Some(18_000);
    let modded = output(&mut app);
    app.insert_resource(fixed);
    let pinned = output(&mut app);
    assert_ne!(pinned.0.sun_direction(), modded.0.sun_direction());
    assert_eq!(
        pinned.0.day_fraction(),
        AtmosphereFrame::from_bedrock_time(
            client_presentation::environment::visual_world_time(clock_at(13_013), 0.0),
            0.0,
            0.0
        )
        .day_fraction()
    );
    assert_eq!(*app.world().resource::<WorldClock>(), server);
}

#[test]
fn override_replaces_atmosphere_and_light_and_clearing_restores_server() {
    for cycle in [true, false] {
        let mut app = atmosphere_app(cycle);
        let baseline = output(&mut app);
        let server = *app.world().resource::<WorldClock>();
        app.world_mut().resource_mut::<VisualTimeOverride>().0 = Some(18_000);
        let fixed = output(&mut app);
        assert_ne!(fixed.0.sun_direction(), baseline.0.sun_direction());
        assert_ne!(fixed.0.sky_zenith(), baseline.0.sky_zenith());
        assert_ne!(fixed.0.fog_color(), baseline.0.fog_color());
        assert_eq!(
            fixed.0.cloud_texture_offset(),
            baseline.0.cloud_texture_offset()
        );
        assert_ne!(fixed.1.0.sky_darken, baseline.1.0.sky_darken);
        assert_eq!(
            fixed.1.0.sky_darken,
            render_model::lightmap_sky_darken(fixed.0.celestial_angle(), 0.0, 0.0)
        );
        assert_eq!(*app.world().resource::<WorldClock>(), server);
        app.world_mut()
            .resource_mut::<Time<Real>>()
            .advance_by(std::time::Duration::from_secs(10));
        let advancing_clouds = output(&mut app);
        assert_eq!(advancing_clouds.0.with_cloud_renderer_ticks(0.0), fixed.0);
        assert_eq!(advancing_clouds.1, fixed.1);
        assert_ne!(
            advancing_clouds.0.cloud_texture_offset(),
            fixed.0.cloud_texture_offset()
        );

        app.world_mut().resource_mut::<VisualTimeOverride>().0 = None;
        let advancing_server = output(&mut app);
        assert_eq!(
            advancing_server.0.day_fraction(),
            render_scene::AtmosphereFrame::from_bedrock_time(
                client_presentation::environment::visual_world_time(server, 10.0),
                0.0,
                0.0
            )
            .day_fraction()
        );
        app.world_mut().resource_mut::<VisualTimeOverride>().0 = Some(18_000);
        assert_eq!(output(&mut app), advancing_clouds);
        let mut clock = *app.world().resource::<WorldClock>();
        let mut weather = *app.world().resource::<WeatherState>();
        client_presentation::environment::apply_environment_control(
            CommittedControlEvent::SetTime {
                sequence: 1,
                update: SetTimeEvent { time: 1_000 },
            },
            &mut clock,
            &mut weather,
            10.0,
        );
        client_presentation::environment::apply_environment_control(
            CommittedControlEvent::DaylightCycle {
                sequence: 2,
                update: DaylightCycleUpdateEvent { enabled: false },
            },
            &mut clock,
            &mut weather,
            12.0,
        );
        app.insert_resource(clock).insert_resource(weather);
        assert_eq!(output(&mut app), advancing_clouds);
        app.world_mut().resource_mut::<VisualTimeOverride>().0 = None;
        let restored = output(&mut app);
        let expected = render_scene::AtmosphereFrame::from_bedrock_time(
            client_presentation::environment::visual_world_time(clock, 12.0),
            0.0,
            0.0,
        )
        .with_cloud_fade_distance(0.0)
        .with_liquid_render_distance(0.0);
        assert_eq!(restored.0.with_cloud_renderer_ticks(0.0), expected);
        assert_eq!(
            restored.1.0.sky_darken,
            render_model::lightmap_sky_darken(expected.celestial_angle(), 0.0, 0.0)
        );
        assert_eq!(*app.world().resource::<WorldClock>(), clock);
    }
}

/// Local rain/thunder change render inputs while authoritative weather keeps advancing.
#[test]
fn weather_override_restores_current_server_presentation_without_mutation() {
    let mut app = atmosphere_app(true);
    let mut control = atmosphere_app(true);
    output(&mut control);
    app.init_resource::<environment::VisualWeatherOverride>();
    let server = *app.world().resource::<WeatherState>();
    for levels in [[0., 0.], [1., 0.], [1., 1.]] {
        app.world_mut()
            .resource_mut::<environment::VisualWeatherOverride>()
            .0 = Some(levels);
        let (frame, _) = output(&mut app);
        assert_eq!(frame.rain_level(), levels[0]);
        assert_eq!(frame.thunder_level(), levels[1]);
        assert_eq!(*app.world().resource::<WeatherState>(), server);
    }
    // Simulate a newly arrived server target while the local clear preset is active.
    let wet = server.with_visual_weather([1., 1.]);
    app.insert_resource(wet);
    control.insert_resource(wet);
    app.world_mut()
        .resource_mut::<environment::VisualWeatherOverride>()
        .0 = Some([0., 0.]);
    for _ in 0..3 {
        for app in [&mut app, &mut control] {
            app.world_mut()
                .resource_mut::<Time<Real>>()
                .advance_by(simulation_clock::TICK_DURATION);
        }
        let (frame, _) = output(&mut app);
        assert_eq!(frame.rain_level(), 0.);
        assert_eq!(frame.thunder_level(), 0.);
        output(&mut control);
    }
    app.world_mut()
        .resource_mut::<environment::VisualWeatherOverride>()
        .0 = None;
    let expected = output(&mut control);
    assert!(expected.0.rain_level() > 0. && expected.0.rain_level() < 1.);
    assert!(expected.0.thunder_level() > 0. && expected.0.thunder_level() < 1.);
    assert_eq!(output(&mut app), expected);
    assert_eq!(*app.world().resource::<WeatherState>(), wet);
}

fn fogged(app: &mut App, medium: meshing::CameraMedium) -> AtmosphereFrame {
    app.world_mut()
        .resource_mut::<environment::CameraMediumState>()
        .0 = medium;
    output(app).0
}

fn suppress(air: bool, water: bool, lava: bool) -> environment::VisualFogSuppression {
    environment::VisualFogSuppression { air, water, lava }
}

/// A suppressed medium loses its distance fog without changing the medium or the weather.
#[test]
fn fog_suppression_removes_only_the_fog_of_the_chosen_mediums() {
    use meshing::CameraMedium::{Air, Lava, Water};
    let mut app = atmosphere_app(true);
    app.init_resource::<environment::VisualFogSuppression>();
    let native = [Air, Water, Lava].map(|medium| fogged(&mut app, medium));
    assert!(native.iter().all(|frame| frame.fog_end() < 1.0e4));
    for (suppressed, hidden) in [
        (suppress(true, false, false), [true, false, false]),
        (suppress(false, true, false), [false, true, false]),
        (suppress(false, false, true), [false, false, true]),
        (suppress(true, true, true), [true, true, true]),
        (suppress(false, false, false), [false, false, false]),
    ] {
        *app.world_mut()
            .resource_mut::<environment::VisualFogSuppression>() = suppressed;
        for (index, medium) in [Air, Water, Lava].into_iter().enumerate() {
            let frame = fogged(&mut app, medium);
            assert_eq!(frame.camera_medium(), medium);
            assert_eq!(frame.rain_level(), native[index].rain_level());
            if hidden[index] {
                assert!(frame.fog_start() >= 1.0e5, "{medium:?} still fogged");
            } else {
                assert_eq!(frame.fog_start(), native[index].fog_start());
                assert_eq!(frame.fog_end(), native[index].fog_end());
            }
        }
    }
}

/// Mods that never ask leave fog alone, even without the resource.
#[test]
fn fog_stays_native_without_any_suppression() {
    let mut app = atmosphere_app(true);
    let frame = fogged(&mut app, meshing::CameraMedium::Water);
    assert_eq!(frame.fog_end(), 60.0);
}

/// A potion of blindness still closes the view in while the fog is suppressed.
#[test]
fn fog_suppression_does_not_undo_blindness() {
    let mut app = atmosphere_app(true);
    app.insert_resource(suppress(true, true, true));
    app.world_mut()
        .resource_mut::<client_presentation::camera::VisionEffects>()
        .blindness = 1.0;
    let frame = fogged(&mut app, meshing::CameraMedium::Air);
    assert!(frame.fog_end() < 10.0, "{}", frame.fog_end());
}

/// Partial blindness and darkness keep exactly the view distance the native fog gives them,
/// and the view clears again once both effects end.
#[test]
fn fog_suppression_keeps_partial_vision_effect_restrictions() {
    use client_presentation::camera::VisionEffects;
    use meshing::CameraMedium::Water;
    let mut app = atmosphere_app(true);
    app.init_resource::<environment::VisualFogSuppression>();
    for (blindness, darkness) in [(0.5, 0.0), (0.0, 1.0), (0.25, 0.5)] {
        let set_effects = |app: &mut App, blindness: f32, darkness: f32| {
            let mut vision = app.world_mut().resource_mut::<VisionEffects>();
            vision.blindness = blindness;
            vision.darkness = darkness;
        };
        set_effects(&mut app, blindness, darkness);
        *app.world_mut()
            .resource_mut::<environment::VisualFogSuppression>() = suppress(false, false, false);
        let native = fogged(&mut app, Water);
        *app.world_mut()
            .resource_mut::<environment::VisualFogSuppression>() = suppress(true, true, true);
        let hidden = fogged(&mut app, Water);
        assert!(native.fog_end() < 60.0, "{blindness} {darkness}");
        assert_eq!(
            hidden.fog_start(),
            native.fog_start(),
            "{blindness} {darkness}"
        );
        assert_eq!(hidden.fog_end(), native.fog_end(), "{blindness} {darkness}");
        set_effects(&mut app, 0.0, 0.0);
        assert!(fogged(&mut app, Water).fog_start() >= 1.0e5);
    }
}

/// Whether each extracted atmosphere output counted as changed after one update.
#[derive(Resource, Default)]
struct OutputsChanged(Vec<[bool; 5]>);

#[test]
fn unchanged_inputs_leave_extracted_outputs_unchanged() {
    let mut app = atmosphere_app(false);
    app.insert_resource(render_scene::CloudVisibility(false))
        .insert_resource(render_scene::CloudDistanceChunks(16))
        .insert_resource(render_scene::SkyboxSettings {
            visible: false,
            native_vertical_offset: false,
        })
        .init_resource::<OutputsChanged>()
        .add_systems(
            Update,
            (|clouds: Res<render_scene::CloudVisibility>,
              distance: Res<render_scene::CloudDistanceChunks>,
              skybox: Res<render_scene::SkyboxSettings>,
              view: Res<render_scene::AtmosphereViewInputs>,
              lighting: Res<WorldLighting>,
              mut seen: ResMut<OutputsChanged>| {
                seen.0.push([
                    clouds.is_changed(),
                    distance.is_changed(),
                    skybox.is_changed(),
                    view.is_changed(),
                    lighting.is_changed(),
                ]);
            })
            .after(environment::update_atmosphere_frame),
        );
    for _ in 0..3 {
        app.update();
    }
    assert_eq!(
        app.world().resource::<OutputsChanged>().0,
        vec![[true; 5], [false; 5], [false; 5]],
        "outputs count as changed only when first inserted and written"
    );
}

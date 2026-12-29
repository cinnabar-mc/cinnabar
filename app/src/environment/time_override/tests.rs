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
    app.init_resource::<environment::ModEnvironment>();
    let server = *app.world().resource::<WeatherState>();
    for levels in [[0., 0.], [1., 0.], [1., 1.]] {
        app.world_mut()
            .resource_mut::<environment::ModEnvironment>()
            .weather = Some(levels);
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
        .resource_mut::<environment::ModEnvironment>()
        .weather = Some([0., 0.]);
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
        .resource_mut::<environment::ModEnvironment>()
        .weather = None;
    let expected = output(&mut control);
    assert!(expected.0.rain_level() > 0. && expected.0.rain_level() < 1.);
    assert!(expected.0.thunder_level() > 0. && expected.0.thunder_level() < 1.);
    assert_eq!(output(&mut app), expected);
    assert_eq!(*app.world().resource::<WeatherState>(), wet);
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

/// Publishes one frame with the camera in `medium`.
fn fogged(app: &mut App, medium: meshing::CameraMedium) -> AtmosphereFrame {
    app.world_mut()
        .resource_mut::<environment::CameraMediumState>()
        .0 = medium;
    output(app).0
}

#[test]
fn air_fog_and_sky_switches_apply_live_without_bypassing_blindness() {
    use client_presentation::camera::VisionEffects;
    use launcher::menu::settings_options::SettingId;
    use meshing::CameraMedium::Air;
    let mut app = atmosphere_app(true);
    let mut menu = client_shell::menu::MenuRuntime::new(false, 2, "Test".into());
    menu.set_named_option(SettingId::FogStart, 2);
    menu.set_named_option(SettingId::Stars, 0);
    menu.set_named_option(SettingId::SunMoon, 0);
    app.insert_resource(menu);
    let frame = fogged(&mut app, Air);
    assert_eq!(frame.fog_start(), 0.4 * frame.fog_end());
    assert!(!frame.stars_enabled() && !frame.sun_and_moon_enabled());
    app.world_mut().resource_mut::<VisionEffects>().blindness = 1.0;
    let blind = fogged(&mut app, Air);
    assert_eq!((blind.fog_start(), blind.fog_end()), (0.0, 5.0));
    app.world_mut().resource_mut::<VisionEffects>().blindness = 0.0;
    let mut menu = app
        .world_mut()
        .resource_mut::<client_shell::menu::MenuRuntime>();
    menu.set_named_option(SettingId::RenderFog, 0);
    menu.set_named_option(SettingId::Stars, 1);
    menu.set_named_option(SettingId::SunMoon, 1);
    let clear = fogged(&mut app, Air);
    assert!(clear.fog_start() >= 1.0e6);
    assert!(clear.stars_enabled() && clear.sun_and_moon_enabled());
}

/// The player's switch hides all server fog. Turning it back on respects per-medium requests.
#[test]
fn fog_suppression_skips_only_the_chosen_mediums_of_the_active_fog() {
    use client_shell::menu::MenuRuntime;
    use launcher::menu::settings_options::SettingId;
    use meshing::CameraMedium::{Air, Lava, PowderSnow, Water};
    use mod_render::FogSuppression;
    let fog = |identifier: &str, ends: [f32; 4]| assets::FogProfile {
        identifier: identifier.into(),
        distances: [
            assets::FogMedium::Air,
            assets::FogMedium::Water,
            assets::FogMedium::Lava,
            assets::FogMedium::PowderSnow,
        ]
        .into_iter()
        .zip(ends)
        .map(|(medium, end)| assets::FogDistance {
            medium,
            mode: assets::FogDistanceMode::Fixed,
            start_bits: 1.0_f32.to_bits(),
            end_bits: end.to_bits(),
            rgb8: 0x0033_6699,
            transition: None,
        })
        .collect(),
    };
    let server_ends = [30.0, 20.0, 4.0, 3.0];
    let atmosphere = assets::RuntimeAtmosphereAssets::decode(
        &assets::carriers::startup::test_carriers::synthetic_atmosphere_blob(),
    )
    .unwrap()
    .with_resource_pack_overrides(
        &[],
        &[assets::BiomeVisualProfile {
            biome_identifier: "test:biome".into(),
            fog_identifier: "test:biome_fog".into(),
            atmosphere_identifier: "test:atmosphere".into(),
            lighting_identifier: "test:lighting".into(),
            sky_rgb8: None,
        }],
        &[
            fog("test:biome_fog", [200.0; 4]),
            fog("test:server_fog", server_ends),
        ],
    )
    .unwrap();
    let mut app = atmosphere_app(true);
    app.insert_resource(render_scene::AtmosphereTextureAssets::new(
        std::sync::Arc::new(atmosphere),
        [7; 32],
    ))
    .insert_resource(client_presentation::environment::EnvironmentContext {
        camera_biome_identifier: Some("test:biome".into()),
        render_distance_blocks: Some(256.0),
        server_fog: [std::sync::Arc::<str>::from("test:server_fog")].into(),
        ..Default::default()
    })
    .insert_resource(MenuRuntime::new(false, 2, "Test".into()))
    .init_resource::<environment::ModEnvironment>()
    .init_resource::<environment::ClientPartEnvironment>();
    let none = FogSuppression::default();
    let air = FogSuppression { air: true, ..none };
    let lava = FogSuppression { lava: true, ..none };
    let powder_snow = FogSuppression {
        powder_snow: true,
        ..none
    };
    let water = FogSuppression {
        water: true,
        ..none
    };
    for (render_fog, mods, part, skipped) in [
        (true, none, none, [false; 4]),
        (false, none, none, [true; 4]),
        (true, air, none, [true, false, false, false]),
        (true, none, water, [false, true, false, false]),
        (true, lava, powder_snow, [false, false, true, true]),
        (true, none, none, [false; 4]),
    ] {
        app.world_mut()
            .resource_mut::<MenuRuntime>()
            .set_named_option(SettingId::RenderFog, i32::from(render_fog));
        app.world_mut()
            .resource_mut::<environment::ModEnvironment>()
            .fog = mods;
        app.world_mut()
            .resource_mut::<environment::ClientPartEnvironment>()
            .fog = part;
        for (index, medium) in [Air, Water, Lava, PowderSnow].into_iter().enumerate() {
            let frame = fogged(&mut app, medium);
            assert_eq!(frame.camera_medium(), medium);
            if skipped[index] {
                assert!(frame.fog_start() >= 1.0e6, "{medium:?} is still fogged");
            } else {
                assert_eq!(frame.fog_end(), server_ends[index], "{medium:?}");
            }
        }
    }
}

/// Blindness and darkness keep exactly the view distance the native fog gives them, and the view
/// clears again once both end.
#[test]
fn fog_suppression_keeps_vision_effect_restrictions() {
    use client_presentation::camera::VisionEffects;
    use meshing::CameraMedium::Water;
    let mut app = atmosphere_app(true);
    let mut disabled = atmosphere_app(true);
    let mut menu = client_shell::menu::MenuRuntime::new(false, 2, "Test".into());
    menu.set_named_option(launcher::menu::settings_options::SettingId::RenderFog, 0);
    disabled.insert_resource(menu);
    let mut modded = atmosphere_app(true);
    modded.insert_resource(environment::ModEnvironment {
        fog: mod_render::FogSuppression {
            water: true,
            ..Default::default()
        },
        ..Default::default()
    });
    for (blindness, darkness) in [(1.0, 0.0), (0.5, 0.0), (0.0, 1.0), (0.25, 0.5)] {
        for app in [&mut app, &mut modded, &mut disabled] {
            let mut vision = app.world_mut().resource_mut::<VisionEffects>();
            vision.blindness = blindness;
            vision.darkness = darkness;
        }
        let native = fogged(&mut app, Water);
        assert!(native.fog_end() < 60.0, "{blindness} {darkness}");
        assert_eq!(fogged(&mut modded, Water), native, "{blindness} {darkness}");
        assert_eq!(fogged(&mut disabled, Water).fog_end(), native.fog_end());
    }
    let mut vision = modded.world_mut().resource_mut::<VisionEffects>();
    vision.blindness = 0.0;
    vision.darkness = 0.0;
    assert!(fogged(&mut modded, Water).fog_start() >= 1.0e6);
}

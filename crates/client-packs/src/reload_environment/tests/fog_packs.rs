//! Exercise fog selection from admitted archives through the final atmosphere frame.

use super::*;
use client_presentation::environment::{
    EnvironmentContext, WeatherState, WorldClock, atmosphere::derive_profiled_atmosphere_frame,
};
use meshing::CameraMedium;
use render_scene::{AtmosphereFrame, AtmosphereTextureAssets};

const CLEAR: &[u8] = br##"{"format_version":"1.16.100","minecraft:fog_settings":{
    "description":{"identifier":"minecraft:fog_default"},
    "distance":{"air":{"fog_start":1,"fog_end":1,"fog_color":"#ffffff","render_distance_type":"render"}}
}}"##;
const RED: &[u8] = br##"{"format_version":"1.16.100","minecraft:fog_settings":{
    "description":{"identifier":"test:red"},
    "distance":{"air":{"fog_start":-2,"fog_end":24,"fog_color":"#ff0000","render_distance_type":"fixed"}}
}}"##;
const WATER: &[u8] = br##"{"format_version":"1.16.100","minecraft:fog_settings":{
    "description":{"identifier":"test:water"},
    "distance":{"water":{"fog_start":1,"fog_end":7,"fog_color":"#00ff00","render_distance_type":"fixed"}}
}}"##;

/// Two biomes supply only water, leaving air and rain to the default layer.
fn base() -> AtmosphereTextureAssets {
    let biomes = ["minecraft:desert", "minecraft:plains"].map(|name| BiomeVisualProfile {
        biome_identifier: name.into(),
        fog_identifier: "test:water".into(),
        atmosphere_identifier: "test:atmosphere".into(),
        lighting_identifier: "test:lighting".into(),
        sky_rgb8: Some(0x123456),
    });
    let default = fog_profile(&serde_json::json!({"minecraft:fog_settings":{
        "description":{"identifier":"minecraft:fog_default"},
        "distance":{
            "air":{"fog_start":0.5,"fog_end":1,"fog_color":"#112233","render_distance_type":"render"},
            "water":{"fog_start":0,"fog_end":60,"fog_color":"#44aff5","render_distance_type":"fixed"},
            "weather":{"fog_start":0.25,"fog_end":0.5,"fog_color":"#778899","render_distance_type":"render"}
        }
    }})).unwrap();
    let water = fog_profile(&parse_pack_json(WATER).unwrap()).unwrap();
    let runtime = atmosphere_base()
        .runtime()
        .unwrap()
        .with_resource_pack_overrides(&[], &biomes, &[default, water])
        .unwrap();
    AtmosphereTextureAssets::new(Arc::new(runtime), [2; 32])
}

/// Sample at noon so the daylight multiplier leaves the authored color intact.
fn frame(
    assets: &AtmosphereTextureAssets,
    biome: &str,
    medium: CameraMedium,
    distance: f32,
    rain: f32,
    server: &[&str],
) -> AtmosphereFrame {
    let runtime = assets.runtime().unwrap();
    let context = EnvironmentContext {
        camera_biome_identifier: Some(biome.into()),
        render_distance_blocks: Some(distance),
        server_fog: server.iter().map(|id| Arc::from(*id)).collect(),
        ..Default::default()
    };
    derive_profiled_atmosphere_frame(
        WorldClock::default().with_visual_time(6_000),
        WeatherState::default(),
        0.0,
        medium,
        &context,
        runtime.biome_profiles(),
        runtime.fog_profiles(),
        assets.identity(),
        None,
        rain,
    )
    .0
}

#[test]
fn first_fog_or_biome_pack_invalidates_an_empty_stack() {
    use pack_runtime::reload_diff::{Changes, Subscriber, compile};
    let empty = stack(&[]);
    let old = resource_pack::PackAdmission::Validated(empty.shared_stack());
    let mut inputs = Default::default();
    compile(
        Subscriber::Atmosphere,
        &empty.shared_stack(),
        &mut inputs,
        |view| prepare_atmosphere(view, &base()),
    );
    for path in [
        "fogs/default_fog_settings.json",
        "biomes/plains.client_biome.json",
        "biomes_client.json",
    ] {
        let next = view(&[(path, b"{}")]);
        assert!(
            Changes::between(next.stack(), Some((&old, &inputs))).atmosphere,
            "{path}"
        );
    }
}

#[test]
fn no_fog_override_wins_by_identifier_and_keeps_rain_and_water() {
    let base = base();
    let lower = String::from_utf8(RED.to_vec())
        .unwrap()
        .replace("test:red", "minecraft:fog_default");
    let packs = stack(&[
        &[("fogs/other.json", lower.as_bytes())],
        &[("fogs/default_fog_settings.json", CLEAR)],
    ]);
    let prepared = prepare_atmosphere(&packs, &base);
    for distance in [160.0, 256.0] {
        let sample =
            |medium, rain| frame(&prepared, "minecraft:plains", medium, distance, rain, &[]);
        let air = sample(CameraMedium::Air, 0.0);
        assert_eq!((air.fog_start(), air.fog_end()), (distance, distance));
        assert_eq!(sample(CameraMedium::Air, 1.0).fog_end(), distance * 0.5);
        assert_eq!(sample(CameraMedium::Water, 0.0).fog_end(), 7.0);
    }
    assert_eq!(
        prepare_atmosphere(&stack(&[]), &base).identity(),
        base.identity()
    );
}

#[test]
fn lower_layer_files_cannot_hide_a_higher_fog_override() {
    let names: Vec<_> = (0..resource_pack::MAX_WINNING_FILES)
        .map(|i| format!("fogs/{i}.json"))
        .collect();
    let lower: Vec<_> = names.iter().map(|name| (name.as_str(), RED)).collect();
    let packs = stack(&[&lower, &[("fogs/default_fog_settings.json", CLEAR)]]);
    let prepared = prepare_atmosphere(&packs, &base());
    let air = frame(
        &prepared,
        "minecraft:plains",
        CameraMedium::Air,
        160.0,
        0.0,
        &[],
    );
    assert_eq!(air.fog_start(), 160.0);
}

#[test]
fn client_biome_selects_lava_and_snow_colors_until_a_legacy_route_replaces_it() {
    let biome = br#"{"minecraft:client_biome":{
        "description":{"identifier":"minecraft:plains"},
        "components":{"minecraft:fog_appearance":{"fog_identifier":"test:immersed"}}
    }}"#;
    let fog = br##"{"minecraft:fog_settings":{
        "description":{"identifier":"test:immersed"},
        "distance":{
            "lava":{"fog_start":0,"fog_end":4,"fog_color":"#800000ff","render_distance_type":"fixed"},
            "powder_snow":{"fog_start":-1,"fog_end":6,"fog_color":[255,0,255,128],"render_distance_type":"fixed"}
        }
    }}"##;
    let files = [
        ("biomes/plains.client_biome.json", biome.as_slice()),
        ("fogs/immersed.json", fog),
        ("fogs/red.json", RED),
    ];
    let base = base();
    let sample = |assets, medium| frame(assets, "minecraft:plains", medium, 160.0, 0.0, &[]);
    let modern = prepare_atmosphere(&view(&files), &base);
    let lava = sample(&modern, CameraMedium::Lava);
    assert_eq!(lava.fog_color(), [0.0, 0.0, 1.0]);
    assert_eq!(lava.fog_end(), 4.0);
    let snow = sample(&modern, CameraMedium::PowderSnow);
    assert_eq!(snow.fog_color(), [1.0, 0.0, 1.0]);
    assert_eq!((snow.fog_start(), snow.fog_end()), (-1.0, 6.0));
    assert_eq!(sample(&modern, CameraMedium::Air).fog_end(), 160.0);

    let route = br#"{"biomes":{"plains":{"fog_identifier":"test:red"}}}"#;
    let legacy = prepare_atmosphere(&stack(&[&files, &[("biomes_client.json", route)]]), &base);
    assert_ne!(modern.identity(), legacy.identity());
    assert_eq!(sample(&legacy, CameraMedium::Air).fog_end(), 24.0);
}

#[test]
fn legacy_default_fills_missing_media_without_replacing_named_or_server_fog() {
    let base = base();
    let routes = br#"{"biomes":{"default":{"fog_identifier":"test:red"}}}"#;
    let prepared = prepare_atmosphere(
        &view(&[("biomes_client.json", routes), ("fogs/custom.json", RED)]),
        &base,
    );
    let air = |server: &[&str]| {
        frame(
            &prepared,
            "minecraft:desert",
            CameraMedium::Air,
            160.0,
            0.0,
            server,
        )
    };
    let red = air(&[]);
    assert_eq!((red.fog_start(), red.fog_end()), (-2.0, 24.0));
    assert_eq!(red.fog_color(), [1.0, 0.0, 0.0]);
    assert_eq!(red.sky_horizon(), red.fog_color());
    assert_eq!(air(&["minecraft:fog_default"]).fog_start(), 80.0);
    let water = frame(
        &prepared,
        "minecraft:desert",
        CameraMedium::Water,
        160.0,
        0.0,
        &[],
    );
    assert_eq!(water.fog_color(), [0.0, 1.0, 0.0]);
    assert_eq!(water.fog_end(), 7.0);
}

#[test]
fn direct_fields_replace_the_table_default_but_keep_the_biome_air_range() {
    let lower = br#"{"biomes":{
        "default":{"fog_identifier":"test:red"},
        "plains":{"fog_identifier":"test:red"}
    }}"#;
    let upper = br##"{"biomes":{
        "default":{"fog_color":"#0000ff"},
        "plains":{"water_fog_color":[255,0,255],"water_fog_distance":18,"inherit_from_prior_fog":true}
    }}"##;
    let packs = stack(&[
        &[("biomes_client.json", lower), ("fogs/red.json", RED)],
        &[("biomes_client.json", upper)],
    ]);
    let prepared = prepare_atmosphere(&packs, &base());
    let sample =
        |biome, medium, server: &[&str]| frame(&prepared, biome, medium, 160.0, 0.0, server);
    let desert = sample("minecraft:desert", CameraMedium::Air, &[]);
    assert_eq!(desert.fog_color(), [0.0, 0.0, 1.0]);
    assert_eq!(
        (desert.fog_start(), desert.fog_end()),
        (0.92 * 160.0, 160.0)
    );
    let plains = sample("minecraft:plains", CameraMedium::Air, &[]);
    assert_eq!(plains.fog_color(), [1.0, 0.0, 0.0]);
    assert_eq!((plains.fog_start(), plains.fog_end()), (-2.0, 24.0));
    let water = sample("minecraft:plains", CameraMedium::Water, &[]);
    assert_eq!(water.fog_color(), [1.0, 0.0, 1.0]);
    assert_eq!((water.fog_start(), water.fog_end()), (0.0, 18.0));
    assert_eq!(
        sample("minecraft:desert", CameraMedium::Water, &[]).fog_end(),
        7.0
    );
    assert_eq!(
        sample("minecraft:desert", CameraMedium::Air, &["test:red"]).fog_end(),
        24.0
    );
}

#[test]
fn direct_biome_colors_keep_only_base_air_and_water_before_later_inheritance() {
    let mixed = br##"{"minecraft:fog_settings":{
        "description":{"identifier":"test:mixed"},
        "distance":{
            "air":{"fog_start":3,"fog_end":32,"fog_color":"#ffffff","render_distance_type":"fixed"},
            "water":{"fog_start":2,"fog_end":9,"fog_color":"#ffffff","render_distance_type":"fixed"},
            "weather":{"fog_start":1,"fog_end":12,"fog_color":"#ffffff","render_distance_type":"fixed"}
        }
    }}"##;
    let lower = br#"{"biomes":{
        "default":{"fog_identifier":"test:water"},
        "plains":{"fog_identifier":"test:mixed"},
        "desert":{"fog_identifier":"test:mixed"}
    }}"#;
    let inherit = br#"{"biomes":{
        "plains":{"fog_identifier":"test:water","inherit_from_prior_fog":true},
        "desert":{"fog_identifier":"test:red","inherit_from_prior_fog":true}
    }}"#;
    let colors = br##"{"biomes":{
        "plains":{"fog_color":"#0000ff"},
        "desert":{"water_fog_color":"#00ffff"}
    }}"##;
    let definitions = [
        ("biomes_client.json", lower.as_slice()),
        ("fogs/mixed.json", mixed),
        ("fogs/red.json", RED),
    ];
    let ids = [("biomes_client.json", inherit.as_slice())];
    let direct = [("biomes_client.json", colors.as_slice())];
    let base = base();
    for (layers, inherited) in [
        ([definitions.as_slice(), &ids, &direct], false),
        ([definitions.as_slice(), &direct, &ids], true),
    ] {
        let prepared = prepare_atmosphere(&stack(&layers), &base);
        let sample = |biome, medium, rain| frame(&prepared, biome, medium, 160.0, rain, &[]);
        let air = sample("minecraft:plains", CameraMedium::Air, 0.0);
        assert_eq!(air.fog_color(), [0.0, 0.0, 1.0]);
        assert_eq!((air.fog_start(), air.fog_end()), (3.0, 32.0));
        let rain = sample("minecraft:plains", CameraMedium::Air, 1.0);
        assert_eq!((rain.fog_start(), rain.fog_end()), (40.0, 80.0));
        let water = sample("minecraft:desert", CameraMedium::Water, 0.0);
        assert_eq!(water.fog_color(), [0.0, 1.0, 1.0]);
        assert_eq!((water.fog_start(), water.fog_end()), (1.0, 7.0));
        let plains = sample("minecraft:plains", CameraMedium::Water, 0.0);
        let desert = sample("minecraft:desert", CameraMedium::Air, 0.0);
        if inherited {
            assert_eq!((plains.fog_start(), plains.fog_end()), (1.0, 7.0));
            assert_eq!((desert.fog_start(), desert.fog_end()), (-2.0, 24.0));
        } else {
            assert_eq!((plains.fog_start(), plains.fog_end()), (2.0, 9.0));
            assert_eq!((desert.fog_start(), desert.fog_end()), (3.0, 32.0));
        }
    }
}

#[test]
fn direct_water_color_without_a_table_default_uses_the_legacy_range() {
    let colors = br##"{"biomes":{"plains":{"water_fog_color":"#0000ff"}}}"##;
    let prepared = prepare_atmosphere(&view(&[("biomes_client.json", colors)]), &base());
    let water = frame(
        &prepared,
        "minecraft:plains",
        CameraMedium::Water,
        160.0,
        0.0,
        &[],
    );
    assert_eq!(water.fog_color(), [0.0, 0.0, 1.0]);
    assert_eq!((water.fog_start(), water.fog_end()), (0.0, 15.0));
}

#[test]
fn legacy_water_color_and_distance_work_independently() {
    let colors = br##"{"biomes":{
        "default":{"water_fog_color":"#ff0000"},
        "plains":{"water_fog_color":"#0000ff"}
    }}"##;
    let distances = br#"{"biomes":{
        "plains":{"water_fog_distance":11},
        "desert":{"water_fog_distance":-4}
    }}"#;
    let base = base();
    let sample = |assets, biome| frame(assets, biome, CameraMedium::Water, 160.0, 0.0, &[]);
    let first = prepare_atmosphere(&view(&[("biomes_client.json", colors)]), &base);
    let blue = sample(&first, "minecraft:plains");
    assert_eq!(blue.fog_color(), [0.0, 0.0, 1.0]);
    assert_eq!(blue.fog_end(), 15.0);
    let packs = stack(&[
        &[("biomes_client.json", colors)],
        &[("biomes_client.json", distances)],
    ]);
    let second = prepare_atmosphere(&packs, &base);
    let plains = sample(&second, "minecraft:plains");
    assert_eq!(plains.fog_color(), blue.fog_color());
    assert_eq!(plains.fog_end(), 11.0);
    let desert = sample(&second, "minecraft:desert");
    assert_eq!(desert.fog_color(), [1.0, 0.0, 0.0]);
    assert_eq!(desert.fog_end(), 0.0);
}

#[test]
fn identical_direct_routes_share_the_last_registry_slot() {
    let base = base();
    let runtime = base.runtime().unwrap();
    let mut fogs = runtime.fog_profiles().to_vec();
    let water = runtime.fog_profile("test:water").unwrap();
    for i in fogs.len()..assets::MAX_ENVIRONMENT_PROFILES - 1 {
        let mut fog = water.clone();
        fog.identifier = format!("test:spare_{i}").into();
        fogs.push(fog);
    }
    fogs.sort_by(|a, b| a.identifier.cmp(&b.identifier));
    let full = runtime
        .with_resource_pack_overrides(&[], runtime.biome_profiles(), &fogs)
        .unwrap();
    let base = AtmosphereTextureAssets::new(Arc::new(full), [3; 32]);
    let routes = br##"{"biomes":{
        "desert":{"fog_color":"#ff0000"},
        "plains":{"fog_color":"#ff0000"}
    }}"##;
    let prepared = prepare_atmosphere(&view(&[("biomes_client.json", routes)]), &base);
    for biome in ["minecraft:desert", "minecraft:plains"] {
        let air = frame(&prepared, biome, CameraMedium::Air, 160.0, 0.0, &[]);
        assert_eq!(air.fog_color(), [1.0, 0.0, 0.0]);
    }
}

#[test]
fn biome_override_inherits_replaces_or_clears_prior_routes_independently() {
    let base = base();
    let lower = br#"{"biomes":{"plains":{"fog_identifier":"test:red"}}}"#;
    let upper = br#"{"biomes":{"minecraft:plains":{"fog_identifier":"test:water","inherit_from_prior_fog":true}}}"#;
    let replace = br#"{"biomes":{"minecraft:plains":{"fog_identifier":"test:water"}}}"#;
    let clear = br#"{"biomes":{"default":{"remove_all_prior_fog":true}}}"#;
    let missing = br#"{"biomes":{"plains":{"fog_identifier":"test:missing"}}}"#;
    let inherited_missing =
        br#"{"biomes":{"plains":{"fog_identifier":"test:missing","inherit_from_prior_fog":true}}}"#;
    for (routes, expected) in [
        (upper.as_slice(), 24.0),
        (replace, 256.0),
        (clear, 256.0),
        (missing, 256.0),
        (inherited_missing, 24.0),
    ] {
        let packs = stack(&[
            &[("biomes_client.json", lower)],
            &[("biomes_client.json", routes), ("fogs/red.json", RED)],
        ]);
        let prepared = prepare_atmosphere(&packs, &base);
        let sample = |biome, medium| frame(&prepared, biome, medium, 256.0, 0.0, &[]);
        assert_eq!(
            sample("minecraft:plains", CameraMedium::Air).fog_end(),
            expected
        );
        assert_eq!(
            sample("minecraft:desert", CameraMedium::Air).fog_end(),
            256.0
        );
        assert_eq!(
            prepared
                .runtime()
                .unwrap()
                .biome_profile("minecraft:plains")
                .unwrap()
                .sky_rgb8,
            Some(0x123456)
        );
        if routes == upper {
            assert_eq!(
                sample("minecraft:plains", CameraMedium::Water).fog_end(),
                7.0
            );
        }
    }
}

#[test]
fn server_fog_needs_no_camera_biome_or_dimension_profile() {
    let water = serde_json::json!({
        "format_version": "1.16.100",
        "minecraft:fog_settings": {
            "description": {"identifier": "test:submerged"},
            "distance": {"water": {
                "render_distance_type": "fixed", "fog_start": 0, "fog_end": 60, "fog_color": "#44AFF5",
                "transition_fog": {
                    "init_fog": {"render_distance_type": "fixed", "fog_start": 0, "fog_end": 0.01, "fog_color": "#000000"},
                    "min_percent": 0.25, "mid_seconds": 1, "mid_percent": 0.6, "max_seconds": 2
                }
            }}
        }
    }).to_string();
    let prepared = prepare_atmosphere(
        &view(&[("fogs/red.json", RED), ("fogs/blue.json", water.as_bytes())]),
        &atmosphere_base(),
    );
    let runtime = prepared.runtime().unwrap();
    for dimension in [0, 1, 2, 42] {
        let mut context = EnvironmentContext {
            dimension,
            render_distance_blocks: Some(160.0),
            camera_biome_identifier: Some("test:unmapped".into()),
            ..Default::default()
        };
        let sample = |context: &EnvironmentContext, medium, seconds| {
            derive_profiled_atmosphere_frame(
                WorldClock::default().with_visual_time(6_000),
                WeatherState::default(),
                0.0,
                medium,
                context,
                runtime.biome_profiles(),
                runtime.fog_profiles(),
                prepared.identity(),
                Some(seconds),
                0.0,
            )
            .0
        };
        let before = sample(&context, CameraMedium::Air, 0.0);
        let submerged = sample(&context, CameraMedium::Water, 1.0);
        context.server_fog = ["test:red", "test:submerged", "test:missing"]
            .map(Arc::from)
            .into();
        let red = sample(&context, CameraMedium::Air, 0.0);
        assert_eq!(
            (red.fog_start(), red.fog_end()),
            (-2.0, 24.0),
            "dimension {dimension}"
        );
        for (seconds, end) in [(0.0, 15.0075), (1.0, 36.004), (2.0, 60.0)] {
            let water = sample(&context, CameraMedium::Water, seconds);
            assert!((water.fog_end() - end).abs() < 1e-4);
        }
        context.server_fog = Arc::from([]);
        assert_eq!(sample(&context, CameraMedium::Air, 0.0), before);
        assert_eq!(sample(&context, CameraMedium::Water, 1.0), submerged);
    }
}

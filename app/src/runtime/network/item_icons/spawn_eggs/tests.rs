use std::{collections::HashMap, sync::Arc};

use serde_json::json;

use super::*;
use crate::runtime::network::item_icons::{BlockIcons, compile_session_icons, tests::stack};

/// The pinned atlas index of the shared egg mask.
fn mask_index() -> usize {
    spawn_egg_atlas().mask_index()
}

/// A flat RGBA8 PNG.
fn png(width: u32, height: u32, colour: [u8; 4]) -> Vec<u8> {
    pixels(width, height, &vec![colour; (width * height) as usize])
}

/// A PNG of exactly `pixels`, row-major.
fn pixels(width: u32, height: u32, pixels: &[[u8; 4]]) -> Vec<u8> {
    let image = image::RgbaImage::from_fn(width, height, |x, y| {
        image::Rgba(pixels[(y * width + x) as usize])
    });
    let mut bytes = std::io::Cursor::new(Vec::new());
    image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    bytes.into_inner()
}

/// One `minecraft:client_entity` document declaring `spawn_egg`.
fn entity(identifier: &str, spawn_egg: serde_json::Value) -> Vec<u8> {
    let description = match spawn_egg {
        serde_json::Value::Null => json!({ "identifier": identifier }),
        spawn_egg => json!({ "identifier": identifier, "spawn_egg": spawn_egg }),
    };
    serde_json::to_vec(&json!({
        "format_version": "1.10.0",
        "minecraft:client_entity": { "description": description }
    }))
    .unwrap()
}

/// A session item atlas whose `spawn_egg` array carries `entries` by index.
fn atlas(entries: &[(usize, &str)]) -> Vec<u8> {
    let mut textures = vec!["textures/items/unused".to_owned(); spawn_egg_atlas().len()];
    for (index, path) in entries {
        textures[*index] = (*path).to_owned();
    }
    serde_json::to_vec(&json!({
        "texture_data": { "spawn_egg": { "textures": textures } }
    }))
    .unwrap()
}

/// The registry pair a server sends for a custom actor's egg item.
fn registered(actor: &str) -> (Arc<str>, Arc<str>) {
    let identifier = format!("{actor}_spawn_egg");
    let key = identifier
        .rsplit_once(':')
        .map_or(identifier.clone(), |(_, key)| key.to_owned());
    (identifier.into(), key.into())
}

/// A 2x2 mask: full base, full overlay, half base, half overlay.
const MASK_PIXELS: [[u8; 4]; 4] = [
    [255, 0, 0, 255],
    [0, 255, 0, 255],
    [128, 0, 0, 255],
    [0, 128, 0, 128],
];

fn view() -> LayeredPackView {
    stack(&[&[
        (
            "textures/item_texture.json",
            atlas(&[
                (3, "textures/items/pack_three"),
                (24, "textures/items/pack_24"),
                (52, "textures/items/pack_52"),
                (57, "textures/items/pack_57"),
                (mask_index(), "textures/items/pack_mask"),
            ]),
        ),
        ("textures/items/pack_three.png", png(2, 2, [3, 0, 0, 255])),
        ("textures/items/pack_24.png", png(2, 2, [24, 0, 0, 255])),
        ("textures/items/pack_52.png", png(2, 2, [52, 0, 0, 255])),
        ("textures/items/pack_57.png", png(2, 2, [57, 0, 0, 255])),
        ("textures/items/pack_mask.png", pixels(2, 2, &MASK_PIXELS)),
        (
            "entity/horned_sheep.json",
            entity(
                "test:horned_sheep",
                json!({ "texture": "spawn_egg", "texture_index": 3 }),
            ),
        ),
        (
            "entity/jumbo_rabbit.json",
            entity(
                "test:jumbo_rabbit",
                json!({ "texture": "spawn_egg", "texture_index": 24 }),
            ),
        ),
        (
            "entity/mud_pig.json",
            entity(
                "test:mud_pig",
                json!({ "texture": "spawn_egg", "texture_index": 52 }),
            ),
        ),
        (
            "entity/wooly_cow.json",
            entity(
                "test:wooly_cow",
                json!({ "texture": "spawn_egg", "texture_index": 57 }),
            ),
        ),
        (
            "entity/cluck_shroom.json",
            entity(
                "test:cluck_shroom",
                json!({ "base_color": "#102030", "overlay_color": "#405060" }),
            ),
        ),
        (
            "entity/jolly_llama.json",
            entity(
                "test:jolly_llama",
                json!({ "base_color": "#102030", "overlay_color": "#405060" }),
            ),
        ),
        (
            "entity/moo_bloom.json",
            entity(
                "test:moo_bloom",
                json!({ "base_color": "#102030", "overlay_color": "#405060" }),
            ),
        ),
    ]])
}

fn icon(icons: &client_ui::ui_runtime::presentation::SessionIcons, identifier: &str) -> Vec<u8> {
    icon_at(icons, identifier, 0)
}

/// The icon published for `identifier` at `metadata`.
fn icon_at(
    icons: &client_ui::ui_runtime::presentation::SessionIcons,
    identifier: &str,
    metadata: u32,
) -> Vec<u8> {
    icons
        .icons
        .iter()
        .find(|icon| icon.identifier.as_ref() == identifier && icon.metadata == metadata)
        .unwrap_or_else(|| panic!("{identifier} icon at {metadata}"))
        .rgba8
        .to_vec()
}

fn registry() -> Vec<(Arc<str>, Arc<str>)> {
    [
        "test:horned_sheep",
        "test:jumbo_rabbit",
        "test:mud_pig",
        "test:wooly_cow",
        "test:cluck_shroom",
        "test:jolly_llama",
        "test:moo_bloom",
    ]
    .into_iter()
    .map(registered)
    .collect()
}

/// The atlas index routes keep their pack art, and colour eggs composite the pack mask.
#[test]
fn registered_actors_resolve_atlas_variants_and_colour_pairs() {
    let icons = compile_session_icons(&view(), &registry(), BlockIcons::default()).expect("icons");
    for (actor, expected) in [
        ("test:horned_sheep", 3u8),
        ("test:jumbo_rabbit", 24),
        ("test:mud_pig", 52),
        ("test:wooly_cow", 57),
    ] {
        assert_eq!(
            icon(&icons, &format!("{actor}_spawn_egg")),
            [expected, 0, 0, 255].repeat(4),
            "{actor}"
        );
    }
    let coloured = [
        [16, 32, 48, 255],
        [64, 80, 96, 255],
        [8, 16, 24, 255],
        [32, 40, 48, 128],
    ]
    .concat();
    for actor in ["test:cluck_shroom", "test:jolly_llama", "test:moo_bloom"] {
        assert_eq!(
            icon(&icons, &format!("{actor}_spawn_egg")),
            coloured,
            "{actor}"
        );
    }
}

/// A pack atlas outranks the pinned table per variant, and an unrelated alias never borrows it.
#[test]
fn pack_variants_win_and_omitted_variants_keep_the_pinned_table() {
    let table = spawn_egg_atlas();
    let mut atlases = HashMap::from([(
        "spawn_egg".to_owned(),
        vec!["textures/items/pack_zero".to_owned()],
    )]);
    assert_eq!(
        atlas_source(&atlases, table, "spawn_egg", 0),
        Some("textures/items/pack_zero")
    );
    assert_eq!(atlas_source(&atlases, table, "spawn_egg", 3), table.path(3));
    assert_eq!(atlas_source(&atlases, table, "custom_egg", 0), None);
    atlases
        .get_mut("spawn_egg")
        .unwrap()
        .first_mut()
        .unwrap()
        .clear();
    assert_eq!(atlas_source(&atlases, table, "spawn_egg", 0), table.path(0));
}

/// Red selects the base colour, green the overlay, blue is unused, and alpha comes through.
#[test]
fn mask_channels_colour_the_egg_with_round_half_up() {
    let mask = DecodedTexture {
        width: 4,
        height: 1,
        rgba8: vec![255, 0, 9, 255, 0, 255, 9, 200, 128, 0, 9, 255, 0, 0, 9, 7].into(),
    };
    let composed = compose(&mask, [16, 32, 48], [64, 80, 96]);
    assert_eq!(
        composed.rgba8.as_ref(),
        &[16, 32, 48, 255, 64, 80, 96, 200, 8, 16, 24, 255, 0, 0, 0, 7]
    );
    assert_eq!([composed.width, composed.height], [4, 1]);
}

/// Only registered, drawable declarations with a complete colour pair become icons.
#[test]
fn unregistered_unsupported_and_incomplete_actors_draw_nothing() {
    let view = stack(&[&[
        (
            "textures/item_texture.json",
            atlas(&[(3, "textures/items/pack_three")]),
        ),
        ("textures/items/pack_three.png", png(2, 2, [3, 0, 0, 255])),
        (
            "entity/registered.json",
            entity(
                "test:registered",
                json!({ "texture": "spawn_egg", "texture_index": 3 }),
            ),
        ),
        (
            "entity/unregistered.json",
            entity(
                "test:unregistered",
                json!({ "texture": "spawn_egg", "texture_index": 3 }),
            ),
        ),
        (
            "entity/too_new.json",
            serde_json::to_vec(&json!({
                "format_version": "1.10.0",
                "minecraft:client_entity": { "description": {
                    "identifier": "test:too_new",
                    "min_engine_version": "999.0.0",
                    "spawn_egg": { "texture": "spawn_egg", "texture_index": 3 }
                }}
            }))
            .unwrap(),
        ),
        (
            "entity/half_colour.json",
            entity("test:half_colour", json!({ "base_color": "#102030" })),
        ),
        (
            "entity/overlay_only.json",
            entity("test:overlay_only", json!({ "overlay_color": "#405060" })),
        ),
        (
            "entity/no_egg.json",
            entity("test:no_egg", serde_json::Value::Null),
        ),
    ]]);
    let registry = [
        "test:registered",
        "test:too_new",
        "test:half_colour",
        "test:overlay_only",
        "test:no_egg",
    ]
    .into_iter()
    .map(registered)
    .collect::<Vec<_>>();
    let icons = compile_session_icons(&view, &registry, BlockIcons::default()).expect("icons");
    assert_eq!(icons.icons.len(), 1);
    assert_eq!(
        icons.icons[0].identifier.as_ref(),
        "test:registered_spawn_egg"
    );
}

/// A higher pack replaces the actor definition, and an icon a key already resolved is kept.
#[test]
fn higher_layers_replace_definitions_and_existing_icons_win() {
    let lower = [
        (
            "entity/actor.json",
            entity(
                "test:actor",
                json!({ "texture": "spawn_egg", "texture_index": 3 }),
            ),
        ),
        ("textures/items/pack_low.png", png(2, 2, [3, 0, 0, 255])),
    ];
    let upper = [
        (
            "entity/actor.json",
            entity(
                "test:actor",
                json!({ "texture": "spawn_egg", "texture_index": 24 }),
            ),
        ),
        ("textures/items/pack_high.png", png(2, 2, [24, 0, 0, 255])),
    ];
    let atlas = atlas(&[
        (3, "textures/items/pack_low"),
        (24, "textures/items/pack_high"),
    ]);
    let view = stack(&[
        &[("textures/item_texture.json", atlas.clone())],
        &[
            ("textures/item_texture.json", atlas),
            ("entity/actor.json", lower[0].1.clone()),
            ("textures/items/pack_high.png", png(2, 2, [24, 0, 0, 255])),
        ],
        &[
            ("entity/actor.json", upper[0].1.clone()),
            ("textures/items/pack_high.png", upper[1].1.clone()),
        ],
    ]);
    let icons = compile_session_icons(&view, &[registered("test:actor")], BlockIcons::default())
        .expect("icons");
    assert_eq!(
        icon(&icons, "test:actor_spawn_egg"),
        [24, 0, 0, 255].repeat(4),
        "the highest layer names the variant"
    );

    // A resolving icon key outranks the actor declaration.
    let view = stack(&[&[
        (
            "textures/item_texture.json",
            serde_json::to_vec(&json!({
                "texture_data": {
                    "actor_spawn_egg": { "textures": "textures/items/key_art" },
                    "spawn_egg": { "textures": [
                        "textures/items/pack_low", "textures/items/unused", "textures/items/unused",
                        "textures/items/pack_low"
                    ] }
                }
            }))
            .unwrap(),
        ),
        ("textures/items/key_art.png", png(2, 2, [9, 0, 0, 255])),
        ("textures/items/pack_low.png", png(2, 2, [3, 0, 0, 255])),
        (
            "entity/actor.json",
            entity(
                "test:actor",
                json!({ "texture": "spawn_egg", "texture_index": 3 }),
            ),
        ),
    ]]);
    let icons = compile_session_icons(&view, &[registered("test:actor")], BlockIcons::default())
        .expect("icons");
    assert_eq!(
        icon(&icons, "test:actor_spawn_egg"),
        [9, 0, 0, 255].repeat(4)
    );
}

/// An ambiguous higher layer suppresses lower art; a later valid layer replaces it again.
#[test]
fn ambiguous_layers_suppress_lower_art_until_a_later_definition_replaces_them() {
    let versioned = |path: &'static str, index: u32| {
        (
            path,
            serde_json::to_vec(&json!({
                "format_version": "1.10.0",
                "minecraft:client_entity": { "description": {
                    "identifier": "test:actor",
                    "spawn_egg": { "texture": "spawn_egg", "texture_index": index }
                }}
            }))
            .unwrap(),
        )
    };
    let base = [
        (
            "textures/item_texture.json",
            atlas(&[
                (3, "textures/items/pack_three"),
                (24, "textures/items/pack_24"),
                (52, "textures/items/pack_52"),
            ]),
        ),
        ("textures/items/pack_three.png", png(2, 2, [3, 0, 0, 255])),
        ("textures/items/pack_24.png", png(2, 2, [24, 0, 0, 255])),
        ("textures/items/pack_52.png", png(2, 2, [52, 0, 0, 255])),
    ];
    let registry = [registered("test:actor")];
    let view = stack(&[
        &base,
        &[versioned("entity/lower.json", 3)],
        &[
            versioned("entity/a.json", 3),
            versioned("entity/b.json", 24),
        ],
        &[versioned("entity/top.json", 52)],
    ]);
    // A fresh compile without the top layer stops at the ambiguous layer.
    let ambiguous = stack(&[
        &base,
        &[versioned("entity/lower.json", 3)],
        &[
            versioned("entity/a.json", 3),
            versioned("entity/b.json", 24),
        ],
    ]);
    assert!(
        compile_session_icons(&ambiguous, &registry, BlockIcons::default()).is_none(),
        "equal versions with different art draw nothing"
    );
    let icons = compile_session_icons(&view, &registry, BlockIcons::default()).expect("icons");
    assert_eq!(
        icon(&icons, "test:actor_spawn_egg"),
        [52, 0, 0, 255].repeat(4),
        "a later layer replaces the ambiguous definition"
    );
}

/// Within one layer the highest supported engine version wins and a tie is ambiguous.
#[test]
fn engine_versions_select_one_definition_per_layer() {
    let versioned = |path: &'static str, version: serde_json::Value, index: u32| {
        (
            path,
            serde_json::to_vec(&json!({
                "format_version": "1.10.0",
                "minecraft:client_entity": { "description": {
                    "identifier": "test:actor",
                    "min_engine_version": version,
                    "spawn_egg": { "texture": "spawn_egg", "texture_index": index }
                }}
            }))
            .unwrap(),
        )
    };
    let base = [
        (
            "textures/item_texture.json",
            atlas(&[
                (3, "textures/items/pack_three"),
                (24, "textures/items/pack_24"),
            ]),
        ),
        ("textures/items/pack_three.png", png(2, 2, [3, 0, 0, 255])),
        ("textures/items/pack_24.png", png(2, 2, [24, 0, 0, 255])),
    ];
    for (low, high) in [
        (json!("1.8.0"), json!("1.10.0")),
        (json!([1, 8, 0]), json!([1, 10, 0])),
        (json!("1.8"), json!([1, 10, 0])),
    ] {
        let mut files = base.to_vec();
        files.push(versioned("entity/a_low.json", low, 3));
        files.push(versioned("entity/b_high.json", high.clone(), 24));
        files.push(versioned("entity/c_new.json", json!([999, 0, 0]), 3));
        let icons = compile_session_icons(
            &stack(&[&files]),
            &[registered("test:actor")],
            BlockIcons::default(),
        )
        .expect("icons");
        assert_eq!(
            icon(&icons, "test:actor_spawn_egg"),
            [24, 0, 0, 255].repeat(4),
            "{high}"
        );
    }

    let mut files = base.to_vec();
    files.push(versioned("entity/a.json", json!("1.10.0"), 3));
    files.push(versioned("entity/b.json", json!("1.10.0"), 24));
    assert!(
        compile_session_icons(
            &stack(&[&files]),
            &[registered("test:actor")],
            BlockIcons::default(),
        )
        .is_none(),
        "equal versions with different art draw nothing"
    );
}

/// A pack's art for a reviewed actor reaches the generic egg auxiliaries that draw it.
#[test]
fn reviewed_actor_art_reaches_the_generic_spawn_egg_auxiliary() {
    let view = stack(&[&[
        (
            "textures/item_texture.json",
            serde_json::to_vec(&json!({
                "texture_data": { "custom_egg": { "textures": "textures/items/custom_egg" } }
            }))
            .unwrap(),
        ),
        ("textures/items/custom_egg.png", png(2, 2, [7, 0, 0, 255])),
        (
            "entity/villager.json",
            entity(
                "minecraft:villager_v2",
                json!({ "texture": "custom_egg", "texture_index": 0 }),
            ),
        ),
    ]]);
    let registry = [(
        Arc::<str>::from("minecraft:spawn_egg"),
        Arc::<str>::from("spawn_egg"),
    )];
    let icons = compile_session_icons(&view, &registry, BlockIcons::default()).expect("icons");
    assert_eq!(
        icon_at(&icons, "minecraft:spawn_egg", 15),
        [7, 0, 0, 255].repeat(4),
        "legacy auxiliary 15 draws minecraft:villager_v2"
    );
    assert_eq!(
        icon_at(&icons, "minecraft:spawn_egg", 115),
        [7, 0, 0, 255].repeat(4),
        "current auxiliary 115 draws minecraft:villager_v2"
    );
    assert_eq!(
        icons
            .icons
            .iter()
            .filter(|icon| icon.identifier.as_ref() == "minecraft:spawn_egg")
            .count(),
        2,
        "both reviewed villager selectors are drawn"
    );
}

/// An icon key that supplies the generic egg's variant zero covers every auxiliary.
#[test]
fn explicit_generic_icons_cover_the_villager_auxiliaries() {
    let view = stack(&[&[
        (
            "textures/item_texture.json",
            serde_json::to_vec(&json!({
                "texture_data": {
                    "custom_egg": { "textures": "textures/items/custom_egg" },
                    "generic_egg": { "textures": "textures/items/generic_egg" }
                }
            }))
            .unwrap(),
        ),
        ("textures/items/custom_egg.png", png(2, 2, [7, 0, 0, 255])),
        ("textures/items/generic_egg.png", png(2, 2, [9, 0, 0, 255])),
        (
            "entity/villager.json",
            entity("minecraft:villager_v2", json!({ "texture": "custom_egg" })),
        ),
    ]]);
    let registry = [
        ("minecraft:spawn_egg", "generic_egg"),
        ("minecraft:villager_spawn_egg", "villager_spawn_egg"),
    ]
    .map(|(identifier, key)| (Arc::<str>::from(identifier), Arc::<str>::from(key)));
    let icons = compile_session_icons(&view, &registry, BlockIcons::default()).expect("icons");
    assert_eq!(
        icon(&icons, "minecraft:spawn_egg"),
        [9, 0, 0, 255].repeat(4)
    );
    assert_eq!(
        icon(&icons, "minecraft:villager_spawn_egg"),
        [7, 0, 0, 255].repeat(4),
        "the named egg still draws its actor's art"
    );
    for auxiliary in [15, 115] {
        assert!(
            !icons.icons.iter().any(|icon| {
                icon.identifier.as_ref() == "minecraft:spawn_egg" && icon.metadata == auxiliary
            }),
            "auxiliary {auxiliary} falls back to the explicit icon"
        );
    }
}

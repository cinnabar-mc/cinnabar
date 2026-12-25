use std::{io::Write, sync::Arc};

use resource_pack::LayeredPackView;

use super::{BlockIcons, compile_session_icons, custom_block_items};
use client_ui::ui_runtime::presentation::SessionIcon;

fn png(width: u32, height: u32) -> Vec<u8> {
    let image = image::RgbaImage::from_fn(width, height, |_, y| image::Rgba([y as u8, 0, 0, 255]));
    let mut bytes = std::io::Cursor::new(Vec::new());
    image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    bytes.into_inner()
}

pub(super) fn view() -> LayeredPackView {
    let catalog = r#"{"texture_data": {"test:gem": {"textures": "textures/items/gem"},
        "test:strip": {"textures": ["textures/items/strip"]},
        "test:huge": {"textures": "textures/items/huge"}}}"#;
    view_with(vec![
        ("textures/item_texture.json", catalog.as_bytes().to_vec()),
        ("textures/items/gem.png", png(16, 16)),
        ("textures/items/strip.png", png(16, 48)),
        ("textures/items/huge.png", png(128, 96)),
    ])
}

/// A one-pack stack holding `files` beside its manifest.
pub(super) fn view_with(files: Vec<(&str, Vec<u8>)>) -> LayeredPackView {
    let id = "00000000-0000-0000-0000-000000000002";
    let manifest = format!(
        r#"{{"format_version":2,"header":{{"uuid":"{id}","version":[1,0,0]}},"modules":[{{"type":"resources"}}]}}"#
    );
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (path, bytes) in std::iter::once(("manifest.json", manifest.into_bytes())).chain(files) {
        writer
            .start_file(path, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(&bytes).unwrap();
    }
    let archive = protocol::ResourcePackArchive::unencrypted(
        id.parse().unwrap(),
        "1.0.0".into(),
        String::new(),
        writer.finish().unwrap().into_inner(),
    );
    LayeredPackView::new(resource_pack::validate_handoff(
        protocol::ResourcePackHandoff::from_archives(vec![archive]),
    ))
}

// Keys resolve through item_texture.json; strips keep frame one and HD icons keep their pixels.
#[test]
fn icon_keys_resolve_to_bounded_sprites() {
    let key = |identifier: &str, key: &str| (Arc::<str>::from(identifier), Arc::<str>::from(key));
    let icons = compile_session_icons(
        &view(),
        &[
            key("lifeboat:gem", "test:gem"),
            key("lifeboat:strip", "test:strip"),
            key("lifeboat:huge", "test:huge"),
            key("lifeboat:missing", "test:absent"),
        ],
        BlockIcons::default(),
    )
    .expect("icons");
    let sizes = icons
        .icons
        .iter()
        .map(|icon| (icon.identifier.as_ref(), icon.width, icon.height))
        .collect::<Vec<_>>();
    assert_eq!(
        sizes,
        [
            ("lifeboat:gem", 16, 16),
            ("lifeboat:huge", 128, 96),
            ("lifeboat:strip", 16, 16)
        ]
    );
    let strip = icons
        .icons
        .iter()
        .find(|icon| icon.identifier.as_ref() == "lifeboat:strip")
        .unwrap();
    assert_eq!(strip.rgba8[(15 * 16) * 4], 15, "first frame rows only");
    let hd = icons
        .icons
        .iter()
        .find(|icon| icon.identifier.as_ref() == "lifeboat:huge")
        .unwrap();
    assert_eq!(hd.rgba8[(95 * 128 + 127) * 4], 95);
}

#[test]
fn hd_icon_variants_respect_the_remaining_retained_pixel_budget() {
    let paths = std::collections::HashMap::from([(
        "hd".to_owned(),
        vec!["textures/items/huge".to_owned(); 3],
    )]);
    let bytes = 128 * 96 * 4;
    let textures = super::resolve_key(&view(), &paths, "hd", 3, bytes * 2, true).unwrap();
    assert_eq!(textures.len(), 2);
    assert_eq!(
        textures
            .iter()
            .map(|(metadata, texture)| (*metadata, texture.width, texture.height))
            .collect::<Vec<_>>(),
        [(0, 128, 96), (1, 128, 96)]
    );
}

#[test]
fn browser_startup_item_alias_inherits_base_sprite_without_pack_raster() {
    let entities = assets::RuntimeEntityAssets::from_compiled(
        assets::carriers::startup::test_carriers::synthetic_entity_assets(147),
    )
    .unwrap();
    let sprite = assets::IconSprite {
        width: 16,
        height: 16,
        rgba8: Arc::from([12, 34, 56, 255].repeat(16 * 16)),
    };
    let encoded = assets::encode_icon_catalog_with_gui_cube_sheets(
        entities.source_manifest_sha256(),
        std::slice::from_ref(&sprite),
        &[],
        &[],
        &[],
        &[assets::icon::IconSource {
            path: "textures/items/canvas_base.png".into(),
            sprite: 0,
        }],
        &[],
    )
    .unwrap();
    let icons = assets::RuntimeIconCatalog::decode(&encoded).unwrap();
    super::install_vanilla_item_assets(&entities, &icons);

    let icons = compile_session_icons(
        &stack(&[&[(
            "textures/item_texture.json",
            br#"{"texture_data":{"alias":{"textures":"textures/items/canvas_base"}}}"#.to_vec(),
        )]]),
        &[(Arc::from("fixture:canvas_alias"), Arc::from("alias"))],
        BlockIcons::default(),
    )
    .expect("base sprite must satisfy a server alias without a bundled raster");
    assert!(super::vanilla_item_paths_installed());
    let inherited = icons
        .icons
        .iter()
        .find(|icon| icon.identifier.as_ref() == "fixture:canvas_alias")
        .expect("server alias artwork");
    assert_eq!((inherited.width, inherited.height), (16, 16));
    assert_eq!(inherited.rgba8.as_ref(), sprite.rgba8.as_ref());
}

// A pack's grey leather art draws in the default leather colour everywhere an icon's pixels are
// read, and keeps its untinted source for a dye to mask; other items keep their pixels.
#[test]
fn pack_leather_icons_are_tinted_and_keep_an_untinted_source() {
    let grey = image::RgbaImage::from_pixel(1, 1, image::Rgba([237, 237, 237, 255]));
    let mut grey_png = std::io::Cursor::new(Vec::new());
    grey.write_to(&mut grey_png, image::ImageFormat::Png)
        .unwrap();
    let grey_png = grey_png.into_inner();
    let view = view_with(vec![
        (
            "textures/item_texture.json",
            br#"{"texture_data":{"leather_helmet":{"textures":"textures/items/leather_helmet"},"iron_helmet":{"textures":"textures/items/iron_helmet"}}}"#.to_vec(),
        ),
        ("textures/items/leather_helmet.png", grey_png.clone()),
        ("textures/items/iron_helmet.png", grey_png),
    ]);
    let key = |identifier: &str| {
        (
            Arc::<str>::from(identifier),
            Arc::<str>::from(&identifier[10..]),
        )
    };
    let icons = compile_session_icons(
        &view,
        &[
            key("minecraft:leather_helmet"),
            key("minecraft:iron_helmet"),
        ],
        BlockIcons::default(),
    )
    .expect("icons");
    let pixels = |identifier: &str| {
        icons
            .icons
            .iter()
            .find(|icon| icon.identifier.as_ref() == identifier)
            .unwrap_or_else(|| panic!("{identifier} icon"))
            .rgba8
            .to_vec()
    };
    let tint = assets::DEFAULT_LEATHER_RGB;
    let expected = assets::color_mask_texel(
        [237, 237, 237, 255],
        [(tint >> 16) as u8, (tint >> 8) as u8, tint as u8],
    );
    assert_ne!(expected, [237, 237, 237, 255]);
    assert_eq!(pixels("minecraft:leather_helmet"), expected);
    assert_eq!(
        pixels(&client_ui::ui_runtime::presentation::dye_source_identifier(
            "minecraft:leather_helmet"
        )),
        [237, 237, 237, 255],
        "the dye source keeps the pack's pixels"
    );
    assert_eq!(pixels("minecraft:iron_helmet"), [237, 237, 237, 255]);
}

pub(super) fn stack(packs: &[&[(&str, Vec<u8>)]]) -> LayeredPackView {
    let archives = packs
        .iter()
        .enumerate()
        .rev()
        .map(|(index, files)| {
            let id = format!("00000000-0000-0000-0000-{index:012}");
            let manifest = format!(
                r#"{{"format_version":2,"header":{{"uuid":"{id}","version":[1,0,0]}},"modules":[{{"type":"resources"}}]}}"#
            );
            let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
            for (path, bytes) in std::iter::once(("manifest.json", manifest.into_bytes()))
                .chain(files.iter().map(|(path, bytes)| (*path, bytes.clone())))
            {
                writer
                    .start_file(path, zip::write::SimpleFileOptions::default())
                    .unwrap();
                writer.write_all(&bytes).unwrap();
            }
            protocol::ResourcePackArchive::unencrypted(
                id.parse().unwrap(),
                "1.0.0".into(),
                String::new(),
                writer.finish().unwrap().into_inner(),
            )
        })
        .collect();
    LayeredPackView::new(resource_pack::validate_handoff(
        protocol::ResourcePackHandoff::from_archives(archives),
    ))
}

// Keys merge across every pack, fall back to textures/items, and misses say why.
#[test]
fn custom_item_icons_merge_across_packs_and_explain_misses() {
    let key = |identifier: &str, key: &str| (Arc::<str>::from(identifier), Arc::<str>::from(key));
    let base_catalog = br#"{"texture_data":{"a_key":{"textures":"textures/items/a"}}}"#.to_vec();
    let top_catalog = br#"{"texture_data":{"b_key":{"textures":"textures/items/b"},"dead_key":{"textures":"textures/items/none"}}}"#.to_vec();
    let view = stack(&[
        &[
            ("textures/item_texture.json", base_catalog),
            ("textures/items/a.png", png(16, 16)),
        ],
        &[
            ("textures/item_texture.json", top_catalog),
            ("textures/items/b.png", png(16, 16)),
            ("textures/items/loose.png", png(16, 16)),
        ],
    ]);
    let icons = compile_session_icons(
        &view,
        &[
            key("t:a", "a_key"),
            key("t:b", "b_key"),
            key("t:loose", "loose"),
            key("t:dead", "dead_key"),
            key("t:absent", "missing_key"),
        ],
        BlockIcons::default(),
    )
    .expect("icons");
    let mut resolved: Vec<_> = icons
        .icons
        .iter()
        .map(|i| i.identifier.to_string())
        .collect();
    resolved.sort();
    assert_eq!(resolved, ["t:a", "t:b", "t:loose"]);
    assert!(icons.misses["t:dead"].contains("no readable image"));
    assert!(icons.misses["t:absent"].contains("not in the merged item_texture.json"));
}

// A catalog path that already names its image resolves, as on the retail client.
#[test]
fn catalog_paths_with_an_image_extension_resolve() {
    let catalog = br#"{"texture_data":{"zeqa.training":{"textures":"textures/items/zeqa/hub/main/training.png"},"upper":{"textures":"textures/items/upper.PNG"}}}"#.to_vec();
    let view = stack(&[&[
        ("textures/item_texture.json", catalog),
        ("textures/items/zeqa/hub/main/training.png", png(16, 16)),
        ("textures/items/upper.PNG", png(16, 16)),
    ]]);
    let key = |identifier: &str, key: &str| (Arc::<str>::from(identifier), Arc::<str>::from(key));
    let icons = compile_session_icons(
        &view,
        &[
            key("zeqa:item.training", "zeqa.training"),
            key("t:upper", "upper"),
        ],
        BlockIcons::default(),
    )
    .expect("icons");
    assert!(icons.misses.is_empty(), "{:?}", icons.misses);
    assert_eq!(icons.icons.len(), 2);
}

// A catalog path naming a file stored without an extension resolves its bytes,
// as the Simply Bags guide book does on the retail client.
#[test]
fn catalog_paths_naming_extensionless_files_resolve() {
    let catalog =
        br#"{"texture_data":{"simply_bag_guide_book":{"textures":"textures/simply/bag/items/guide_book"}}}"#
            .to_vec();
    let view = stack(&[&[
        ("textures/item_texture.json", catalog),
        ("textures/simply/bag/items/guide_book", png(16, 16)),
    ]]);
    let icons = compile_session_icons(
        &view,
        &[(
            Arc::from("simply_bag:guide_book"),
            Arc::from("simply_bag_guide_book"),
        )],
        BlockIcons::default(),
    )
    .expect("icons");
    assert!(icons.misses.is_empty(), "{:?}", icons.misses);
    assert_eq!(icons.icons.len(), 1);
    assert_eq!(icons.icons[0].identifier.as_ref(), "simply_bag:guide_book");
    assert_eq!([icons.icons[0].width, icons.icons[0].height], [16, 16]);
}

// A custom block item draws as its block even when a short-name guess would resolve.
#[test]
fn block_items_beat_short_name_guesses() {
    let key = |identifier: &str, key: &str| (Arc::<str>::from(identifier), Arc::<str>::from(key));
    let block = SessionIcon {
        identifier: "t:crate".into(),
        metadata: 0,
        width: 32,
        height: 32,
        rgba8: vec![7; 32 * 32 * 4].into(),
    };
    let blocks = BlockIcons {
        icons: vec![block],
        misses: vec![("t:broken".into(), "no drawable visual".into())],
        ..Default::default()
    };
    let icons = compile_session_icons(
        &view(),
        &[
            key("t:crate", "test:gem"),
            key("t:broken", "test:gem"),
            key("t:gem", "test:gem"),
        ],
        blocks,
    )
    .expect("icons");
    let crate_icon = icons
        .icons
        .iter()
        .find(|icon| icon.identifier.as_ref() == "t:crate")
        .expect("block icon");
    assert_eq!((crate_icon.width, crate_icon.rgba8[0]), (32, 7));
    assert_eq!(icons.icons.len(), 2, "t:broken keeps no sprite");
    assert!(icons.misses["t:broken"].contains("no drawable visual"));
}

#[test]
fn custom_block_sheet_material_flags_survive_session_icon_compilation() {
    use assets::{
        BlockFlags, BlockOverlay, BlockVisual, ContributorRole, Material, TextureArray, TextureMip,
        TextureRef, VisualKind, VisualSupport,
    };
    for flags in [
        assets::MATERIAL_FLAG_ALPHA_CUTOUT,
        assets::MATERIAL_FLAG_ALPHA_BLEND,
    ] {
        let overlay = BlockOverlay {
            visuals: vec![BlockVisual {
                native_material: assets::native_material::NativeMaterialFacts::Unresolved,
                faces: [1; 6],
                flags: BlockFlags::CUBE_GEOMETRY,
                kind: VisualKind::Cube,
                support: VisualSupport::Exact,
                contributor_role: ContributorRole::Primary,
                model_template: assets::NO_MODEL_TEMPLATE,
                animation: assets::NO_ANIMATION,
                variant: 0,
                destroy: assets::compiled::block_destroy::BlockDestroyFacts::Unresolved,
            }],
            materials: vec![
                Material::unvaried(),
                Material {
                    texture: TextureRef::new(1, 0).unwrap(),
                    flags,
                    ..Material::unvaried()
                },
            ],
            textures: vec![TextureArray {
                layers: 1,
                mips: [16, 8, 4, 2, 1]
                    .into_iter()
                    .map(|size| TextureMip {
                        size,
                        rgba8: vec![127; (size * size * 4) as usize].into(),
                    })
                    .collect(),
            }],
            ..Default::default()
        };
        let blocks = protocol::CustomBlocks {
            blocks: vec![protocol::CustomBlock {
                mining: Default::default(),
                state_physics_complete: false,
                state_physics: Default::default(),
                state_mining: Default::default(),
                player_interact: false,
                sound: None,
                name: Arc::from("test:custom_cube"),
                tags: Default::default(),
                tags_complete: true,
                state_count: 1,
                collides: true,
                collision_boxes: None,
                selection: Default::default(),
                friction: None,
                visual: Default::default(),
            }]
            .into(),
            vanilla_blocks: Default::default(),
            skipped: 0,
        };
        let items = [(Arc::from("test:custom_cube"), Arc::from("test:custom_cube"))];
        let compiled = super::custom_block_icons(&overlay, &blocks, false, &items, None);
        assert_eq!(compiled.block_sheets.len(), 1);
        let icons = compile_session_icons(&view(), &[], compiled).unwrap();
        assert_eq!(
            icons.block_material_flags.get("test:custom_cube"),
            Some(&flags)
        );
        assert_eq!(icons.block_sheets.len(), 1);
    }
}

// A registry item named after a custom block is that block's item; others are not.
#[test]
fn registry_items_named_after_custom_blocks_are_block_items() {
    let mut items = protocol::GameData::default().items;
    items.identifiers = ["t:crate", "t:sword"].map(Arc::<str>::from).into();
    let blocks = protocol::CustomBlocks {
        blocks: vec![protocol::CustomBlock {
            mining: Default::default(),
            state_physics_complete: false,
            state_physics: Default::default(),
            state_mining: Default::default(),
            player_interact: false,
            sound: None,
            name: "t:crate".into(),
            tags: Default::default(),
            tags_complete: true,
            state_count: 1,
            collides: true,
            collision_boxes: None,
            selection: Default::default(),
            friction: None,
            visual: Default::default(),
        }]
        .into(),
        vanilla_blocks: Default::default(),
        skipped: 0,
    };
    let pairs = custom_block_items(&items, &blocks);
    assert_eq!(pairs.len(), 1);
    assert_eq!(
        (pairs[0].0.as_ref(), pairs[0].1.as_ref()),
        ("t:crate", "t:crate")
    );
}

/// An item sharing its block's name draws its declared icon flat, and keeps the block when that
/// icon names an image no pack ships.
#[test]
fn a_declared_icon_without_an_image_keeps_the_block_rendering() {
    let compiled = |icon: &str| {
        let view = view_with(vec![
            (
                "textures/terrain_texture.json",
                br#"{"texture_data": {"crate": {"textures": "textures/blocks/crate"}}}"#.to_vec(),
            ),
            (
                "textures/item_texture.json",
                br#"{"texture_data": {"flat": {"textures": "textures/items/flat"},
                    "unshipped": {"textures": "textures/ui/unshipped"}}}"#
                    .to_vec(),
            ),
            ("textures/blocks/crate.png", png(16, 16)),
            ("textures/items/flat.png", png(8, 8)),
        ]);
        let mut game_data = protocol::GameData::default();
        game_data.custom_blocks.blocks = vec![protocol::CustomBlock {
            mining: Default::default(),
            state_physics_complete: false,
            state_physics: Default::default(),
            state_mining: Default::default(),
            player_interact: false,
            sound: None,
            name: "t:crate".into(),
            tags: Default::default(),
            tags_complete: true,
            state_count: 1,
            collides: true,
            collision_boxes: None,
            selection: Default::default(),
            friction: None,
            visual: Arc::new(protocol::CustomBlockVisuals {
                base: protocol::CustomVisualComponents {
                    geometry: Some("minecraft:geometry.full_block".into()),
                    materials: Some(
                        [protocol::CustomMaterialInstance::with_authored_defaults(
                            "*", "crate",
                        )]
                        .into(),
                    ),
                    ..Default::default()
                },
                ..Default::default()
            }),
        }]
        .into();
        let facts = protocol::ItemComponents {
            icon: Some(icon.into()),
            ..Default::default()
        };
        game_data.items.identifiers = [Arc::from("t:crate")].into();
        game_data.items.icon_keys = [("t:crate".into(), icon.into())].into();
        game_data.items.components = [("t:crate".into(), facts)].into();
        let inputs =
            pack_runtime::prepare_session_packs(Default::default(), &game_data, u64::MAX).inputs;
        let icons = super::super::resource_packs::prepare_validated_application(
            view.shared_stack(),
            inputs,
        )
        .item_icons
        .expect("session icons");
        let sprites = icons
            .icons
            .iter()
            .filter(|icon| icon.identifier.as_ref() == "t:crate")
            .map(|icon| icon.width)
            .collect::<Vec<_>>();
        (sprites, icons.block_sheets.len())
    };
    assert_eq!(compiled("flat"), (vec![8], 0), "the declared sprite alone");
    assert_eq!(
        compiled("unshipped"),
        (vec![32], 1),
        "the block thumbnail and held sheet"
    );
}

// Real cached packs (`CINNABAR_PACKCACHE_DIR`): every item_texture.json key a pack declares
// resolves to a bounded icon through the same path a `minecraft:icon` component takes.
#[test]
fn packcache_item_icon_keys_resolve_when_requested() {
    let Some(dir) = std::env::var_os("CINNABAR_PACKCACHE_DIR") else {
        eprintln!(
            "skipping packcache_item_icon_keys_resolve_when_requested: fixture unavailable; requires CINNABAR_PACKCACHE_DIR containing offline cached packs"
        );
        return;
    };
    let (mut declared, mut resolved) = (0usize, 0usize);
    for entry in std::fs::read_dir(dir).expect("packcache dir").flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "zip") {
            continue;
        }
        let Some(view) = super::super::local_pack::local_pack_view_at(&path) else {
            continue;
        };
        let keys =
            pack_runtime::pack_textures::texture_key_paths(&view, "textures/item_texture.json")
                .into_keys()
                .map(|key| {
                    (
                        Arc::<str>::from(format!("pack:{key}")),
                        Arc::<str>::from(key),
                    )
                })
                .collect::<Vec<_>>();
        for chunk in keys.chunks(256) {
            declared += chunk.len();
            resolved += compile_session_icons(&view, chunk, BlockIcons::default())
                .map_or(0, |icons| icons.icons.len());
        }
    }
    eprintln!("{resolved} of {declared} cached-pack item icon keys resolved");
    assert!(resolved * 10 >= declared * 8, "{resolved} of {declared}");
}

// Every server item keeps its icon: a pack with more icons than the old 512 cap loses none.
#[test]
fn icon_count_is_bounded_by_the_item_registry_not_a_fixed_cap() {
    let key = |identifier: String| (Arc::<str>::from(identifier), Arc::<str>::from("test:gem"));
    let keys: Vec<_> = (0..600)
        .map(|index| key(format!("cosmetic:item_{index}")))
        .collect();
    let icons = compile_session_icons(&view(), &keys, BlockIcons::default()).expect("icons");
    assert_eq!(icons.icons.len(), 600);
}

#[test]
fn array_variants_keep_metadata_and_pack_item_declarations_override_registry_keys() {
    let view = stack(&[&[
        ("textures/item_texture.json", br#"{"texture_data":{"custom":{"textures":["textures/items/zero","textures/items/missing","textures/items/two"]}}}"#.to_vec()),
        ("items/example.json", br#"{"minecraft:item":{"description":{"identifier":"test:variant"},"components":{"minecraft:icon":{"textures":{"default":"custom"}}}}}"#.to_vec()),
        ("textures/items/zero.png", png(8, 8)),
        ("textures/items/two.png", png(16, 16)),
    ]]);
    let icons = compile_session_icons(
        &view,
        &[(Arc::from("test:variant"), Arc::from("old"))],
        BlockIcons::default(),
    )
    .unwrap();
    assert_eq!(
        icons
            .icons
            .iter()
            .map(|icon| (icon.identifier.as_ref(), icon.metadata, icon.width))
            .collect::<Vec<_>>(),
        [
            ("test:variant", 0, 8),
            ("test:variant", 2, 16),
            ("variant", 0, 8),
            ("variant", 2, 16)
        ]
    );
}

#[test]
fn pack_item_short_aliases_follow_the_winning_declaration() {
    let view = stack(&[
        &[
            ("items/a.json", br#"{"minecraft:item":{"description":{"identifier":"t:a"},"components":{"minecraft:icon":"lower_a"}}}"#.to_vec()),
            ("attachables/a.json", br#"{"minecraft:attachable":{"description":{"identifier":"t:a"}}}"#.to_vec()),
            ("textures/item_texture.json", br#"{"texture_data":{"lower_a":{"textures":"textures/items/lower"},"upper_a":{"textures":"textures/items/upper"}}}"#.to_vec()),
            ("textures/items/lower.png", png(8, 8)),
            ("textures/items/upper.png", png(16, 16)),
        ],
        &[("items/a.json", br#"{"minecraft:item":{"description":{"identifier":"t:a"},"components":{"minecraft:icon":"upper_a"}}}"#.to_vec())],
    ]);
    let registry = [(Arc::from("t:a"), Arc::from("registry_a"))];
    let keys = super::catalog::icon_keys(&view, &registry)
        .into_iter()
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(keys["t:a"].as_ref(), "upper_a");
    assert_eq!(keys["a"].as_ref(), "upper_a");
    let icons = compile_session_icons(&view, &registry, BlockIcons::default()).unwrap();
    for identifier in ["t:a", "a"] {
        let icon = icons
            .icons
            .iter()
            .find(|icon| icon.identifier.as_ref() == identifier)
            .unwrap();
        assert_eq!([icon.width, icon.height], [16, 16]);
    }
}

#[test]
fn generated_short_aliases_preserve_explicit_pack_and_registry_identifiers() {
    let view = stack(&[&[
        ("items/custom_a.json", br#"{"minecraft:item":{"description":{"identifier":"t:a"},"components":{"minecraft:icon":"custom_a"}}}"#.to_vec()),
        ("items/custom_b.json", br#"{"minecraft:item":{"description":{"identifier":"t:b"},"components":{"minecraft:icon":"custom_b"}}}"#.to_vec()),
        ("items/a.json", br#"{"minecraft:item":{"description":{"identifier":"a"},"components":{"minecraft:icon":"explicit_a"}}}"#.to_vec()),
    ]]);
    let keys = super::catalog::icon_keys(&view, &[(Arc::from("b"), Arc::from("registry_b"))])
        .into_iter()
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(keys["t:a"].as_ref(), "custom_a");
    assert_eq!(keys["t:b"].as_ref(), "custom_b");
    assert_eq!(keys["a"].as_ref(), "explicit_a");
    assert_eq!(keys["b"].as_ref(), "registry_b");
}

#[test]
fn upper_catalog_replaces_the_complete_variant_list() {
    let view = stack(&[
        &[("textures/item_texture.json", br#"{"texture_data":{"gem":{"textures":["textures/items/zero","textures/items/one"]}}}"#.to_vec()), ("textures/items/zero.png", png(8, 8)), ("textures/items/one.png", png(16, 16))],
        &[("textures/item_texture.json", br#"{"texture_data":{"gem":{"textures":"textures/items/one"}}}"#.to_vec())],
    ]);
    let icons = compile_session_icons(
        &view,
        &[(Arc::from("test:gem"), Arc::from("gem"))],
        BlockIcons::default(),
    )
    .unwrap();
    assert_eq!(icons.icons.len(), 1);
    assert_eq!((icons.icons[0].metadata, icons.icons[0].width), (0, 16));
}

#[test]
fn review_variant_decoding_respects_remaining_capacity_and_metadata_indices() {
    let paths = std::collections::HashMap::from([(
        "variants".to_owned(),
        vec![
            "textures/missing".to_owned(),
            "textures/items/gem".to_owned(),
            "textures/items/gem".to_owned(),
            "textures/items/gem".to_owned(),
        ],
    )]);
    let resolved = super::resolve_key(
        &view(),
        &paths,
        "variants",
        1,
        assets::texture::policy::MAX_SUBSCRIBER_BYTES,
        true,
    )
    .unwrap();
    assert_eq!(
        resolved
            .iter()
            .map(|(metadata, _)| *metadata)
            .collect::<Vec<_>>(),
        [1]
    );
}

#[test]
fn review_item_declaration_priority_survives_moves_between_files() {
    let declaration = |identifier: &str, key: &str| {
        serde_json::to_vec(&serde_json::json!({
        "minecraft:item": {"description": {"identifier":identifier}, "components":{"minecraft:icon":key}}
    })).unwrap()
    };
    let view = stack(&[
        &[
            ("items/a.json", declaration("t:a", "lower_a")),
            ("items/b.json", declaration("t:b", "lower_b")),
        ],
        &[
            ("items/a.json", declaration("t:b", "upper_b")),
            ("items/b.json", declaration("t:a", "upper_a")),
        ],
    ]);
    let keys = super::catalog::icon_keys(&view, &[]);
    // Short-name aliases follow the same winning declaration.
    assert_eq!(
        keys.iter()
            .map(|(id, key)| (id.as_ref(), key.as_ref()))
            .collect::<Vec<_>>(),
        [
            ("a", "upper_a"),
            ("b", "upper_b"),
            ("t:a", "upper_a"),
            ("t:b", "upper_b")
        ]
    );
}

#[test]
fn oversized_item_strips_resolve_to_valid_first_frame_icons() {
    for (width, height) in [(8192, 64), (64, 8192)] {
        for catalog in [true, false] {
            let path = if catalog {
                "textures/wide.png"
            } else {
                "textures/items/wide.png"
            };
            let mut files = vec![
                (
                    "textures/item_texture.json",
                    br#"{"texture_data":{"wide":{"textures":"textures/wide"}}}"#.to_vec(),
                ),
                (path, png(width, height)),
            ];
            if catalog {
                files.push(("textures/items/wide.png", png(16, 16)));
            }
            let view = stack(&[&files]);
            let icons = compile_session_icons(
                &view,
                &[(Arc::from("test:wide"), Arc::from("wide"))],
                BlockIcons::default(),
            )
            .unwrap();
            let icon = icons
                .icons
                .iter()
                .find(|icon| icon.identifier.as_ref() == "test:wide")
                .unwrap();
            assert_eq!([icon.width, icon.height], [64; 2]);
            assert_eq!(
                assets::texture::policy::device_policy().source_bytes(
                    icon.width,
                    icon.height,
                    false
                ),
                Some(icon.rgba8.len())
            );
            for y in 0..64usize {
                for x in 0..64usize {
                    assert_eq!(&icon.rgba8[(y * 64 + x) * 4..][..4], &[y as u8, 0, 0, 255]);
                }
            }
            let mut runtime = client_ui::ui_runtime::UiRuntime::new(1);
            runtime.set_session_icons(Some(icons));
            let mut presentation =
                client_ui::ui_runtime::presentation::UiPresentationRuntime::with_hud(
                    ui_engine::test_support::fixture_font(),
                    client_ui::test_support::fixture_hud(),
                )
                .unwrap();
            let player = player_state::PlayerState::new(1);
            test_time::eventually("the first-frame item icon to be packed", || {
                presentation
                    .build(
                        &player,
                        &runtime,
                        0,
                        [800, 600],
                        ui::DpiScale::new(1.0).unwrap(),
                    )
                    .unwrap();
                presentation.item_icon("test:wide", 0).is_some()
            });
        }
    }
}

/// A vertical strip of `frames` square frames whose red channel is the frame index.
fn dial_strip_png(side: u32, frames: u32) -> Vec<u8> {
    let image = image::RgbaImage::from_fn(side, side * frames, |_, y| {
        image::Rgba([(y / side) as u8, 9, 9, 255])
    });
    let mut bytes = std::io::Cursor::new(Vec::new());
    image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    bytes.into_inner()
}

/// The pack's frames of the strip carried under `identifier`, as `(frame, side, red)`.
fn carried_frames(
    icons: &client_ui::ui_runtime::presentation::SessionIcons,
    identifier: &str,
) -> Vec<(u32, u32, u8)> {
    icons
        .icons
        .iter()
        .filter(|icon| icon.identifier.as_ref() == identifier)
        .map(|icon| (icon.metadata, icon.width, icon.rgba8[0]))
        .collect()
}

fn dial_icons(
    files: Vec<(&str, Vec<u8>)>,
) -> Option<Arc<client_ui::ui_runtime::presentation::SessionIcons>> {
    compile_session_icons(&view_with(files), &[], BlockIcons::default())
}

// A pack's compass and clock strips animate, so each frame is carried and none is a still icon.
#[test]
fn pack_dial_atlases_carry_every_native_frame() {
    let icons = dial_icons(vec![
        ("textures/items/compass_atlas.png", dial_strip_png(16, 32)),
        ("textures/items/watch_atlas.png", dial_strip_png(8, 64)),
    ])
    .expect("icons");
    let compass = carried_frames(&icons, "minecraft:compass_atlas");
    assert_eq!(compass.len(), 32);
    assert!(
        compass
            .iter()
            .all(|&(frame, side, red)| side == 16 && red == frame as u8)
    );
    assert_eq!(compass.first().map(|c| c.0), Some(0));
    let clock = carried_frames(&icons, "minecraft:watch_atlas");
    assert_eq!(clock.len(), 64);
    assert!(
        clock
            .iter()
            .all(|&(frame, side, red)| side == 8 && red == frame as u8)
    );
    assert!(carried_frames(&icons, "minecraft:recovery_compass_atlas").is_empty());
}

// A Java-named strip in a Bedrock pack is the same animation; only an exact frame count is one.
#[test]
fn java_named_strips_carry_frames_only_at_the_native_count() {
    let icons = dial_icons(vec![
        ("textures/items/compass.png", dial_strip_png(16, 32)),
        ("textures/items/clock.png", dial_strip_png(16, 32)),
    ])
    .expect("icons");
    assert_eq!(carried_frames(&icons, "minecraft:compass_atlas").len(), 32);
    assert!(
        carried_frames(&icons, "minecraft:watch_atlas").is_empty(),
        "a clock strip needs 64 frames"
    );
    assert!(dial_icons(vec![("textures/items/compass.png", dial_strip_png(16, 64))]).is_none());
    assert!(dial_icons(vec![("textures/items/compass.png", png(16, 16))]).is_none());
}

#[test]
fn partial_or_oversized_atlases_never_mix_with_base_frames() {
    assert!(
        dial_icons(vec![(
            "textures/items/compass_atlas.png",
            dial_strip_png(16, 31)
        )])
        .is_none()
    );
    let icons = dial_icons(vec![(
        "textures/items/compass_atlas.png",
        dial_strip_png(16, 40),
    )])
    .expect("icons");
    assert_eq!(
        carried_frames(&icons, "minecraft:compass_atlas").len(),
        32,
        "native count only"
    );
}

#[test]
fn an_atlas_outranks_a_java_named_strip() {
    let named = image::RgbaImage::from_pixel(16, 16 * 32, image::Rgba([200, 9, 9, 255]));
    let mut bytes = std::io::Cursor::new(Vec::new());
    named.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    let icons = dial_icons(vec![
        ("textures/items/compass.png", bytes.into_inner()),
        ("textures/items/compass_atlas.png", dial_strip_png(16, 32)),
    ])
    .expect("icons");
    let frames = carried_frames(&icons, "minecraft:compass_atlas");
    assert!(frames.iter().all(|&(frame, _, red)| red == frame as u8));
}

// Only flat item sprites are cut out in the inventory; a leather sprite's alpha masks its dye.
#[test]
fn flat_item_sprites_are_cut_out_with_their_authored_alpha_kept() {
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(1, 1, image::Rgba([9, 9, 9, 1]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let png = png.into_inner();
    let icons = compile_session_icons(
        &view_with(vec![
            ("textures/items/faint.png", png.clone()),
            ("textures/items/leather_boots.png", png),
        ]),
        &[
            ("test:faint".into(), "faint".into()),
            ("minecraft:leather_boots".into(), "leather_boots".into()),
        ],
        BlockIcons::default(),
    )
    .expect("icons");
    assert!(icons.cut_out.iter().map(|id| &**id).eq(["test:faint"]));
    let faint = icons
        .icons
        .iter()
        .find(|icon| &*icon.identifier == "test:faint")
        .expect("icon");
    assert_eq!(*faint.rgba8, [9, 9, 9, 1]);
}

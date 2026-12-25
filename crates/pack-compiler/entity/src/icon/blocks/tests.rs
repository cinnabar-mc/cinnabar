use super::*;

#[test]
fn crystal_icons_use_the_native_world_binding_unless_carried_art_is_present() {
    for (entry, expected) in [
        (r#"{"sound":"ice_crystal"}"#, "textures/blocks/ice"),
        (
            r#"{"carried_textures":"carried"}"#,
            "textures/blocks/carried",
        ),
    ] {
        let root = tempfile::tempdir().unwrap();
        write_pack(
            root.path(),
            &format!(r#"{{"ice_crystal":{entry}}}"#),
            r#"{"texture_data":{"ice_crystal":{"textures":"textures/blocks/ice"},"carried":{"textures":"textures/blocks/carried"}}}"#,
            "[]",
        );
        let blocks = IconBlocks::read(root.path()).unwrap();
        let crystal = blocks
            .records
            .iter()
            .find(|record| record.name.as_ref() == "minecraft:ice_crystal")
            .unwrap();
        assert_eq!(
            blocks
                .texture_path(BlockVisualId(crystal.sequential_id))
                .as_deref(),
            Some(expected)
        );
    }
}

/// Vanilla declares icicle with a sound alone and no block textures, so its inventory
/// icon comes from the item atlas sprite instead of resolving block artwork.
#[test]
fn sound_only_icicle_icons_use_the_item_atlas_instead_of_block_art() {
    let root = tempfile::tempdir().unwrap();
    write_pack(
        root.path(),
        r#"{"icicle":{"sound":"icicle"}}"#,
        r#"{"texture_data":{
            "icicle_top":{"textures":"textures/blocks/icicle_top"},
            "icicle_side":{"textures":"textures/blocks/icicle_side"},
            "icicle_tip":{"textures":"textures/blocks/icicle_tip"},
            "icicle_frustrum":{"textures":"textures/blocks/icicle_frustrum"},
            "icicle_middle":{"textures":"textures/blocks/icicle_middle"},
            "icicle_base":{"textures":"textures/blocks/icicle_base"},
            "icicle_tip_merge":{"textures":"textures/blocks/icicle_tip_merge"}
        }}"#,
        "[]",
    );
    let blocks = IconBlocks::read(root.path()).unwrap();
    let world = RuntimeAssets::diagnostic();
    let mut seen = 0;
    for record in blocks
        .records
        .iter()
        .filter(|record| record.name.as_ref() == "minecraft:icicle")
    {
        seen += 1;
        let visual = BlockVisualId(record.sequential_id);
        assert!(blocks.is_flat(&world, visual), "{}", record.canonical_state);
        assert_eq!(
            blocks.texture_path(visual),
            None,
            "{}",
            record.canonical_state
        );
    }
    assert_eq!(seen, 20, "one flat icon per state");
}

#[test]
fn nether_vine_icons_use_stems_instead_of_growing_tips() {
    let root = tempfile::tempdir().unwrap();
    write_pack(
        root.path(),
        r#"{
            "weeping_vines":{"textures":{"down":"tip","north":"stem","south":"south","east":"east","west":"west","up":"up"}},
            "twisting_vines":{"textures":{"down":"tip","north":"stem","south":"south","east":"east","west":"west","up":"up"}}
        }"#,
        r#"{"texture_data":{
            "tip":{"textures":"textures/blocks/tip"},
            "stem":{"textures":"textures/blocks/stem"},
            "south":{"textures":"textures/blocks/south"},
            "east":{"textures":"textures/blocks/east"},
            "west":{"textures":"textures/blocks/west"},
            "up":{"textures":"textures/blocks/up"}
        }}"#,
        "[]",
    );
    let blocks = IconBlocks::read(root.path()).unwrap();
    let mut seen = std::collections::BTreeSet::new();
    for record in blocks.records.iter().filter(|record| {
        matches!(
            record.name.as_ref(),
            "minecraft:weeping_vines" | "minecraft:twisting_vines"
        )
    }) {
        seen.insert(record.name.as_ref());
        assert_eq!(
            blocks
                .texture_path(BlockVisualId(record.sequential_id))
                .as_deref(),
            Some("textures/blocks/stem"),
            "{} {}",
            record.name,
            record.canonical_state
        );
        assert_eq!(
            resolve_texture_key(
                &blocks.pack.as_ref().unwrap().blocks,
                record,
                BlockFace::Down,
            )
            .key
            .as_deref(),
            Some("tip"),
            "the world keeps its growing-tip texture"
        );
    }
    assert_eq!(seen.len(), 2);
}

#[test]
fn spike_icons_select_the_north_tip_face_for_every_placement_state() {
    let records = read_registry_for_protocol(
        assets::pinned_block_registry_bytes(),
        assets::active_content_registry_protocol(),
    )
    .unwrap();
    let spikes: Vec<_> = records
        .iter()
        .filter(|record| record.traits.contains(BlockTraits::DRIPSTONE_OFFSET))
        .collect();
    assert!(!spikes.is_empty());
    let mut catalog = serde_json::Map::new();
    for record in &spikes {
        catalog.insert(
            record.name.strip_prefix("minecraft:").unwrap().into(),
            serde_json::json!({"textures": {
                "north": "tip", "down": "frustum", "up": "base",
                "south": "middle", "east": "base", "west": "merge"
            }}),
        );
    }
    let root = tempfile::tempdir().unwrap();
    write_pack(
        root.path(),
        &serde_json::Value::Object(catalog).to_string(),
        r#"{"texture_data":{
            "tip":{"textures":["textures/blocks/down_tip","textures/blocks/up_tip"]},
            "frustum":{"textures":"textures/blocks/frustum"},
            "base":{"textures":"textures/blocks/base"},
            "middle":{"textures":"textures/blocks/middle"},
            "merge":{"textures":"textures/blocks/merge"}
        }}"#,
        "[]",
    );
    let blocks = IconBlocks::read(root.path()).unwrap();
    for record in spikes {
        assert_eq!(
            blocks
                .texture_path(BlockVisualId(record.sequential_id))
                .as_deref(),
            Some("textures/blocks/down_tip"),
            "{} {}",
            record.name,
            record.canonical_state
        );
        assert_eq!(
            resolve_carried_down_key(&blocks.pack.as_ref().unwrap().blocks, record).as_deref(),
            Some("frustum"),
            "the placed texture catalog remains unchanged"
        );
    }
}

#[test]
fn redstone_torch_icons_use_lit_artwork_independently_of_placement_power() {
    let root = tempfile::tempdir().unwrap();
    write_pack(
        root.path(),
        r#"{
            "redstone_torch":{"textures":"on"},
            "unlit_redstone_torch":{"textures":"off"},
            "torch":{"textures":"ordinary"}
        }"#,
        r#"{"texture_data":{
            "on":{"textures":"textures/blocks/lit"},
            "off":{"textures":"textures/blocks/unlit"},
            "ordinary":{"textures":"textures/blocks/ordinary"}
        }}"#,
        "[]",
    );
    let blocks = IconBlocks::read(root.path()).unwrap();
    let mut states = 0;
    for record in blocks.records.iter() {
        let expected = match record.name.as_ref() {
            "minecraft:unlit_redstone_torch" => {
                states += 1;
                assert_eq!(
                    resolve_texture_key(
                        &blocks.pack.as_ref().unwrap().blocks,
                        record,
                        BlockFace::Down,
                    )
                    .key
                    .as_deref(),
                    Some("off"),
                    "placement state retains unlit artwork"
                );
                "textures/blocks/lit"
            }
            "minecraft:redstone_torch" => "textures/blocks/lit",
            "minecraft:torch" => "textures/blocks/ordinary",
            _ => continue,
        };
        assert_eq!(
            blocks
                .texture_path(BlockVisualId(record.sequential_id))
                .as_deref(),
            Some(expected),
            "{} {}",
            record.name,
            record.canonical_state
        );
    }
    assert!(states > 0);
}

#[test]
fn redstone_torch_icons_use_diagnostic_artwork_when_lit_material_is_absent() {
    for has_lit_block in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let mut catalog = serde_json::json!({
            "unlit_redstone_torch": {"textures": "off"},
        });
        if has_lit_block {
            catalog["redstone_torch"] = serde_json::json!({
                "textures": "off", "carried_textures": "absent",
            });
        }
        let terrain = serde_json::json!({"texture_data": {
            "off": {"textures": "textures/blocks/unlit"},
            (pack_compile_input::pack::MISSING_TILE_TEXTURE_KEY): {
                "textures": "textures/blocks/unlisted",
            },
            (PackTexture::Missing.key()): {"textures": "textures/blocks/missing"},
        }});
        write_pack(
            root.path(),
            &catalog.to_string(),
            &terrain.to_string(),
            "[]",
        );
        let blocks = IconBlocks::read(root.path()).unwrap();
        let expected = if has_lit_block {
            "textures/blocks/missing"
        } else {
            "textures/blocks/unlisted"
        };
        for name in ["minecraft:redstone_torch", "minecraft:unlit_redstone_torch"] {
            let mut states = 0;
            for record in blocks
                .records
                .iter()
                .filter(|record| record.name.as_ref() == name)
            {
                states += 1;
                assert_eq!(
                    blocks
                        .texture_path(BlockVisualId(record.sequential_id))
                        .as_deref(),
                    Some(expected),
                    "{} {} (lit block present: {has_lit_block})",
                    record.name,
                    record.canonical_state,
                );
            }
            assert!(states > 0, "{name}");
        }
    }
}

#[test]
fn glass_panes_are_models_while_metal_bars_remain_flat() {
    let blocks = IconBlocks::read(tempfile::tempdir().unwrap().path()).unwrap();
    let world = RuntimeAssets::diagnostic();
    let panes: Vec<_> = blocks
        .records
        .iter()
        .filter(|record| record.model_family == ModelFamily::Pane)
        .collect();
    assert!(!panes.is_empty());
    for record in panes {
        assert_eq!(
            blocks.is_flat(&world, BlockVisualId(record.sequential_id)),
            record.name.ends_with("_bars"),
            "{}",
            record.name
        );
    }
}

#[test]
fn glass_pane_player_previews_keep_the_unprojected_texture() {
    let root = tempfile::tempdir().unwrap();
    write_pack(
        root.path(),
        r#"{"glass_pane":{"textures":"glass"}}"#,
        r#"{"texture_data":{"glass":{"textures":"textures/blocks/glass"}}}"#,
        "[]",
    );
    let blocks = IconBlocks::read(root.path()).unwrap();
    let pane = blocks
        .records
        .iter()
        .find(|record| record.name.as_ref() == "minecraft:glass_pane")
        .unwrap();
    assert_eq!(
        blocks
            .held_texture_path(BlockVisualId(pane.sequential_id))
            .as_deref(),
        Some("textures/blocks/glass")
    );
}

#[test]
fn crystal_and_spike_items_use_the_flat_inventory_variant() {
    let records = read_registry_for_protocol(
        assets::pinned_block_registry_bytes(),
        assets::active_content_registry_protocol(),
    )
    .unwrap();
    let selected: Vec<_> = records
        .iter()
        .filter(|record| {
            assets::facts::block_render_fact(&record.name).kind
                == assets::facts::BlockRenderKind::Crystal
                || record.traits.contains(BlockTraits::DRIPSTONE_OFFSET)
        })
        .collect();
    assert!(!selected.is_empty());
    let mut catalog = serde_json::Map::new();
    for record in &selected {
        catalog.insert(
            record.name.strip_prefix("minecraft:").unwrap().into(),
            serde_json::json!({"textures": "tile"}),
        );
    }
    let root = tempfile::tempdir().unwrap();
    write_pack(
        root.path(),
        &serde_json::Value::Object(catalog).to_string(),
        r#"{"texture_data":{"tile":{"textures":["textures/blocks/inventory","textures/blocks/placed"]}}}"#,
        "[]",
    );
    let blocks = IconBlocks::read(root.path()).unwrap();
    let world = RuntimeAssets::diagnostic();
    for record in selected {
        let visual = BlockVisualId(record.sequential_id);
        assert!(blocks.is_flat(&world, visual), "{}", record.name);
        assert_eq!(
            blocks.texture_path(visual).as_deref(),
            Some("textures/blocks/inventory"),
            "{} {}",
            record.name,
            record.canonical_state
        );
    }
}

#[test]
fn candles_keep_their_carried_icons_without_world_model_geometry() {
    let blocks = IconBlocks {
        records: assets::read_registry_for_protocol(
            assets::pinned_block_registry_bytes(),
            assets::active_content_registry_protocol(),
        )
        .unwrap(),
        pack: None,
    };
    let world = RuntimeAssets::diagnostic();
    for name in [
        "minecraft:candle",
        "minecraft:magenta_candle",
        "minecraft:bell",
    ] {
        let record = blocks
            .records
            .iter()
            .find(|record| record.name.as_ref() == name)
            .unwrap();
        assert!(blocks.is_flat(&world, BlockVisualId(record.sequential_id)));
    }
}

#[test]
fn hooks_and_flowers_keep_their_carried_sprite_for_every_state() {
    let names = [
        "minecraft:tripwire_hook",
        "minecraft:open_eyeblossom",
        "minecraft:closed_eyeblossom",
        "minecraft:pitcher_plant",
    ];
    let catalog: serde_json::Map<_, _> = names
        .iter()
        .map(|name| {
            (
                name.strip_prefix("minecraft:").unwrap().into(),
                serde_json::json!({"textures":"placed","carried_textures":"carried"}),
            )
        })
        .collect();
    let root = tempfile::tempdir().unwrap();
    write_pack(
        root.path(),
        &serde_json::Value::Object(catalog).to_string(),
        r#"{"texture_data":{
            "placed":{"textures":"textures/blocks/placed"},
            "carried":{"textures":"textures/items/carried"}
        }}"#,
        "[]",
    );
    let blocks = IconBlocks::read(root.path()).unwrap();
    let world = RuntimeAssets::diagnostic();
    let states: Vec<_> = blocks
        .records
        .iter()
        .filter(|record| names.contains(&record.name.as_ref()))
        .collect();
    for name in names {
        assert!(
            states.iter().any(|record| record.name.as_ref() == name),
            "{name}"
        );
    }
    let modeled: Vec<_> = states
        .iter()
        .filter(|record| !blocks.is_flat(&world, BlockVisualId(record.sequential_id)))
        .map(|record| (&record.name, &record.canonical_state))
        .collect();
    assert!(
        modeled.is_empty(),
        "carried sprite states selected a model: {modeled:?}"
    );
    for record in states {
        assert_eq!(
            blocks
                .texture_path(BlockVisualId(record.sequential_id))
                .as_deref(),
            Some("textures/items/carried"),
            "{} {}",
            record.name,
            record.canonical_state,
        );
    }
}

#[test]
fn hook_icons_select_the_hook_face_instead_of_the_wooden_base() {
    let root = tempfile::tempdir().unwrap();
    write_pack(
        root.path(),
        r#"{"tripwire_hook":{"textures":{"down":"base","north":"hook","side":"wire"}}}"#,
        r#"{"texture_data":{
            "base":{"textures":"textures/blocks/wood"},
            "hook":{"textures":"textures/blocks/hook"},
            "wire":{"textures":"textures/blocks/wire"}
        }}"#,
        "[]",
    );
    let blocks = IconBlocks::read(root.path()).unwrap();
    let mut states = 0;
    for record in blocks
        .records
        .iter()
        .filter(|record| record.name.as_ref() == "minecraft:tripwire_hook")
    {
        states += 1;
        assert_eq!(
            blocks
                .texture_path(BlockVisualId(record.sequential_id))
                .as_deref(),
            Some("textures/blocks/hook"),
            "{}",
            record.canonical_state
        );
    }
    assert!(states > 0);
}

/// Barrier declares world textures, while light blocks declare only carried ones; both items
/// draw that texture flat.
#[test]
fn barrier_and_light_block_items_draw_their_carried_texture_flat() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("textures")).unwrap();
    for (path, json) in [
        (
            "blocks.json",
            r#"{"barrier":{"textures":"barrier"},
                "light_block_0":{"carried_textures":"light_block_0"},
                "light_block_15":{"carried_textures":"light_block_15"},
                "stone":{"textures":"stone"}}"#,
        ),
        (
            "textures/terrain_texture.json",
            r#"{"texture_data":{
                "barrier":{"textures":"textures/blocks/barrier"},
                "light_block_0":{"textures":"textures/items/light_block_0"},
                "light_block_15":{"textures":"textures/items/light_block_15"},
                "stone":{"textures":"textures/blocks/stone"}}}"#,
        ),
        ("textures/flipbook_textures.json", "[]"),
    ] {
        std::fs::write(root.path().join(path), json).unwrap();
    }
    let blocks = IconBlocks::read(root.path()).unwrap();
    let world = RuntimeAssets::diagnostic();
    let flat_textures = |name: &str| {
        let states: Vec<_> = blocks
            .records
            .iter()
            .filter(|record| record.name.as_ref() == name)
            .map(|record| BlockVisualId(record.sequential_id))
            .collect();
        assert!(!states.is_empty(), "{name} is not registered");
        states
            .into_iter()
            .map(|state| {
                blocks
                    .is_flat(&world, state)
                    .then(|| blocks.texture_path(state))
                    .flatten()
            })
            .collect::<Vec<_>>()
    };
    for (name, texture) in [
        ("minecraft:barrier", "textures/blocks/barrier"),
        ("minecraft:light_block_0", "textures/items/light_block_0"),
        ("minecraft:light_block_15", "textures/items/light_block_15"),
    ] {
        assert!(
            flat_textures(name)
                .iter()
                .all(|path| path.as_deref() == Some(texture)),
            "{name} must draw {texture} flat"
        );
    }
    assert!(flat_textures("minecraft:stone").iter().all(Option::is_none));
}

/// Egg and small creature blocks keep their carried art independent of placed geometry.
#[test]
fn eggs_and_small_creatures_use_the_carried_sprite() {
    let root = tempfile::tempdir().unwrap();
    write_pack(
        root.path(),
        r#"{
            "turtle_egg":{"textures":"world","carried_textures":"carried"},
            "sniffer_egg":{"textures":"world","carried_textures":"carried"},
            "frog_spawn":{"textures":"carried"}
        }"#,
        r#"{"texture_data":{
            "world":{"textures":"textures/blocks/world"},
            "carried":{"textures":"textures/items/carried"}
        }}"#,
        "[]",
    );
    let blocks = IconBlocks::read(root.path()).unwrap();
    let world = RuntimeAssets::diagnostic();
    for name in ["turtle_egg", "sniffer_egg", "frog_spawn"] {
        let states: Vec<_> = blocks
            .records
            .iter()
            .filter(|record| record.name.as_ref() == format!("minecraft:{name}"))
            .collect();
        assert!(!states.is_empty(), "registered block {name}");
        for record in states {
            let visual = BlockVisualId(record.sequential_id);
            assert!(
                blocks.is_flat(&world, visual),
                "{name} uses its carried sprite"
            );
            assert_eq!(
                blocks.texture_path(visual).as_deref(),
                Some("textures/items/carried")
            );
        }
    }
}

#[test]
fn leaf_litter_uses_a_flat_carried_icon_for_every_state() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    std::fs::create_dir_all(root.join("textures")).unwrap();
    std::fs::write(
        root.join("blocks.json"),
        r#"{"leaf_litter":{"textures":"ground","carried_textures":"carried"}}"#,
    )
    .unwrap();
    std::fs::write(root.join("textures/terrain_texture.json"),
        r#"{"texture_data":{"ground":{"textures":"textures/blocks/litter"},"carried":{"textures":"textures/items/litter"}}}"#).unwrap();
    std::fs::write(root.join("textures/flipbook_textures.json"), "[]").unwrap();
    let blocks = IconBlocks::read(root).unwrap();
    let world = RuntimeAssets::diagnostic();
    let records: Vec<_> = blocks
        .records
        .iter()
        .filter(|record| record.name.as_ref() == "minecraft:leaf_litter")
        .collect();
    assert!(!records.is_empty());
    for record in records {
        assert!(
            blocks.is_flat(&world, BlockVisualId(record.sequential_id)),
            "{}",
            record.canonical_state
        );
        assert_eq!(
            blocks
                .texture_path(BlockVisualId(record.sequential_id))
                .as_deref(),
            Some("textures/items/litter")
        );
    }
}

/// Inventory furnace faces use authored slots regardless of the placed state's direction.
#[test]
fn furnace_inventory_faces_show_the_unrotated_front() {
    let root = tempfile::tempdir().unwrap();
    write_pack(
        root.path(),
        r#"{
            "furnace":{"textures":{"up":"top","down":"top","north":"side","south":"front","west":"side","east":"side"}},
            "blast_furnace":{"textures":{"up":"top","down":"top","north":"side","south":"front","west":"side","east":"side"}},
            "smoker":{"textures":{"up":"top","down":"top","north":"side","south":"front","west":"side","east":"side"}}
        }"#,
        r#"{"texture_data":{
            "top":{"textures":"textures/blocks/top"},
            "side":{"textures":"textures/blocks/side"},
            "front":{"textures":"textures/blocks/front"}
        }}"#,
        "[]",
    );
    for (name, pixel) in [
        ("top", [19, 31, 47, 255]),
        ("side", [61, 79, 97, 255]),
        ("front", [101, 127, 151, 255]),
    ] {
        image::RgbaImage::from_pixel(16, 16, image::Rgba(pixel))
            .save(root.path().join(format!("textures/blocks/{name}.png")))
            .unwrap();
    }
    let blocks = IconBlocks::read(root.path()).unwrap();
    for name in [
        "minecraft:furnace",
        "minecraft:blast_furnace",
        "minecraft:smoker",
    ] {
        let states: Vec<_> = blocks
            .records
            .iter()
            .filter(|r| r.name.as_ref() == name)
            .collect();
        assert!(!states.is_empty(), "registered block {name}");
        for record in states {
            let tiles = blocks
                .carried_cube_tiles(root.path(), BlockVisualId(record.sequential_id), None)
                .unwrap()
                .unwrap();
            assert_eq!(
                &tiles[BlockFace::South as usize].rgba8[..4],
                &[101, 127, 151, 255],
                "front of {name} in {}",
                record.canonical_state
            );
            assert_eq!(
                &tiles[BlockFace::West as usize].rgba8[..4],
                &[61, 79, 97, 255]
            );
            assert_eq!(
                &tiles[BlockFace::Up as usize].rgba8[..4],
                &[19, 31, 47, 255]
            );
        }
    }
}

#[test]
fn barrel_inventory_faces_use_the_closed_south_facing_pose() {
    let root = tempfile::tempdir().unwrap();
    write_pack(
        root.path(),
        r#"{"barrel":{"textures":{"up":"side","down":"side","north":"top","south":"bottom","west":"side","east":"side"}}}"#,
        r#"{"texture_data":{"top":{"textures":"textures/blocks/top"},"bottom":{"textures":"textures/blocks/bottom"},"side":{"textures":"textures/blocks/side"}}}"#,
        "[]",
    );
    for (name, pixel) in [
        ("top", [180, 30, 40, 255]),
        ("bottom", [30, 180, 40, 255]),
        ("side", [30, 40, 180, 255]),
    ] {
        image::RgbaImage::from_pixel(16, 16, image::Rgba(pixel))
            .save(root.path().join(format!("textures/blocks/{name}.png")))
            .unwrap();
    }
    let blocks = IconBlocks::read(root.path()).unwrap();
    let mut seen = 0;
    for record in blocks
        .records
        .iter()
        .filter(|record| record.name.as_ref() == "minecraft:barrel")
    {
        let tiles = blocks
            .carried_cube_tiles(root.path(), BlockVisualId(record.sequential_id), None)
            .unwrap()
            .unwrap();
        assert_eq!(
            &tiles[BlockFace::South as usize].rgba8[..4],
            &[180, 30, 40, 255],
            "{}",
            record.canonical_state
        );
        assert_eq!(
            &tiles[BlockFace::Up as usize].rgba8[..4],
            &[30, 40, 180, 255]
        );
        seen += 1;
    }
    assert!(seen > 1);
}

#[test]
fn partial_furnace_carried_faces_keep_the_world_fallback() {
    let root = tempfile::tempdir().unwrap();
    write_pack(
        root.path(),
        r#"{"furnace":{"textures":"side","carried_textures":{"up":"top"}}}"#,
        r#"{"texture_data":{"side":{"textures":"textures/blocks/side"},"top":{"textures":"textures/blocks/top"}}}"#,
        "[]",
    );
    for (name, color) in [("side", [61, 79, 97, 255]), ("top", [19, 31, 47, 255])] {
        image::RgbaImage::from_pixel(16, 16, image::Rgba(color))
            .save(root.path().join(format!("textures/blocks/{name}.png")))
            .unwrap();
    }
    let blocks = IconBlocks::read(root.path()).unwrap();
    for record in blocks
        .records
        .iter()
        .filter(|r| r.name.as_ref() == "minecraft:furnace")
    {
        let tiles = blocks
            .carried_cube_tiles(root.path(), BlockVisualId(record.sequential_id), None)
            .unwrap()
            .expect("missing carried faces fall back independently");
        for face in BlockFace::ALL {
            let expected = if face == BlockFace::Up {
                [19, 31, 47, 255]
            } else {
                [61, 79, 97, 255]
            };
            assert_eq!(&tiles[face as usize].rgba8[..4], &expected);
        }
    }
}

/// Writes the block and texture catalogs needed to load icon test fixtures.
pub(super) fn write_pack(root: &Path, blocks: &str, terrain: &str, flipbooks: &str) {
    std::fs::create_dir_all(root.join("textures/blocks")).unwrap();
    std::fs::write(root.join("blocks.json"), blocks).unwrap();
    std::fs::write(root.join("textures/terrain_texture.json"), terrain).unwrap();
    std::fs::write(root.join("textures/flipbook_textures.json"), flipbooks).unwrap();
}

/// A flat icon shows one frame of a flipbook strip, while other textures keep their size.
#[test]
fn flat_flipbook_icons_show_their_first_frame() {
    let root = tempfile::tempdir().unwrap();
    write_pack(
        root.path(),
        r#"{"sculk_vein":{"textures":"sculk_vein"}}"#,
        r#"{"texture_data":{"sculk_vein":{"textures":"textures/blocks/sculk_vein"}}}"#,
        r#"[{"flipbook_texture":"textures/blocks/sculk_vein","atlas_tile":"sculk_vein","ticks_per_frame":2}]"#,
    );
    for name in ["sculk_vein", "tall"] {
        image::RgbaImage::new(16, 64)
            .save(root.path().join(format!("textures/blocks/{name}.png")))
            .unwrap();
    }
    let blocks = IconBlocks::read(root.path()).unwrap();
    let size = |path: &str| {
        let sprite = blocks.flat_sprite(root.path(), path).unwrap().unwrap();
        [sprite.width, sprite.height]
    };
    assert_eq!(size("textures/blocks/sculk_vein"), [16, 16]);
    assert_eq!(size("textures/blocks/tall"), [16, 64]);
}

#[test]
fn extensionless_invalid_dimensions_skip_optional_model_art() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("head"),
        b"GIF89a\x00\x00\x01\x00\x00\x00\x00\x3b",
    )
    .unwrap();
    assert!(
        IconBlocks::model_texture(root.path(), "head")
            .unwrap()
            .is_none()
    );
}

#[test]
fn extensionless_high_depth_model_art_uses_the_model_budget() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("head");
    let side = crate::block_entity::MAX_TEXTURE_SIDE;
    image::ImageBuffer::from_pixel(side, side, image::Rgba([65535u16, 0, 0, 65535]))
        .save_with_format(&file, image::ImageFormat::Png)
        .unwrap();
    let sprite = IconBlocks::model_texture(root.path(), "head")
        .unwrap()
        .unwrap();
    assert_eq!(&sprite.rgba8[..4], &[255, 0, 0, 255]);
}

#[test]
fn over_budget_extensionless_model_art_does_not_abort_the_carrier() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("head");
    image::RgbImage::new(512, 512)
        .save_with_format(&file, image::ImageFormat::Jpeg)
        .unwrap();
    std::fs::OpenOptions::new()
        .write(true)
        .open(file)
        .unwrap()
        .set_len(2 << 20)
        .unwrap();
    assert!(
        IconBlocks::model_texture(root.path(), "head")
            .unwrap()
            .is_none()
    );
}

/// A model texture past the carrier's side is skipped rather than failing its decode.
#[test]
fn oversized_model_textures_are_skipped() {
    let root = tempfile::tempdir().unwrap();
    image::RgbaImage::new(512, 512)
        .save(root.path().join("head.png"))
        .unwrap();
    assert!(
        IconBlocks::model_texture(root.path(), "head")
            .unwrap()
            .is_none()
    );
    std::fs::rename(root.path().join("head.png"), root.path().join("head")).unwrap();
    assert!(
        IconBlocks::model_texture(root.path(), "head")
            .unwrap()
            .is_none()
    );
}

#[test]
fn partial_carried_art_preserves_compiled_cube_faces() {
    let root = tempfile::tempdir().unwrap();
    write_pack(
        root.path(),
        r#"{"polished_calcite":{"carried_textures":{"up":"top"}}}"#,
        r#"{"texture_data":{"top":{"textures":"textures/blocks/top"}}}"#,
        "[]",
    );
    image::RgbaImage::from_pixel(16, 16, image::Rgba([19u8, 31, 47, 255]))
        .save(root.path().join("textures/blocks/top.png"))
        .unwrap();
    let blocks = IconBlocks::read(root.path()).unwrap();
    let block = blocks
        .records
        .iter()
        .find(|r| r.name.as_ref() == "minecraft:polished_calcite")
        .unwrap();
    let tile = [125u8; super::super::cube::PIXEL_BYTES];
    let tiles = blocks
        .carried_cube_tiles(
            root.path(),
            BlockVisualId(block.sequential_id),
            Some(&|_, _| Some(([16, 16], Box::new(tile)))),
        )
        .unwrap()
        .unwrap();
    assert_eq!(tiles[BlockFace::Down as usize].rgba8.as_ref(), tile);
    assert_eq!(
        &tiles[BlockFace::Up as usize].rgba8[..4],
        &[19, 31, 47, 255]
    );
}

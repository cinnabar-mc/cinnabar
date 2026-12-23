use super::*;

/// The reported server blocks carry the auto-added built-in full-block geometry
/// and no material instances, so their textures come from the pack's legacy
/// `blocks.json`. This skips with a named missing-fixture message when the pack
/// cache is absent, as the other admitted-pack fixture does.
#[test]
fn legacy_texture_bindings_resolve_reported_geometryless_pack_blocks() {
    let Some(dir) = std::env::var_os("CINNABAR_PACKCACHE_DIR") else {
        eprintln!(
            "skipping legacy_texture_bindings_resolve_reported_geometryless_pack_blocks: fixture unavailable; requires CINNABAR_PACKCACHE_DIR containing offline cached packs"
        );
        return;
    };
    // Both blocks the report names: `simple_blocks_logic-main-v14_h0` drew the
    // diagnostic texture, and `backrooms_wallpaper` was treated as air.
    let names = [
        "owlscubed_pob:simple_blocks_logic-main-v14_h0",
        "owlscubed_pob:backrooms_wallpaper",
    ];
    let mut checked = std::collections::HashSet::new();
    for entry in std::fs::read_dir(dir).expect("packcache dir").flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|extension| extension != "zip") {
            continue;
        }
        let Some(view) = super::super::local_pack::local_pack_view_at(&path) else {
            continue;
        };
        let admitted = names
            .into_iter()
            .filter(|name| {
                view.merged_json_object("blocks.json", None)
                    .get(*name)
                    .and_then(|entry| entry.get("textures"))
                    .is_some()
            })
            .collect::<Vec<_>>();
        if admitted.is_empty() {
            continue;
        }
        // Exactly the reported shape: auto-added full-block geometry, no
        // material instances, and one palette state.
        let blocks = CustomBlocks {
            blocks: admitted
                .iter()
                .map(|name| {
                    block(
                        name,
                        1,
                        CustomBlockVisuals {
                            base: CustomVisualComponents {
                                geometry: Some("minecraft:geometry.full_block_v1".into()),
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                    )
                })
                .collect::<Vec<_>>()
                .into(),
            ..Default::default()
        };
        for hashed in [false, true] {
            let compiled = compile_block_overlay(&view, &blocks, hashed, None).unwrap();
            assert_eq!(compiled.gaps.missing_textures, 0, "{admitted:?}");
            for (index, block) in blocks.blocks.iter().enumerate() {
                let visual = compiled.overlay.visuals[index];
                assert_eq!(visual.kind, VisualKind::Cube, "{}", block.name);
                assert!(
                    visual.faces.into_iter().all(|face| face != 0),
                    "{}",
                    block.name
                );
                assert_eq!(
                    compiled.overlay.hashes[index],
                    Some(block.hashed_states()[0].hash)
                );
                checked.insert(block.name.to_string());
            }
        }
    }
    if checked.is_empty() {
        eprintln!(
            "skipping legacy_texture_bindings_resolve_reported_geometryless_pack_blocks: fixture unavailable; no reported pack blocks in cached packs"
        );
        return;
    }
    for name in names {
        assert!(checked.contains(name), "{name}");
    }
}

#[test]
fn legacy_texture_bindings_admitted_pack_fixture_resolves_floor_blocks() {
    let Some(dir) = std::env::var_os("CINNABAR_PACKCACHE_DIR") else {
        eprintln!(
            "skipping legacy_texture_bindings_admitted_pack_fixture_resolves_floor_blocks: fixture unavailable; requires CINNABAR_PACKCACHE_DIR containing offline cached packs"
        );
        return;
    };
    let names = [
        "hive:cream_brick",
        "hive:stone_herring_bone_bricks",
        "hive:terracotta_bricks",
    ];
    let mut checked = std::collections::HashSet::new();
    for entry in std::fs::read_dir(dir).expect("packcache dir").flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|extension| extension != "zip") {
            continue;
        }
        let Some(view) = super::super::local_pack::local_pack_view_at(&path) else {
            continue;
        };
        let entries = view.merged_json_object("blocks.json", None);
        let admitted = names
            .into_iter()
            .filter(|name| {
                entries
                    .get(*name)
                    .is_some_and(|entry| entry["textures"].is_string())
            })
            .collect::<Vec<_>>();
        if admitted.is_empty() {
            continue;
        }
        const EMPTY_NBT: &[u8] = &[10, 0, 0];
        let blocks = CustomBlocks::from_definitions(admitted.iter().map(|&name| (name, EMPTY_NBT)));
        for hashed in [false, true] {
            let compiled = compile_block_overlay(&view, &blocks, hashed, None).unwrap();
            for (index, block) in blocks.blocks.iter().enumerate() {
                let visual = compiled.overlay.visuals[index];
                assert_eq!(visual.kind, VisualKind::Cube, "{}", block.name);
                assert!(
                    visual.faces.into_iter().all(|material| material != 0),
                    "{}",
                    block.name
                );
                assert_eq!(
                    compiled.overlay.hashes[index],
                    Some(block.hashed_states()[0].hash)
                );
                checked.insert(block.name.to_string());
            }
        }
    }
    if checked.is_empty() {
        eprintln!(
            "skipping legacy_texture_bindings_admitted_pack_fixture_resolves_floor_blocks: fixture unavailable; no admitted floor bindings in cached packs"
        );
        return;
    }
    assert_eq!(checked.len(), names.len());
}

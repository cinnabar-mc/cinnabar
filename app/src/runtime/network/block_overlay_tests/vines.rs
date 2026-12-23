use super::*;

#[test]
fn custom_model_fixture_retains_lamp_vine_and_plant_geometry() {
    let Some(dir) = std::env::var_os("CINNABAR_PACKCACHE_DIR") else {
        eprintln!(
            "skipping custom_model_fixture_retains_lamp_vine_and_plant_geometry: fixture unavailable; requires CINNABAR_PACKCACHE_DIR containing offline cached packs"
        );
        return;
    };
    let targets = [
        (
            "hive:climbing_rose_vine",
            "geometry.hive.block.climbing.rose.vine",
            33,
        ),
        ("hive:large_lamp", "geometry.hive.block.large.lamp", 40),
        ("hive:red_snapdragons", "geometry.hive.block.plant", 2),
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
        for (name, identifier, expected_faces) in targets {
            let mut instances = materials(name).unwrap();
            instances[0].render_method = protocol_ids::BlockRenderMethod::AlphaTest;
            instances[0].ambient_occlusion = 0.0;
            instances[0].packed_bools &= !1;
            let blocks = CustomBlocks {
                blocks: vec![block(
                    name,
                    1,
                    CustomBlockVisuals {
                        base: CustomVisualComponents {
                            geometry: Some(identifier.into()),
                            materials: Some(instances),
                            light_dampening: Some(0),
                            light_emission: Some(if name == "hive:large_lamp" { 15 } else { 0 }),
                            ..CustomVisualComponents::default()
                        },
                        ..CustomBlockVisuals::default()
                    },
                )]
                .into(),
                ..CustomBlocks::default()
            };
            let compiled = compile_block_overlay(&view, &blocks, false, None).unwrap();
            if compiled.gaps.missing_geometry > 0 {
                continue;
            }
            assert_eq!(compiled.gaps.missing_textures, 0, "{name}");
            assert_eq!(compiled.gaps.truncated_models, 0, "{name}");
            assert_eq!(compiled.overlay.model_quads.len(), expected_faces, "{name}");
            let session = RuntimeAssets::diagnostic()
                .with_block_overlay(1, &compiled.overlay)
                .unwrap();
            let visual = session.resolve(NetworkIdMode::Sequential, 1);
            assert_eq!(visual.light_properties().filter(), 0, "{name}");
            assert_eq!(
                visual.light_properties().emission(),
                blocks.blocks[0].visual.base.light_emission.unwrap()
            );
            for quad in session.model_quads() {
                let material = session.material(quad.material);
                assert_ne!(
                    material.flags & assets::MATERIAL_FLAG_DISABLE_AO,
                    0,
                    "{name}"
                );
                assert_ne!(
                    material.flags & assets::MATERIAL_FLAG_DISABLE_FACE_DIMMING,
                    0,
                    "{name}"
                );
            }
            checked.insert(name);
        }
    }
    if checked.is_empty() {
        eprintln!(
            "skipping custom_model_fixture_retains_lamp_vine_and_plant_geometry: fixture unavailable; no admitted model geometries in cached packs"
        );
        return;
    }
    assert_eq!(checked.len(), targets.len());
}

use super::*;

#[test]
fn held_flipbook_keeps_world_geometry_and_starts_on_the_scheduled_tile() {
    let (compiled, records) = crate::viewmodel::cube::tests::barrels();
    let base = RuntimeAssets::decode(&assets::encode_blob(&compiled).unwrap()).unwrap();
    let visual = records
        .iter()
        .find(|record| record.name.as_ref() == "minecraft:barrel")
        .unwrap()
        .sequential_id;
    let material = compiled.visuals[visual as usize].faces[0];
    let mut replacement = overlay(BlockFlags::CUBE_GEOMETRY, 0, 16);
    replacement.visuals.clear();
    replacement.materials.clear();
    let first = TextureRef::new(1, 0).unwrap();
    let second = TextureRef::new(1, 1).unwrap();
    replacement.textures[0].mips[0].rgba8[0] = 201;
    replacement
        .material_overrides
        .push(assets::MaterialOverride {
            material,
            texture: second,
            animation: 0,
            variation: None,
        });
    replacement.animations.push(assets::Animation {
        frame_start: 0,
        frame_count: 2,
        ticks_per_frame: 5,
        atlas_index: 0,
        atlas_tile_variant: 0,
        replicate: 1,
        flags: 0,
    });
    replacement.animation_frames = vec![first, second];
    let world = base
        .with_block_overlay(base.visual_count() as u32, &replacement)
        .unwrap();
    let blocks = collect(&world, &barrel_entities(&world, &records));
    let sheet = *blocks
        .by_visual
        .get(&visual)
        .expect("animated materials retain the held model");
    assert_eq!(blocks.models[&visual].len(), 36);
    assert_eq!(blocks.sheets[sheet].rgba8[0], 201);
    let track = &blocks.animations[&sheet].tracks[0];
    assert_eq!(&*track.frames, &[first, second]);
    assert_eq!(track.tiles[&second][0], 40);
    assert_eq!(track.animation.ticks_per_frame, 5);
}

#[test]
fn held_flipbook_tracks_changes_after_the_initial_custom_frame() {
    let mut source = overlay(
        BlockFlags::CUBE_GEOMETRY,
        assets::MATERIAL_FLAG_GRASS_TINT | assets::MATERIAL_FLAG_UV_ROTATE_180,
        16,
    );
    source.materials[1].animation = 0;
    let first = TextureRef::new(1, 1).unwrap();
    let second = TextureRef::new(1, 0).unwrap();
    source.animations.push(assets::Animation {
        frame_start: 1,
        frame_count: 3,
        ticks_per_frame: 5,
        atlas_index: 0,
        atlas_tile_variant: 0,
        replicate: 1,
        flags: assets::ANIMATION_FLAG_BLEND,
    });
    source.animation_frames = vec![second, first, second, first];
    let held = |overlay: &assets::BlockOverlay| {
        overlay_item(overlay, 0, None, &|_| Some([128, 255, 255]))
            .unwrap()
            .0
    };
    let before = held(&source);
    source.textures[0].mips[0].rgba8[0] = 200;
    let after = held(&source);
    assert_ne!(
        before, after,
        "a change to the second frame must reach the held block"
    );
    assert_eq!(before.sprite, after.sprite);
    let animation = after.animation.unwrap();
    let track = &animation.tracks[0];
    assert_eq!(track.animation.frame_start, 0);
    assert_eq!(track.frames.as_ref(), &[first, second, first]);
    assert_eq!(track.tiles.len(), 2);
    assert_eq!(
        &track.tiles[&second][TILE * TILE * 4 - 4..],
        &[100, 80, 120, 128]
    );
}

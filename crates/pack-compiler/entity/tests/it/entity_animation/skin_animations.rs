use super::*;

/// One entity whose controller plays two animations, in a pack with a third that nothing names.
fn compile(identifier: &str) -> assets::CompiledEntityAssets {
    let pack = tempfile::tempdir().unwrap();
    let files = [
        (
            "entity/test.entity.json",
            serde_json::json!({"format_version": "1.26.0", "minecraft:client_entity": {"description": {
                "identifier": identifier,
                "textures": {"default": "textures/entity/test"},
                "geometry": {"default": "geometry.test"},
                "animations": {
                    "root": "controller.animation.test.root",
                    "move.arms": "animation.test.arms",
                    "look": "controller.animation.test.look"
                },
                "scripts": {"animate": ["root"]},
                "render_controllers": ["controller.render.test"]
            }}}),
        ),
        (
            "models/entity/test.geo.json",
            serde_json::json!({"format_version": "1.12.0", "minecraft:geometry": [{
                "description": {"identifier": "geometry.test", "texture_width": 16, "texture_height": 16},
                "bones": [{"name": "leftArm"}, {"name": "rightArm"}]
            }]}),
        ),
        (
            "animations/test.animation.json",
            serde_json::json!({"format_version": "1.8.0", "animations": {
                "animation.test.arms": {"loop": true, "bones": {"rightArm": {"rotation": [30, 0, 0]}}},
                "animation.test.arms.zombie": {"loop": true, "bones": {"rightArm": {"rotation": [-90, 0, 0]}}}
            }}),
        ),
        (
            "animation_controllers/test.json",
            serde_json::json!({"format_version": "1.10.0", "animation_controllers": {
                "controller.animation.test.root": {"states": {"default": {
                    "animations": ["move.arms", {"look": "query.is_alive"}]
                }}},
                "controller.animation.test.look": {"states": {"default": {"animations": ["move.arms"]}}}
            }}),
        ),
        (
            "render_controllers/test.json",
            serde_json::json!({"format_version": "1.8.0", "render_controllers": {"controller.render.test": {
                "geometry": "Geometry.default", "textures": ["Texture.default"]
            }}}),
        ),
    ];
    for (path, value) in files {
        write(pack.path(), path, &serde_json::to_vec(&value).unwrap());
    }
    write(pack.path(), "textures/entity/test.png", b"synthetic-raster");
    compile_entity_assets(pack.path(), MANIFEST).unwrap()
}

/// A skin replaces player animations by name, so the carrier keeps those names and the clips
/// only a skin can ask for.
#[test]
fn player_carriers_keep_controller_names_and_clips_only_a_skin_names() {
    let runtime = assets::RuntimeEntityAssets::decode(
        &encode_entity_blob(&compile("minecraft:player")).unwrap(),
    )
    .unwrap();
    let mut names = runtime
        .controller_animations()
        .iter()
        .map(|animation| {
            let name = animation.alias.expect("a player animation lost its name");
            runtime.molang_symbols()[name as usize].identifier.as_ref()
        })
        .collect::<Vec<_>>();
    names.sort_unstable();
    assert_eq!(names, ["look", "move.arms", "move.arms"]);

    let geometry = runtime.rig_geometries()[0].geometry;
    let clip = runtime
        .named_animation_clip("animation.test.arms.zombie", geometry)
        .expect("the skin's clip was dropped");
    let clip = runtime.animation_clips()[clip as usize];
    let channel = &runtime.animation_channels()[clip.first_channel as usize];
    assert_eq!(channel.bone_name.as_deref(), Some("rightarm"));
    assert!(
        runtime
            .named_animation_clip("animation.test.missing", geometry)
            .is_none()
    );
}

#[test]
fn entities_without_skins_carry_neither() {
    let compiled = compile("minecraft:test");
    assert!(
        compiled
            .controller_animations
            .iter()
            .all(|animation| animation.alias.is_none())
    );
    assert_eq!(compiled.animation_clips.len(), 1);
}

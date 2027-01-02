//! How a pack's client entity definitions load over vanilla's.

use serde_json::json;

/// Bedrock compares the minimum engine of a pack's definition with the loaded one.
#[test]
fn a_definition_loads_over_vanilla_by_its_minimum_engine_version() {
    let vanilla = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(vanilla.path().join("entity")).unwrap();
    let definition = |minimum: serde_json::Value, extra: &str| {
        json!({"format_version": "1.10.0", "minecraft:client_entity": {"description": {
            "identifier": "minecraft:cow",
            "min_engine_version": minimum,
            "geometry": {extra: "geometry.fixture"},
            "textures": {"default": format!("textures/{extra}")}
        }}})
        .to_string()
    };
    std::fs::write(
        vanilla.path().join("entity/cow.entity.json"),
        definition(json!("1.8.0"), "vanilla"),
    )
    .unwrap();
    for (minimum, texture, geometries) in [
        (json!(null), None, vec![]),
        (json!("1.2.0"), None, vec![]),
        (
            json!("1.8.0"),
            Some("textures/pack"),
            vec!["pack", "vanilla"],
        ),
        (json!("1.12.0"), Some("textures/pack"), vec!["pack"]),
        (json!("99.0.0"), None, vec![]),
    ] {
        let source = definition(minimum.clone(), "pack");
        let view = resource_pack::LayeredPackView::new(crate::test_support::stack(&[(
            "entity/cow.entity.json",
            source.as_bytes(),
        )]));
        let files = super::super::collect_files(&view, None, Some(vanilla.path()));
        let description = files
            .iter()
            .find(|(path, _)| path.as_ref() == "entity/cow.entity.json")
            .map(|(_, bytes)| {
                serde_json::from_slice::<serde_json::Value>(bytes).unwrap()
                    ["minecraft:client_entity"]["description"]
                    .take()
            });
        assert_eq!(
            description
                .as_ref()
                .and_then(|value| value["textures"]["default"].as_str()),
            texture,
            "{minimum}"
        );
        assert_eq!(
            description
                .as_ref()
                .and_then(|value| value["geometry"].as_object())
                .map(|value| value.keys().map(String::as_str).collect::<Vec<_>>())
                .unwrap_or_default(),
            geometries,
            "{minimum}"
        );
    }
}

#[test]
fn an_equal_minimum_keeps_the_loaded_animations_whatever_shape_either_side_uses() {
    let walk = json!({"walk": "animation.fixture.walk"});
    let wave = json!({"wave": "animation.fixture.wave"});
    let both = json!({"walk": "animation.fixture.walk", "wave": "animation.fixture.wave"});
    for (loaded, pack, merged) in [
        (walk.clone(), json!([wave]), &both),
        (json!([walk]), wave.clone(), &both),
        (json!([walk]), json!([wave]), &both),
        (walk.clone(), json!([]), &walk),
        (walk.clone(), json!("animation.fixture.wave"), &walk),
        (walk.clone(), json!(null), &walk),
    ] {
        let definition = |animations: &serde_json::Value| {
            json!({"format_version": "1.10.0", "minecraft:client_entity": {"description": {
                "identifier": "minecraft:cow",
                "min_engine_version": "1.8.0",
                "animations": animations
            }}})
            .to_string()
        };
        let vanilla = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(vanilla.path().join("entity")).unwrap();
        std::fs::write(
            vanilla.path().join("entity/cow.entity.json"),
            definition(&loaded),
        )
        .unwrap();
        let source = definition(&pack);
        let view = resource_pack::LayeredPackView::new(crate::test_support::stack(&[(
            "entity/cow.entity.json",
            source.as_bytes(),
        )]));
        let files = super::super::collect_files(&view, None, Some(vanilla.path()));
        let (_, bytes) = files
            .iter()
            .find(|(path, _)| path.as_ref() == "entity/cow.entity.json")
            .unwrap();
        let collected = serde_json::from_slice::<serde_json::Value>(bytes).unwrap();
        assert_eq!(
            &collected["minecraft:client_entity"]["description"]["animations"], merged,
            "{loaded} under {pack}"
        );
    }
}

/// A client entity document with `fields` beside its identifier and minimum engine.
fn document(
    format: &str,
    identifier: &str,
    minimum: &serde_json::Value,
    fields: &serde_json::Value,
) -> String {
    let mut description = fields.clone();
    description["identifier"] = identifier.into();
    description["min_engine_version"] = minimum.clone();
    json!({"format_version": format, "minecraft:client_entity": {"description": description}})
        .to_string()
}

/// The descriptions of every client entity collected from `view`.
fn descriptions(
    view: &resource_pack::LayeredPackView,
    carried: Option<&assets::VanillaEntityRefs>,
    installed: Option<&std::path::Path>,
) -> Vec<serde_json::Value> {
    super::super::collect_files(view, carried, installed)
        .iter()
        .filter(|(path, _)| path.starts_with("entity/"))
        .map(|(_, bytes)| {
            serde_json::from_slice::<serde_json::Value>(bytes).unwrap()["minecraft:client_entity"]
                ["description"]
                .take()
        })
        .collect()
}

/// The geometry names of every client entity collected from `view`.
fn geometries(
    view: &resource_pack::LayeredPackView,
    carried: Option<&assets::VanillaEntityRefs>,
    installed: Option<&std::path::Path>,
) -> Vec<String> {
    descriptions(view, carried, installed)
        .iter()
        .flat_map(|description| description["geometry"].as_object().unwrap().keys())
        .cloned()
        .collect()
}

/// Composes `lower` beneath `upper` as one stack.
fn layered(
    lower: &resource_pack::ValidatedPackStack,
    upper: &resource_pack::ValidatedPackStack,
) -> resource_pack::LayeredPackView {
    let stack = resource_pack::ValidatedPackStack::compose(lower, upper).unwrap();
    resource_pack::LayeredPackView::new(std::sync::Arc::new(stack))
}

/// The manifest's minimum engine skips newer versions of a loaded entity, vanilla's own included.
#[test]
fn a_manifest_minimum_decides_which_vanilla_version_a_pack_loads_over() {
    let vanilla = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(vanilla.path().join("entity")).unwrap();
    let horse = |minimum: &serde_json::Value, geometry: &str| {
        let fields = json!({"geometry": {geometry: "geometry.fixture"}});
        document("1.10.0", "minecraft:horse", minimum, &fields)
    };
    for (minimum, geometry) in [
        (json!(null), "v1"),
        (json!("1.2.6"), "v2"),
        (json!("1.17.10"), "v3"),
    ] {
        std::fs::write(
            vanilla.path().join(format!("entity/horse_{geometry}.json")),
            horse(&minimum, geometry),
        )
        .unwrap();
    }
    let refs = pack_entity_compiler::compile_vanilla_entity_refs(vanilla.path()).unwrap();
    for (format, engine, minimum, expected) in [
        (2, json!([1, 13, 0]), json!("1.8.0"), vec!["pack"]),
        (2, json!([1, 13, 0]), json!("1.2.6"), vec!["pack", "v2"]),
        (2, json!([1, 13, 0]), json!(null), vec![]),
        (2, json!([1, 13, 0]), json!("1.16.0"), vec![]),
        (2, json!([1, 20, 0]), json!("1.8.0"), vec![]),
        (2, json!([1, 20, 0]), json!("1.17.10"), vec!["pack", "v3"]),
        (2, json!(null), json!("1.8.0"), vec![]),
        (2, json!([99, 0, 0]), json!("98.0.0"), vec![]),
        // Older formats load for engines before 1.13.
        (1, json!(null), json!(null), vec!["pack", "v1"]),
        (1, json!(null), json!("1.2.6"), vec![]),
        (1, json!([1, 16, 0]), json!("1.12.0"), vec!["pack"]),
        (1, json!([1, 16, 0]), json!("1.13.0"), vec![]),
    ] {
        let source = horse(&minimum, "pack");
        let files = [("entity/horse.entity.json", source.as_bytes())];
        let stack = crate::test_support::stack_for_engine(format, &engine, &files);
        let view = resource_pack::LayeredPackView::new(stack);
        for (carried, installed) in [(Some(&refs), None), (None, Some(vanilla.path()))] {
            assert_eq!(
                geometries(&view, carried, installed),
                expected,
                "{minimum} for {engine} in format {format}, carried: {}",
                carried.is_some()
            );
        }
    }
}

/// The ceiling only chooses between definitions, so an entity's first one loads above it.
#[test]
fn a_definition_newer_than_the_ceiling_loads_when_nothing_else_defines_its_entity() {
    let source = document("1.10.0", "fixture:horse", &json!("1.16.0"), &json!({}));
    let files = [("entity/horse.entity.json", source.as_bytes())];
    let entity = crate::test_support::stack_for_engine(2, &json!([1, 20, 0]), &files);
    let plain = crate::test_support::stack_for_engine(2, &json!([1, 13, 0]), &[]);
    for view in [layered(&entity, &plain), layered(&plain, &entity)] {
        assert_eq!(descriptions(&view, None, None).len(), 1);
    }
}

/// Only the highest pack's manifest counts, whichever pack a definition comes from.
#[test]
fn the_highest_packs_manifest_chooses_between_the_definitions_of_every_layer() {
    let pack = |engine: &serde_json::Value, minimum: &serde_json::Value, geometry: &str| {
        let fields = json!({"geometry": {geometry: "geometry.fixture"}});
        let source = document("1.10.0", "fixture:horse", minimum, &fields);
        let files = [("entity/horse.entity.json", source.as_bytes())];
        crate::test_support::stack_for_engine(2, engine, &files)
    };
    let (old, new) = (json!([1, 13, 0]), json!([1, 20, 0]));
    for (lower, upper, loaded, minimum, expected) in [
        // A loaded definition above the ceiling gives way to any within it.
        (&new, &old, json!("1.16.0"), json!("1.13.0"), "upper"),
        (&new, &old, json!("1.16.0"), json!("1.8.0"), "upper"),
        (&new, &old, json!("1.16.0"), json!(null), "upper"),
        // One above the ceiling never loads over another, not even over an equal or older one.
        (&new, &old, json!("1.8.0"), json!("1.16.0"), "lower"),
        (&new, &old, json!("1.16.0"), json!("1.16.0"), "lower"),
        (&new, &old, json!("1.16.0"), json!("1.17.0"), "lower"),
        (&old, &new, json!("1.16.0"), json!("1.8.0"), "lower"),
        (&old, &new, json!("1.8.0"), json!("1.16.0"), "upper"),
    ] {
        let view = layered(
            &pack(lower, &loaded, "lower"),
            &pack(upper, &minimum, "upper"),
        );
        assert_eq!(
            geometries(&view, None, None),
            [expected],
            "{minimum} over {loaded} for {upper}"
        );
    }
}

/// Vanilla's only version of an entity loads above the ceiling, where an older pack replaces it.
#[test]
fn a_vanilla_entity_newer_than_the_ceiling_loads_until_a_pack_replaces_it() {
    let vanilla = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(vanilla.path().join("entity")).unwrap();
    let golem = |minimum: &serde_json::Value, geometry: &str| {
        let fields = json!({"geometry": {geometry: "geometry.fixture"}});
        document("1.10.0", "minecraft:golem", minimum, &fields)
    };
    std::fs::write(
        vanilla.path().join("entity/golem.entity.json"),
        golem(&json!("1.16.0"), "vanilla"),
    )
    .unwrap();
    let refs = pack_entity_compiler::compile_vanilla_entity_refs(vanilla.path()).unwrap();
    for (minimum, expected) in [
        (json!("1.16.0"), vec![]),
        (json!("1.17.0"), vec![]),
        (json!("1.8.0"), vec!["pack"]),
        (json!(null), vec!["pack"]),
    ] {
        let source = golem(&minimum, "pack");
        let files = [("entity/golem.entity.json", source.as_bytes())];
        let stack = crate::test_support::stack_for_engine(2, &json!([1, 13, 0]), &files);
        let view = resource_pack::LayeredPackView::new(stack);
        for (carried, installed) in [(Some(&refs), None), (None, Some(vanilla.path()))] {
            let entities = super::super::entities::VanillaEntities::new(&view, carried, installed);
            assert!(entities.get("minecraft:golem").is_some());
            assert_eq!(
                geometries(&view, carried, installed),
                expected,
                "{minimum}, carried: {}",
                carried.is_some()
            );
        }
    }
}

/// A definition that fails its upgrade never loads, so its minimum displaces and blocks nothing.
#[test]
fn a_definition_that_cannot_upgrade_loses_to_any_other_whatever_its_minimum() {
    let fields = json!({
        "geometry": {"default": "geometry.fixture"},
        "scripts": {"animate": ["walk"]},
        "animations": {"walk": "animation.fixture.walk"}
    });
    let valid = document("1.10.0", "fixture:cow", &json!("1.8.0"), &fields);
    let mut expected = serde_json::from_str::<serde_json::Value>(&valid).unwrap();
    let expected = [expected["minecraft:client_entity"]["description"].take()];
    let valid = crate::test_support::stack(&[("entity/cow.entity.json", valid.as_bytes())]);
    for minimum in [json!(null), json!("1.8.0"), json!("1.12.0")] {
        let malformed = json!({
            "textures": {"default": "textures/pack"},
            "animation_controllers": null
        });
        let malformed = document("1.8.0", "fixture:cow", &minimum, &malformed);
        let malformed =
            crate::test_support::stack(&[("entity/cow.entity.json", malformed.as_bytes())]);
        for view in [layered(&valid, &malformed), layered(&malformed, &valid)] {
            assert_eq!(descriptions(&view, None, None), expected, "{minimum}");
        }
    }
}

#[test]
fn an_equal_minimum_merges_named_fields_and_replaces_render_controllers() {
    for (loaded, pack, merged) in [
        (
            json!({"scripts": {
                "scale": "0.5",
                "pre_animation": ["variable.loaded = 1.0;"],
                "variables": {"variable.loaded": "public"},
                "animate": ["walk", "bob"]
            }}),
            json!({"scripts": {
                "scale": "0.9",
                "initialize": ["variable.pack = 1.0;"],
                "variables": {"variable.pack": "public"},
                "animate": ["wave"]
            }}),
            json!({"scripts": {
                "scale": "0.9",
                "pre_animation": ["variable.loaded = 1.0;"],
                "initialize": ["variable.pack = 1.0;"],
                "variables": {"variable.loaded": "public", "variable.pack": "public"},
                "animate": ["wave"]
            }}),
        ),
        (
            json!({"render_controllers": ["controller.render.a", "controller.render.b"]}),
            json!({"render_controllers": ["controller.render.pack"]}),
            json!({"render_controllers": ["controller.render.pack"]}),
        ),
        // A name takes the pack's value over a malformed one; a malformed map names nothing.
        (
            json!({"geometry": {"default": {}, "baby": "geometry.baby"}}),
            json!({"geometry": {"default": "geometry.pack"}}),
            json!({"geometry": {"default": "geometry.pack", "baby": "geometry.baby"}}),
        ),
        (
            json!({"geometry": {"default": "geometry.fixture"}}),
            json!({"geometry": "geometry.pack"}),
            json!({"geometry": {"default": "geometry.fixture"}}),
        ),
        (
            json!({"scripts": {"variables": {"variable.loaded": "public"}}}),
            json!({"scripts": {"variables": null}}),
            json!({"scripts": {"variables": {"variable.loaded": "public"}}}),
        ),
    ] {
        let [lower, upper] = [&loaded, &pack].map(|fields| {
            let source = document("1.10.0", "fixture:cow", &json!("1.8.0"), fields);
            crate::test_support::stack(&[("entity/cow.entity.json", source.as_bytes())])
        });
        let expected = document("1.10.0", "fixture:cow", &json!("1.8.0"), &merged);
        let mut expected = serde_json::from_str::<serde_json::Value>(&expected).unwrap();
        assert_eq!(
            descriptions(&layered(&lower, &upper), None, None),
            [expected["minecraft:client_entity"]["description"].take()],
            "{pack}"
        );
    }
}

/// A skin can ask for a vanilla animation that only vanilla's player names, or none does, so a
/// stack that replaces the player has to bring those too.
#[test]
fn a_stack_with_its_own_player_keeps_the_animations_only_skins_name() {
    let entity = |identifier: &str, minimum: Option<&str>, animations: serde_json::Value| {
        json!({"format_version": "1.10.0", "minecraft:client_entity": {"description": {
            "identifier": identifier,
            "min_engine_version": minimum,
            "animations": animations
        }}})
    };
    let mut vanilla = assets::VanillaEntityRefs::new();
    for (identifier, animations) in [
        (
            "minecraft:player",
            json!({
                "move.arms": "animation.fixture.arms",
                "look_at_target_inverted": "animation.fixture.look.inverted"
            }),
        ),
        (
            "minecraft:cow",
            json!({"move.arms": "animation.fixture.cow"}),
        ),
    ] {
        vanilla.entities.insert(
            identifier.into(),
            vec![entity(identifier, None, animations)],
        );
    }
    for name in ["arms", "arms.zombie", "cow", "look.inverted"] {
        vanilla
            .animations
            .insert(format!("animation.fixture.{name}"), json!({"loop": true}));
    }
    for (identifier, expected) in [
        (
            "minecraft:player",
            &[
                "animation.fixture.arms",
                "animation.fixture.arms.zombie",
                "animation.fixture.look.inverted",
            ][..],
        ),
        ("minecraft:cow", &["animation.fixture.cow"][..]),
    ] {
        // A declared minimum replaces vanilla's definition, with every name it had.
        let animations = json!({"move.arms": expected[0]});
        let source = entity(identifier, Some("1.12.0"), animations).to_string();
        let view = resource_pack::LayeredPackView::new(crate::test_support::stack(&[(
            "entity/fixture.entity.json",
            source.as_bytes(),
        )]));
        let files = super::super::collect_files(&view, Some(&vanilla), None);
        let (_, bytes) = files
            .iter()
            .find(|(path, _)| path.as_ref() == "animations/_pack.json")
            .unwrap();
        let animations = serde_json::from_slice::<serde_json::Value>(bytes).unwrap();
        let names = animations["animations"].as_object().unwrap().keys();
        assert_eq!(names.collect::<Vec<_>>(), expected, "{identifier}");
    }
}

#[test]
fn stack_animations_keep_the_vanilla_player_for_server_selected_clips() {
    let mut vanilla = assets::VanillaEntityRefs::new();
    vanilla.entities.insert(
        "minecraft:player".into(),
        vec![
            json!({"format_version": "1.10.0", "minecraft:client_entity": {"description": {
                "identifier": "minecraft:player",
                "geometry": {"default": "geometry.player"},
                "render_controllers": ["controller.render.player"],
                "animations": {"root": "controller.animation.player.root"},
                "scripts": {"animate": ["root"]}
            }}}),
        ],
    );
    vanilla.render_controllers.insert(
        "controller.render.player".into(),
        json!({"geometry": "Geometry.default", "textures": ["Texture.default"]}),
    );
    vanilla.animations.insert(
        "animation.fixture.idle".into(),
        json!({"loop": true, "bones": {"body": {"rotation": [0, 0, 0]}}}),
    );
    vanilla.animation_controllers.insert(
        "controller.animation.player.root".into(),
        json!({"initial_state": "default", "states": {"default": {
            "animations": ["animation.fixture.idle"]
        }}}),
    );
    vanilla.geometry_index.insert("geometry.player".into(), 0);
    vanilla.geometry_files.push(assets::VanillaGeometryFile {
        path: "models/entity/player.json".into(),
        text: json!({"format_version": "1.12.0", "minecraft:geometry": [{
            "description": {"identifier": "geometry.player", "texture_width": 64, "texture_height": 64},
            "bones": [{"name": "body"}, {"name": "head", "parent": "body"}]
        }]})
        .to_string(),
    });
    let animation = json!({"format_version": "1.8.0", "animations": {
        "animation.fixture.sit": {"loop": true, "animation_length": 2.0, "bones": {
            "body": {"rotation": [0, 0, 90]}
        }}
    }});
    let view = resource_pack::LayeredPackView::new(crate::test_support::stack(&[(
        "animations/server.json",
        animation.to_string().as_bytes(),
    )]));
    let files = super::super::collect_files(&view, Some(&vanilla), None);
    let compiled = pack_entity_compiler::compile_entity_pack(files.clone())
        .unwrap()
        .expect("the stack keeps a compilable player");
    let runtime = assets::RuntimeEntityAssets::from_compiled(compiled.assets).unwrap();
    let player = runtime
        .rig_bindings()
        .iter()
        .position(|rig| {
            runtime.symbols()[rig.entity_symbol as usize]
                .identifier
                .as_ref()
                == "minecraft:player"
        })
        .expect("a vanilla player rig");
    let geometry = runtime.rig_bindings()[player].first_geometry as usize;
    let clip = runtime
        .server_animation_clip(geometry, "animation.fixture.sit")
        .expect("the server-selected clip reaches the player rig");
    let clip = &runtime.animation_clips()[clip as usize];
    let channel = &runtime.animation_channels()[clip.first_channel as usize];
    assert_eq!(channel.bone_name.as_deref(), Some("body"));

    let plain = resource_pack::LayeredPackView::new(crate::test_support::stack(&[]));
    let files = super::super::collect_files(&plain, Some(&vanilla), None);
    assert!(
        !files
            .iter()
            .any(|(path, _)| path.as_ref() == "entity/vanilla/player.entity.json"),
        "a stack without animations leaves the player in the base catalog"
    );
}

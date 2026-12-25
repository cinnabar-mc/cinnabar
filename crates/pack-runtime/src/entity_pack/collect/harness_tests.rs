//! Original fixtures for resource-only changes to completed startup equipment definitions.
use super::*;
use serde_json::json;

/// Writes original resource documents and one tag-derived harness raster.
fn fixture() -> (tempfile::TempDir, String, String) {
    let root = tempfile::tempdir().unwrap();
    let facts = assets::facts::ItemFacts::builtin().unwrap();
    let tag = facts.tag(assets::facts::HARNESS_TAG).unwrap();
    let item = facts
        .payload()
        .records
        .iter()
        .find(|record| record.fact.tags.contains(tag))
        .unwrap()
        .identifier
        .to_string();
    let color = item
        .strip_prefix("minecraft:")
        .unwrap()
        .strip_suffix("_harness")
        .unwrap();
    let texture = format!("textures/entity/harness/harness_{color}");
    write(root.path(), "models/entity/harness.geo.json", &model(1));
    write(
        root.path(),
        "render_controllers/harness.render_controllers.json",
        &controller(true),
    );
    let path = root.path().join(format!("{texture}.png"));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, pixels(40)).unwrap();
    (root, item, texture)
}

/// Encodes a tiny original cuboid with a distinguishable width.
fn model(width: u8) -> Vec<u8> {
    json!({"format_version":"1.12.0","minecraft:geometry":[{
        "description":{"identifier":"geometry.harness","texture_width":8,"texture_height":8},
        "bones":[{"name":"body","cubes":[{"origin":[0,0,0],"size":[width,1,1],"uv":[0,0]}]}]
    }]})
    .to_string()
    .into_bytes()
}

/// Selects an original controller visibility state independently of its geometry.
fn controller(visible: bool) -> Vec<u8> {
    json!({"format_version":"1.8.0","render_controllers":{"controller.render.harness":{
        "geometry":"Geometry.default","textures":["Texture.default"],
        "materials":[{"*":"Material.default"}],"part_visibility":[{"*":visible}]
    }}})
    .to_string()
    .into_bytes()
}

/// Encodes original solid pixels without installed artwork.
fn pixels(red: u8) -> Vec<u8> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(8, 8, image::Rgba([red, 20, 30, 255]))
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

/// Writes an owned fixture source beneath its pack root.
fn write(root: &Path, path: &str, bytes: &[u8]) {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

#[test]
fn resource_only_harness_override_collects_completed_startup_binding_and_removes_it() {
    let (root, item, texture) = fixture();
    let vanilla = pack_entity_compiler::compile_vanilla_entity_refs(root.path()).unwrap();
    let geometry = model(3);
    let render = controller(false);
    let raster = pixels(99);
    let path = format!("{texture}.png");
    for replace_texture in [true, false] {
        let mut entries = vec![
            ("models/entity/replacement.json", geometry.as_slice()),
            ("render_controllers/replacement.json", render.as_slice()),
        ];
        if replace_texture {
            entries.push((path.as_str(), raster.as_slice()));
        }
        let view = LayeredPackView::new(crate::test_support::stack(&entries));
        let files = collect_files(&view, Some(&vanilla), Some(root.path()));
        let compiled = pack_entity_compiler::compile_actor_pack(files.clone())
            .unwrap()
            .unwrap();
        assert_eq!(
            compiled.equipment_bindings.len(),
            1,
            "resource-only changes need the startup binding"
        );
        assert_eq!(compiled.equipment_bindings[0].identifier.as_ref(), item);
        let selected = compiled
            .entities
            .geometries
            .iter()
            .find(|geometry| geometry.identifier.as_ref() == "geometry.harness")
            .unwrap();
        assert_eq!(selected.bones[0].cubes[0].size[0].get(), 3.0);
        let render: Value = files
            .iter()
            .find(|(path, _)| path.as_ref() == "render_controllers/_pack.json")
            .map(|(_, bytes)| serde_json::from_slice(bytes).unwrap())
            .unwrap();
        assert_eq!(
            render["render_controllers"]["controller.render.harness"]["part_visibility"][0]["*"],
            false
        );
        let image = compiled
            .equipment_textures
            .iter()
            .find(|image| image.identifier.as_ref() == texture)
            .unwrap();
        assert_eq!(
            &image.rgba8[..4],
            &[if replace_texture { 99 } else { 40 }, 20, 30, 255]
        );
    }
    let empty = LayeredPackView::new(crate::test_support::stack(&[]));
    let removed = collect_files(&empty, Some(&vanilla), Some(root.path()));
    assert!(
        !removed
            .iter()
            .any(|(path, _)| path.starts_with("attachables/")),
        "removal leaves startup definitions in charge"
    );
    let texture_only = LayeredPackView::new(crate::test_support::stack(&[(&path, &raster)]));
    assert!(
        !collect_files(&texture_only, Some(&vanilla), Some(root.path()))
            .iter()
            .any(|(path, _)| path.starts_with("attachables/")),
        "artwork-only changes preserve startup binding selection"
    );
}

#[test]
fn resource_only_harness_override_preserves_authored_startup_conditions_and_pack_precedence() {
    let (root, item, texture) = fixture();
    let authored = json!({"format_version":"1.10.0","minecraft:attachable":{"description":{
        "identifier":"fixture:conditional", "item":{(&item):"context.item_slot == 'body'"},
        "geometry":{"default":"geometry.harness"},"materials":{"default":"harness"},
        "textures":{"default":texture},"render_controllers":["controller.render.harness"]
    }}});
    let mut bytes = b"// Original conditional definition.\n".to_vec();
    bytes.extend(authored.to_string().into_bytes());
    write(root.path(), "attachables/conditional.json", &bytes);
    let vanilla = pack_entity_compiler::compile_vanilla_entity_refs(root.path()).unwrap();
    let geometry = model(3);
    let raster = pixels(99);
    let path = format!("{texture}.png");
    for supplied in [false, true] {
        let mut server = authored.clone();
        server["minecraft:attachable"]["description"]["identifier"] = json!("fixture:disabled");
        server["minecraft:attachable"]["description"]["item"] = json!({(&item):"0"});
        let server = server.to_string().into_bytes();
        let mut entries = vec![
            ("models/entity/replacement.json", geometry.as_slice()),
            (path.as_str(), raster.as_slice()),
        ];
        if supplied {
            entries.push(("attachables/server.json", server.as_slice()));
        }
        let view = LayeredPackView::new(crate::test_support::stack(&entries));
        let files = collect_files(&view, Some(&vanilla), Some(root.path()));
        let descriptions = files
            .iter()
            .filter(|(path, _)| path.starts_with("attachables/"))
            .map(|(_, bytes)| serde_json::from_slice::<Value>(bytes).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            descriptions.len(),
            1,
            "no synthesized fallback may bypass authored conditions"
        );
        assert_eq!(
            descriptions[0],
            if supplied {
                serde_json::from_slice(&server).unwrap()
            } else {
                authored.clone()
            }
        );
        let compiled = pack_entity_compiler::compile_actor_pack(files)
            .unwrap()
            .unwrap();
        assert_eq!(compiled.equipment_bindings.len(), 1);
        assert_eq!(
            compiled.equipment_bindings[0].attachable_identifier(),
            if supplied {
                "fixture:disabled"
            } else {
                "fixture:conditional"
            }
        );
        assert!(
            compiled
                .entities
                .rig_bindings
                .iter()
                .any(|binding| binding.item_condition.is_some())
        );
    }
}

#[test]
fn controller_only_override_collects_completed_copper_owner_bindings() {
    let root = tempfile::tempdir().unwrap();
    let facts = assets::facts::ItemFacts::builtin().unwrap();
    let item = &facts
        .payload()
        .records
        .iter()
        .find(|record| {
            record.fact.tier == Some(assets::facts::ItemTier::Copper)
                && record.fact.armour_slot == Some(assets::item::armour::ItemArmourSlot::Head)
        })
        .unwrap()
        .identifier;
    let mut geometry: Value = serde_json::from_slice(&model(1)).unwrap();
    geometry["minecraft:geometry"][0]["description"]["identifier"] =
        json!("geometry.player.armor.helmet");
    write(
        root.path(),
        "models/entity/helmet.json",
        &serde_json::to_vec(&geometry).unwrap(),
    );
    write(
        root.path(),
        "textures/models/armor/copper_1.png",
        &pixels(40),
    );
    write(root.path(), "textures/fixture.png", &pixels(20));
    write(
        root.path(),
        "render_controllers/equipment.json",
        &controller(true),
    );
    for (identifier, geometry, owner) in [
        ("fixture:helmet", "geometry.humanoid.armor.helmet", false),
        (
            "fixture:helmet.player",
            "geometry.player.armor.helmet",
            true,
        ),
    ] {
        let mut document = json!({"format_version":"1.10.0","minecraft:attachable":{"description":{
            "identifier":identifier,"materials":{"default":"armor"},
            "geometry":{"default":geometry},"textures":{"default":"textures/fixture"},
            "render_controllers":["controller.render.harness"]
        }}});
        if owner {
            document["minecraft:attachable"]["description"]["item"] =
                json!({"fixture:helmet":"query.owner_identifier == 'minecraft:player'"});
        }
        write(
            root.path(),
            &format!("attachables/{}.json", identifier.replace(':', "/")),
            &serde_json::to_vec(&document).unwrap(),
        );
    }
    let vanilla = pack_entity_compiler::compile_vanilla_entity_refs(root.path()).unwrap();
    let replacement = controller(false);
    let unrelated = json!({"format_version":"1.10.0","minecraft:attachable":{"description":{
        "identifier":"fixture:server_helmet","item":{"fixture:helmet":"1"},
        "materials":{"default":"armor"},"geometry":{"default":"geometry.fixture.helmet"},
        "textures":{"default":"textures/fixture"},"render_controllers":["controller.render.harness"]
    }}})
    .to_string()
    .into_bytes();
    geometry["minecraft:geometry"][0]["description"]["identifier"] =
        json!("geometry.fixture.helmet");
    let custom_geometry = serde_json::to_vec(&geometry).unwrap();
    for override_other_item in [false, true] {
        let mut entries = vec![(
            "render_controllers/replacement.json",
            replacement.as_slice(),
        )];
        if override_other_item {
            entries.push(("attachables/server.json", unrelated.as_slice()));
            entries.push(("models/entity/server.json", custom_geometry.as_slice()));
        }
        let view = LayeredPackView::new(crate::test_support::stack(&entries));
        let compiled = pack_entity_compiler::compile_actor_pack(collect_files(
            &view,
            Some(&vanilla),
            Some(root.path()),
        ))
        .unwrap()
        .unwrap();
        let copper = compiled
            .equipment_bindings
            .iter()
            .filter(|binding| binding.identifier == *item)
            .collect::<Vec<_>>();
        assert_eq!(
            copper.len(),
            2,
            "resource-only changes must retain both copper owner paths"
        );
        assert!(copper.iter().any(|binding| binding.attachable.is_some()
            && binding.geometry.resolution == assets::EntityDependencyResolution::Catalog));
        assert!(
            copper
                .iter()
                .all(|binding| binding.geometry.identifier.as_ref() != "geometry.fixture.helmet"),
            "an override for another item must not become a copper template"
        );
    }
    let empty = LayeredPackView::new(crate::test_support::stack(&[]));
    assert!(
        !collect_files(&empty, Some(&vanilla), Some(root.path()))
            .iter()
            .any(|(path, _)| path.starts_with("attachables/"))
    );
}

const ADULT_MODEL: &str = "geometry.humanoid.armor.helmet";
const BABY_MODEL: &str = "geometry.humanoid.baby.armor.helmet";
const PLAYER_MODEL: &str = "geometry.player.armor.helmet";
const PLAYER_CONDITION: &str = "query.owner_identifier == 'minecraft:player'";

/// Encodes an original one-bone model named `identifier`.
fn named_model(identifier: &str, width: u8) -> Vec<u8> {
    let mut document: Value = serde_json::from_slice(&model(width)).unwrap();
    document["minecraft:geometry"][0]["description"]["identifier"] = json!(identifier);
    serde_json::to_vec(&document).unwrap()
}

/// An iron helmet definition with an optional item condition.
fn helmet(identifier: &str, geometry: &str, condition: Option<&str>) -> Vec<u8> {
    let mut document = json!({"format_version":"1.10.0","minecraft:attachable":{"description":{
        "identifier":identifier,"materials":{"default":"armor"},
        "textures":{"default":"textures/models/armor/iron_1"},
        "geometry":{"default":geometry},
        "render_controllers":["controller.render.armor"]
    }}});
    if let Some(condition) = condition {
        document["minecraft:attachable"]["description"]["item"] =
            json!({"minecraft:iron_helmet":condition});
    }
    serde_json::to_vec(&document).unwrap()
}

/// An installed iron helmet with the resources of its completed baby branch.
fn helmet_fixture() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    write(
        root.path(),
        "models/entity/armor_helmet.json",
        &named_model(ADULT_MODEL, 1),
    );
    write(
        root.path(),
        "models/entity/baby_armor_helmet.geo.json",
        &named_model(BABY_MODEL, 1),
    );
    write(root.path(), "textures/models/armor/iron_1.png", &pixels(40));
    write(
        root.path(),
        "textures/models/armor/iron_baby.png",
        &pixels(60),
    );
    let mut armor: Value = serde_json::from_slice(&controller(true)).unwrap();
    armor["render_controllers"] = json!({
        "controller.render.armor": armor["render_controllers"]["controller.render.harness"]
    });
    write(
        root.path(),
        "render_controllers/armor.render_controllers.json",
        &serde_json::to_vec(&armor).unwrap(),
    );
    write(
        root.path(),
        "attachables/iron_helmet.json",
        &helmet("minecraft:iron_helmet", ADULT_MODEL, None),
    );
    root
}

/// Adds the player variant to [`helmet_fixture`], then compiles `entries` over it and returns
/// each iron helmet definition with its model's width.
fn compiled_helmets(entries: &[(&str, &[u8])]) -> BTreeMap<String, Option<f32>> {
    let root = helmet_fixture();
    write(
        root.path(),
        "models/entity/player_helmet.json",
        &named_model(PLAYER_MODEL, 1),
    );
    write(
        root.path(),
        "attachables/iron_helmet.player.json",
        &helmet(
            "minecraft:iron_helmet.player",
            PLAYER_MODEL,
            Some(PLAYER_CONDITION),
        ),
    );
    let vanilla = pack_entity_compiler::compile_vanilla_entity_refs(root.path()).unwrap();
    let view = LayeredPackView::new(crate::test_support::stack(entries));
    let compiled = pack_entity_compiler::compile_actor_pack(collect_files(
        &view,
        Some(&vanilla),
        Some(root.path()),
    ))
    .unwrap()
    .unwrap();
    compiled
        .equipment_bindings
        .iter()
        .filter(|binding| binding.identifier.as_ref() == "minecraft:iron_helmet")
        .map(|binding| {
            let width = compiled
                .entities
                .geometries
                .iter()
                .find(|geometry| geometry.identifier == binding.geometry.identifier)
                .map(|geometry| geometry.bones[0].cubes[0].size[0].get());
            (binding.attachable_identifier().to_owned(), width)
        })
        .collect()
}

#[test]
fn authored_attachables_replace_only_the_installed_variants_of_their_wearers() {
    const ADULT: &str = "minecraft:iron_helmet";
    const BABY: &str = "minecraft:iron_helmet.baby";
    const PLAYER: &str = "minecraft:iron_helmet.player";
    let models = [ADULT_MODEL, BABY_MODEL, PLAYER_MODEL].map(|name| named_model(name, 3));
    let server_model = named_model("geometry.fixture.server", 5);
    let cases: [(&str, Option<&str>, &[&str]); 9] = [
        // Players only, under the installed identifier or the pack's own.
        (PLAYER, Some(PLAYER_CONDITION), &[ADULT, BABY]),
        ("custom:helmet", Some(PLAYER_CONDITION), &[ADULT, BABY]),
        (
            "custom:helmet",
            Some("q.owner_identifier=='minecraft:player'"),
            &[ADULT, BABY],
        ),
        // Mobs only.
        (
            "custom:helmet",
            Some("query.owner_identifier != 'minecraft:player'"),
            &[PLAYER],
        ),
        (
            "custom:helmet",
            Some("q.owner_identifier == 'minecraft:zombie'"),
            &[PLAYER],
        ),
        // Every wearer, or a condition on more than the owner.
        (ADULT, None, &[]),
        ("custom:helmet", Some("1"), &[]),
        (
            "custom:helmet",
            Some("q.owner_identifier == 'minecraft:player' || q.is_baby"),
            &[],
        ),
        (
            "custom:helmet",
            Some("q.owner_identifier == 'minecraft:player' && q.is_sneaking"),
            &[],
        ),
    ];
    for (identifier, condition, kept) in cases {
        let server = helmet(identifier, "geometry.fixture.server", condition);
        let helmets = compiled_helmets(&[
            ("attachables/server.json", &server),
            ("models/entity/server.json", &server_model),
            ("models/entity/adult.json", &models[0]),
            ("models/entity/baby.json", &models[1]),
            ("models/entity/player.json", &models[2]),
        ]);
        let expected = kept
            .iter()
            .map(|kept| ((*kept).to_owned(), Some(3.0)))
            .chain([(identifier.to_owned(), Some(5.0))])
            .collect::<BTreeMap<_, _>>();
        assert_eq!(helmets, expected, "{identifier} for {condition:?}");
    }
}

#[test]
fn player_only_attachable_leaves_unchanged_variants_to_startup() {
    let server = helmet(
        "custom:helmet",
        "geometry.fixture.server",
        Some(PLAYER_CONDITION),
    );
    let helmets = compiled_helmets(&[
        ("attachables/server.json", &server),
        (
            "models/entity/server.json",
            &named_model("geometry.fixture.server", 5),
        ),
    ]);
    assert_eq!(
        helmets,
        BTreeMap::from([("custom:helmet".to_owned(), Some(5.0))])
    );
}

#[test]
fn baby_armour_geometry_override_collects_the_completed_baby_branch() {
    let root = helmet_fixture();
    let vanilla = pack_entity_compiler::compile_vanilla_entity_refs(root.path()).unwrap();
    let replacement = named_model(BABY_MODEL, 3);
    let view = LayeredPackView::new(crate::test_support::stack(&[(
        "models/entity/replacement.json",
        replacement.as_slice(),
    )]));
    let compiled = pack_entity_compiler::compile_actor_pack(collect_files(
        &view,
        Some(&vanilla),
        Some(root.path()),
    ))
    .unwrap()
    .unwrap();
    let baby = compiled
        .equipment_bindings
        .iter()
        .find(|binding| binding.attachable_identifier() == "minecraft:iron_helmet.baby")
        .expect("a baby geometry override rebinds the completed baby branch");
    assert_eq!(baby.geometry.identifier.as_ref(), BABY_MODEL);
    let selected = compiled
        .entities
        .geometries
        .iter()
        .find(|geometry| geometry.identifier.as_ref() == BABY_MODEL)
        .unwrap();
    assert_eq!(selected.bones[0].cubes[0].size[0].get(), 3.0);
}

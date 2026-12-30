//! A real session equipment catalog over the crowd's independent startup definitions.
use super::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const SHIELD: &str = assets::gui_item::SHIELD_IDENTIFIER;

/// The helmet selects a trim, the shield uses the sword's shape, and only the
/// server controller can read frame time. All pixels are original fixture artwork.
fn install(arena: &mut Arena, clocked: bool) {
    let mut files = pack_files();
    let controller = "controller.render.worn";
    let mut controllers: Value = serde_json::from_slice(&files[2].1).unwrap();
    let worn = &mut controllers["render_controllers"][controller];
    if clocked {
        worn["overlay_color"] = json!({"r":"query.frame_alpha","g":0,"b":0,"a":1});
    }
    let mut helmet = worn.clone();
    helmet["textures"] = json!(["variable.has_trim ? variable.trim_path : Texture.default"]);
    controllers["render_controllers"]["controller.render.trim"] = helmet;
    files[2].1 = serde_json::to_vec(&controllers).unwrap();
    let (_, bytes) = files
        .iter_mut()
        .find(|(name, _)| name.as_ref() == "attachables/0.json")
        .unwrap();
    let mut definition: Value = serde_json::from_slice(bytes).unwrap();
    definition["minecraft:attachable"]["description"]["render_controllers"] =
        json!(["controller.render.trim"]);
    *bytes = serde_json::to_vec(&definition).unwrap();
    let mut shield: Value = serde_json::from_slice(&files.last().unwrap().1).unwrap();
    shield["minecraft:attachable"]["description"]["identifier"] = SHIELD.into();
    files.push((
        "attachables/shield.json".into(),
        serde_json::to_vec(&shield).unwrap(),
    ));
    for (path, color) in [
        (assets::item::shield::pattern_path(""), [255; 4]),
        (
            assets::item::shield::pattern_path("sc"),
            [255, 255, 255, 128],
        ),
        ("textures/trims/sentry".into(), [100, 100, 100, 255]),
        (
            "textures/trims/color_palettes/trim_palette".into(),
            [100, 100, 100, 255],
        ),
        (
            "textures/trims/color_palettes/gold".into(),
            [220, 180, 20, 255],
        ),
    ] {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(64, 32, image::Rgba(color))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        files.push((format!("{path}.png").into(), png.into_inner()));
    }
    let pack = pack_entity_compiler::compile_actor_pack(files)
        .unwrap()
        .unwrap();
    let catalog = Arc::new(
        assets::RuntimeEquipmentCatalog::from_parts(
            pack.identity,
            pack.equipment_bindings,
            pack.equipment_textures,
        )
        .unwrap(),
    );
    let entities = Arc::new(assets::RuntimeEntityAssets::from_compiled(pack.entities).unwrap());
    let (pages, locations) = arena
        .artwork
        .clone()
        .with_equipment_rasters(&EquipmentRuntime::pack_rasters(&catalog));
    arena.artwork = pages;
    let equipment = arena.caches.equipment.as_mut().unwrap();
    equipment.set_show_custom_item_models(true);
    equipment.set_pack_layer(Some((entities, Some(catalog), locations)));
}

/// A shield with an authored stripe over an independently changing base color.
fn shield(base: i32) -> WorldEvent {
    let mut data = b"\xff\xff\x01\x0a\0\0\x03\x04\0Base".to_vec();
    data.extend(base.to_le_bytes());
    data.extend(b"\x09\x08\0Patterns\x0a\x01\0\0\0\x08\x07\0Pattern\x02\0sc");
    data.extend(b"\x03\x05\0Color\x01\0\0\0\0\0");
    data.extend([0; 16]);
    let item = protocol::NetworkItemStack {
        nbt_digest: Sha256::digest(&data).into(),
        extra_data: data.into(),
        ..stack(SHIELD)
    };
    assert_eq!(
        protocol::item_shield_pattern(&item.extra_data)
            .unwrap()
            .layers
            .len(),
        1
    );
    hand_event(PLAYERS, item)
}

/// Only the helmet event changes, keeping the same enchanted stack underneath.
fn armor(pattern: Option<&str>) -> WorldEvent {
    let [mut helmet, chestplate, leggings, boots] = ARMOR.map(enchanted);
    if let Some(pattern) = pattern {
        let trim = render_api::ItemTrim {
            material: "gold".into(),
            pattern: pattern.into(),
        };
        helmet.extra_data = protocol::apply_item_trim(&helmet.extra_data, &trim).unwrap();
        helmet.nbt_digest = Sha256::digest(&helmet.extra_data).into();
    }
    WorldEvent::ArmorEquipment(Box::new(protocol::ArmorEquipmentEvent {
        actor_runtime_id: PLAYERS,
        helmet,
        chestplate,
        leggings,
        boots,
        body: Default::default(),
    }))
}

/// Installs the extra item in the replicated registry before submitting either stack.
fn equipped() -> Arena {
    let mut arena = Arena::new();
    assert!(
        arena
            .stream
            .seed_item_registry(protocol::ItemRegistryEvent {
                entries: protocol::vanilla_item_registry(),
            })
    );
    install(&mut arena, false);
    arena.submit(shield(15));
    arena.submit(armor(Some("sentry")));
    arena
}

#[test]
fn trimmed_pack_armor_and_patterned_shields_replay_with_current_artwork_and_glint() {
    let (mut warm, mut cold) = (equipped(), equipped());
    let sessions = [&warm, &cold].map(|arena| arena.stream.authority().actor_session_id());
    let mut hits = 0;
    for step in 0..8_u8 {
        let alpha = 0.1 + f32::from(step) * 0.02;
        let light = render_model::pack_actor_light(step, 10);
        let glint = render_scene::UiGlintSettings {
            strength: alpha,
            speed: 1.0 - alpha,
        };
        cold.caches.scratch.invalidate_assemblies();
        let expected = cold.draw(alpha, Some(1000), Some(&glint), light);
        let actual = warm.draw(alpha, Some(1000), Some(&glint), light);
        assert_same_draws(&actual, &expected, sessions);
        assert_eq!(warm.state.layer_poses.decoration_indices.len(), 2);
        assert!(expected.replayed.is_empty());
        hits += usize::from(actual.replayed.contains(&PLAYERS));
    }
    assert!(hits > 0);
    for event in [shield(3), armor(None), armor(Some("sentry"))] {
        warm.submit(event);
        assert!(!warm.frame(0.5, Some(1000)).replayed.contains(&PLAYERS));
        assert!(warm.frame(0.5, Some(1000)).replayed.contains(&PLAYERS));
    }
    install(&mut warm, false);
    assert!(warm.frame(0.5, Some(1000)).replayed.is_empty());
    warm.submit(armor(Some("coast")));
    for _ in 0..2 {
        assert!(
            !warm.frame(0.5, Some(1000)).replayed.contains(&PLAYERS),
            "the pack has no coast mask"
        );
    }
}

#[test]
fn clocked_server_controllers_cannot_borrow_the_startup_catalogs_static_proof() {
    let mut arena = equipped();
    install(&mut arena, true);
    let first = arena.frame(0.2, Some(1000));
    let next = arena.frame(0.4, Some(1000));
    assert!(next.work.held > 0);
    assert!(next.replayed.is_empty());
    let overlay = |frame: &Frame| {
        frame
            .batch
            .submissions
            .iter()
            .find(|draw| {
                draw.input.identity.runtime_id == PLAYERS
                    && draw.input.identity.layer == LAYER_MAIN_HAND
            })
            .unwrap()
            .overlay_rgba8
    };
    assert_ne!(overlay(&first), overlay(&next));
}

//! Live attachables retain their own controller visibility and animated bones.
use super::*;

/// Supplies two independently animated cubes on a bound item root.
fn animated_item() -> Vec<(Box<str>, Vec<u8>)> {
    [
        ("attachables/tool.json", serde_json::json!({"format_version":"1.10.0","minecraft:attachable":{"description":{
            "identifier":"fixture:tool", "materials":{"default":"entity_alphatest"},
            "textures":{"default":"textures/entity/fixture"}, "geometry":{"default":"geometry.tool"},
            "animations":{"pose":"animation.tool"}, "scripts":{"animate":["pose"]},
            "render_controllers":[{"controller.render.tool":"query.is_in_ui && (context.owning_entity->query.mark_variant) != 4"}]
        }}})),
        ("models/tool.json", serde_json::json!({"format_version":"1.16.0","minecraft:geometry":[{
            "description":{"identifier":"geometry.tool","texture_width":16,"texture_height":16},
            "bones":[{"name":"root","binding":"q.item_slot_to_bone_name(c.item_slot)","pivot":[0,0,0],
                "cubes":[{"origin":[0,0,0],"size":[3,3,3],"uv":[0,0]}]},
                {"name":"tip","parent":"root","pivot":[0,4,0],
                "cubes":[{"origin":[0,4,0],"size":[2,2,2],"uv":[0,0]}]}]
        }]})),
        ("animations/tool.json", serde_json::json!({"format_version":"1.8.0","animations":{"animation.tool":{
            "loop":true,"bones":{"tip":{"rotation":[0,0,"query.life_time * 60"]}}
        }}})),
        ("render_controllers/tool.json", serde_json::json!({"format_version":"1.8.0","render_controllers":{"controller.render.tool":{
            "geometry":"Geometry.default", "materials":[{"*":"Material.default"}], "textures":["Texture.default"]
        }}})),
    ].into_iter().map(|(path, value)| (path.into(), serde_json::to_vec(&value).unwrap())).collect()
}

#[test]
fn live_ui_evaluates_multibone_attachable_and_its_ui_controller() {
    let pack = pack_with_files(false, animated_item());
    let mut stream = tests::player_stream(Arc::clone(&pack.assets), Arc::clone(&pack.assets));
    equip(&mut stream, Some("fixture:tool"));
    let mut ui = presentation(Arc::clone(&pack));
    ui.set_preview_equipment_assets(None, Some(Arc::clone(&pack.assets)));
    ui.set_preview_pack_equipment(pack.equipment.clone());
    ui.set_player_preview_gear([None; 4], Some(("fixture:tool", 0)));
    let (_, before) = draw(&mut ui, &stream, PreviewView::default()).unwrap();
    assert_eq!(triangles(&before), 24, "both animated item bones draw");
    let before_bones = &ui.gui_models.live_equipment.hands[0].as_ref().unwrap()[0]
        .model
        .transforms;
    let before_relative = before_bones[0].inverse() * before_bones[1];
    stream.advance_actor_interpolation_ticks(8);
    let (_, after) = draw(&mut ui, &stream, PreviewView::default()).unwrap();
    assert_eq!(triangles(&after), 24);
    assert_ne!(before, after, "the live item must animate");
    let after_bones = &ui.gui_models.live_equipment.hands[0].as_ref().unwrap()[0]
        .model
        .transforms;
    assert_ne!(
        before_relative,
        after_bones[0].inverse() * after_bones[1],
        "the child animates independently of the player hand"
    );
    variant(&mut stream, 2, 4);
    assert_eq!(
        stream
            .authority()
            .actor(1)
            .unwrap()
            .metadata
            .get(&protocol_ids::ActorDataKey::MarkVariant.wire_value()),
        Some(&protocol::ActorMetadataValue::Int(4))
    );
    let hidden = draw(&mut ui, &stream, PreviewView::default());
    assert!(
        hidden
            .as_ref()
            .is_none_or(|(_, vertices)| triangles(vertices) == 0),
        "inactive draw: triangles {:?}, item layers {:?}",
        hidden.as_ref().map(|(_, v)| triangles(v)),
        ui.gui_models.live_equipment.hands[0].as_ref().map(Vec::len)
    );
    variant(&mut stream, 3, 0);
    assert_eq!(
        triangles(&draw(&mut ui, &stream, PreviewView::default()).unwrap().1),
        24
    );
}

/// Rewrites an authored fixture document before compilation, preserving the runtime path.
pub(super) fn edit_item(
    files: &mut [(Box<str>, Vec<u8>)],
    path: &str,
    edit: impl FnOnce(&mut serde_json::Value),
) {
    let (_, bytes) = files
        .iter_mut()
        .find(|(name, _)| name.as_ref() == path)
        .unwrap();
    let mut document = serde_json::from_slice(bytes).unwrap();
    edit(&mut document);
    *bytes = serde_json::to_vec(&document).unwrap();
}

#[test]
fn live_attachable_selection_and_animation_inherit_ui_owner_variables() {
    // The player assigns variable.show_item = query.is_in_ui in pre_animation.
    for selection_gate in [false, true] {
        let mut files = animated_item();
        edit_item(&mut files, "attachables/tool.json", |document| {
            let description = &mut document["minecraft:attachable"]["description"];
            if selection_gate {
                description["item"] = serde_json::json!({"fixture:tool":"variable.show_item"});
            }
            description["render_controllers"] =
                serde_json::json!([{"controller.render.tool":"variable.show_item"}]);
        });
        let pack = pack_with_files(false, files);
        let mut stream = tests::player_stream(Arc::clone(&pack.assets), Arc::clone(&pack.assets));
        equip(&mut stream, Some("fixture:tool"));
        let mut ui = presentation(Arc::clone(&pack));
        ui.set_preview_equipment_assets(None, Some(Arc::clone(&pack.assets)));
        ui.set_preview_pack_equipment(pack.equipment.clone());
        ui.set_player_preview_gear([None; 4], Some(("fixture:tool", 0)));
        let (_, vertices) = draw(&mut ui, &stream, PreviewView::default()).unwrap();
        assert_eq!(
            triangles(&vertices),
            24,
            "UI variable admits both animated item bones; selection gate {selection_gate}"
        );
        assert_eq!(
            ui.gui_models.live_equipment.hands[0]
                .as_ref()
                .unwrap()
                .len(),
            1
        );
    }
}

#[test]
fn failed_live_attachable_falls_back_but_inactive_controller_stays_empty() {
    for failure in ["artwork", "evaluation", "inactive"] {
        let mut files = animated_item();
        edit_item(&mut files, "attachables/tool.json", |document| {
            let description = &mut document["minecraft:attachable"]["description"];
            description["textures"]["missing"] = "textures/entity/missing".into();
            if failure == "evaluation" {
                description["scripts"]["pre_animation"] =
                    serde_json::json!(["loop(10000, { variable.work = variable.work + 1; });"]);
            }
            if failure == "inactive" {
                description["render_controllers"] =
                    serde_json::json!([{"controller.render.tool":"0"}]);
            }
        });
        if failure == "artwork" {
            edit_item(&mut files, "render_controllers/tool.json", |document| {
                document["render_controllers"]["controller.render.tool"]["textures"] =
                    serde_json::json!(["query.is_in_ui ? Texture.missing : Texture.default"]);
            });
        }
        let pack = pack_with_files(false, files);
        let mut stream = tests::player_stream(Arc::clone(&pack.assets), Arc::clone(&pack.assets));
        equip(&mut stream, Some("fixture:tool"));
        let mut ui = presentation(Arc::clone(&pack));
        // The ordinary held cube is still available if the admitted attachable cannot evaluate.
        let fallback = ui
            .gui_models
            .sources
            .held
            .remove("minecraft:stone")
            .unwrap();
        ui.gui_models
            .sources
            .held
            .insert("fixture:tool".into(), fallback);
        ui.set_preview_equipment_assets(None, Some(Arc::clone(&pack.assets)));
        ui.set_preview_pack_equipment(pack.equipment.clone());
        ui.set_player_preview_gear([None; 4], Some(("fixture:tool", 0)));
        let drawn = draw(&mut ui, &stream, PreviewView::default());
        let layers = &ui.gui_models.live_equipment.hands[0];
        if failure == "inactive" {
            assert!(layers.as_ref().is_some_and(Vec::is_empty));
            assert!(drawn.is_none_or(|(_, vertices)| triangles(&vertices) == 0));
        } else {
            assert!(
                layers.is_none(),
                "{failure} must allow the ordinary held model"
            );
            assert_eq!(triangles(&drawn.unwrap().1), 12, "{failure} fallback cube");
        }
    }
}

/// Draws `fixture:tool` held in the main hand with every binding set to `category` and the
/// session's `minecraft:wearable` slot set to `wearable`. Returns whether its attachable drew
/// live, and the drawn triangle count.
fn draw_held_attachable(
    category: assets::EquipmentCategory,
    wearable: Option<&str>,
) -> (bool, usize) {
    let pack = pack_with_files(false, animated_item());
    let catalog = pack.equipment.as_ref().unwrap();
    let mut bindings = catalog.bindings().to_vec();
    for binding in &mut bindings {
        binding.category = category;
    }
    let equipment = Arc::new(
        assets::RuntimeEquipmentCatalog::from_parts([1; 32], bindings, catalog.textures().to_vec())
            .unwrap(),
    );
    let mut stream = tests::player_stream(Arc::clone(&pack.assets), Arc::clone(&pack.assets));
    equip(&mut stream, Some("fixture:tool"));
    let mut ui = presentation(Arc::clone(&pack));
    let fallback = ui
        .gui_models
        .sources
        .held
        .remove("minecraft:stone")
        .unwrap();
    ui.gui_models
        .sources
        .held
        .insert("fixture:tool".into(), fallback);
    let items = Arc::new(
        crate::ui_runtime::item_facts::SessionItemComponents::from_iter(wearable.map(|slot| {
            (
                Arc::from("fixture:tool"),
                protocol::ItemComponents {
                    wearable_slot: Some(Arc::from(slot)),
                    ..protocol::ItemComponents::default()
                },
            )
        })),
    );
    ui.gui_models.trim_icons.observe_session_items(Some(&items));
    ui.set_preview_equipment_assets(None, Some(Arc::clone(&pack.assets)));
    ui.set_preview_pack_equipment(Some(equipment));
    ui.set_player_preview_gear([None; 4], Some(("fixture:tool", 0)));
    let (_, vertices) = draw(&mut ui, &stream, PreviewView::default()).unwrap();
    let layers = &ui.gui_models.live_equipment.hands[0];
    if let Some(layers) = layers {
        assert_eq!(layers.len(), 1, "{category:?}");
    }
    (layers.is_some(), triangles(&vertices))
}

#[test]
fn held_worn_only_attachable_draws_the_ordinary_held_model() {
    for (category, live) in [
        (
            assets::EquipmentCategory::Armor {
                slot: assets::ArmorSlot::Helmet,
            },
            false,
        ),
        (assets::EquipmentCategory::Elytra, false),
        (assets::EquipmentCategory::Body, false),
        (
            assets::EquipmentCategory::ArmorAndHeld {
                slot: assets::ArmorSlot::Helmet,
            },
            true,
        ),
        (assets::EquipmentCategory::Held, true),
    ] {
        let (drew_live, triangles) = draw_held_attachable(category, None);
        assert_eq!(drew_live, live, "{category:?}");
        let expected = if live { 24 } else { 12 };
        assert_eq!(
            triangles, expected,
            "{category:?} attachable bones or held cube"
        );
    }
}

#[test]
fn held_custom_wearable_draws_the_ordinary_held_model() {
    // A declared armor slot makes a held binding armor, as the world renderer routes it.
    let held = assets::EquipmentCategory::Held;
    assert_eq!(
        draw_held_attachable(held, Some("slot.armor.head")),
        (false, 12)
    );
    // A wearable outside the armor slots keeps the held binding live.
    assert_eq!(
        draw_held_attachable(held, Some("slot.weapon.offhand")),
        (true, 24)
    );
}

/// Held artwork and server sheets that fill their allowance publish together in either order, and
/// neither keeps a later rebuild out of the published catalog.
#[test]
fn held_artwork_and_full_server_sheets_publish_together() {
    use super::super::super::test_support::{fill_native_sheets, native_sheets_published};
    let mut files = animated_item();
    edit_item(&mut files, "attachables/tool.json", |document| {
        document["minecraft:attachable"]["description"]["textures"]["default"] =
            serde_json::json!("textures/entity/large");
    });
    let mut large = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(1024, 1024, image::Rgba([20, 200, 150, 255]))
        .write_to(&mut large, image::ImageFormat::Png)
        .unwrap();
    files.push(("textures/entity/large.png".into(), large.into_inner()));
    let pack = pack_with_files(false, files);
    let mut stream = tests::player_stream(Arc::clone(&pack.assets), Arc::clone(&pack.assets));
    equip(&mut stream, Some("fixture:tool"));
    for sheets_first in [true, false] {
        let mut ui = presentation(Arc::clone(&pack));
        enable_empty_json_ui(&mut ui);
        ui.set_preview_equipment_assets(None, Some(Arc::clone(&pack.assets)));
        ui.set_preview_pack_equipment(pack.equipment.clone());
        ui.set_player_preview_gear([None; 4], Some(("fixture:tool", 0)));
        if sheets_first {
            fill_native_sheets(&mut ui);
        }
        ui.capture_hud_player(Some(stream.authority().local_player_ui()), false);
        if !sheets_first {
            assert!(!ui.gui_models.live_equipment.pages.is_empty());
            fill_native_sheets(&mut ui);
            ui.capture_hud_player(Some(stream.authority().local_player_ui()), false);
        }
        assert!(native_sheets_published(&ui));
        assert!(!ui.gui_models.live_equipment.pages.is_empty());
        let before = Arc::clone(&ui.images.textures);
        ui.set_player_preview_skin(Some(&[90; 64 * 64 * 4]), Default::default());
        ui.rebuild_dynamic_textures();
        assert_ne!(
            ui.images.textures.identity(),
            before.identity(),
            "a later rebuild publishes the new skin; sheets first {sheets_first}"
        );
    }
}

/// Enables a JSON-UI engine without screens, whose server sheets the catalog publishes.
fn enable_empty_json_ui(ui: &mut UiPresentationRuntime) {
    let files = [
        ("ui/_global_variables.json", "{}"),
        ("ui/_ui_defs.json", r#"{"ui_defs":[]}"#),
    ]
    .map(|(path, text)| assets::UiFile {
        path: path.into(),
        bytes: text.as_bytes().into(),
    });
    let page = assets::UiAtlasPage {
        width: 1,
        height: 1,
        rgba8: vec![255; 4].into(),
    };
    let encoded = assets::encode_ui_catalog([1; 32], &[page], &[], &[], &files).unwrap();
    ui.enable_json_ui_inline(Arc::new(assets::RuntimeUiAssets::decode(&encoded).unwrap()))
        .unwrap();
}

#[test]
fn hud_draws_each_active_attachable_pass_instead_of_the_ordinary_item() {
    let mut files = animated_item();
    edit_item(&mut files, "attachables/tool.json", |document| {
        let description = &mut document["minecraft:attachable"]["description"];
        description["render_controllers"] = serde_json::json!([
            {"controller.render.tool":"query.is_in_ui && !context.is_first_person && (context.owning_entity->query.mark_variant) != 4"},
            {"controller.render.detail":"query.is_in_ui && (context.owning_entity->query.mark_variant) != 4"}
        ]);
    });
    edit_item(&mut files, "render_controllers/tool.json", |document| {
        let controllers = &mut document["render_controllers"];
        controllers["controller.render.detail"] = controllers["controller.render.tool"].clone();
        controllers["controller.render.detail"]["part_visibility"] =
            serde_json::json!([{"tip":false}]);
    });
    let pack = pack_with_files(false, files);
    let mut stream = tests::player_stream(Arc::clone(&pack.assets), Arc::clone(&pack.assets));
    equip(&mut stream, Some("fixture:tool"));
    let mut ui = presentation(Arc::clone(&pack));
    ui.set_preview_equipment_assets(None, Some(Arc::clone(&pack.assets)));
    ui.set_preview_pack_equipment(pack.equipment.clone());
    let fallback = ui
        .gui_models
        .sources
        .held
        .remove("minecraft:stone")
        .unwrap();
    ui.gui_models
        .sources
        .held
        .insert("fixture:tool".into(), fallback);
    ui.set_player_preview_gear([None; 4], None);
    let bare = triangles(&draw(&mut ui, &stream, PreviewView::Hud).unwrap().1);
    ui.set_player_preview_gear([None; 4], Some(("fixture:tool", 0)));
    for (sequence, mark, extra) in [(2, 0, 36), (3, 4, 0), (4, 3, 0)] {
        variant(&mut stream, sequence, mark);
        let (mesh, vertices) = draw(&mut ui, &stream, PreviewView::Hud).unwrap();
        assert_eq!(triangles(&vertices), bare + extra, "variant {mark}");
        assert!(mesh.batches().iter().all(|batch| batch.texture_page != 0));
    }
}

#[test]
fn hud_draws_bound_items_on_their_distinct_animated_hand_bones() {
    let pack = pack_with_files(false, animated_item());
    let mut stream = tests::player_stream(Arc::clone(&pack.assets), Arc::clone(&pack.assets));
    stream.sync_local_player_pose(&client_world::LocalPlayerFeed {
        main_hand: Some("fixture:tool".into()),
        off_hand: Some("fixture:tool".into()),
        first_person: true,
        ..super::super::cape_tests::feed()
    });
    stream.advance_actor_interpolation_ticks(2);
    let mut ui = presentation(Arc::clone(&pack));
    ui.set_preview_equipment_assets(None, Some(Arc::clone(&pack.assets)));
    ui.set_preview_pack_equipment(pack.equipment.clone());
    ui.set_player_preview_gear([None; 4], None);
    let bare = triangles(&draw(&mut ui, &stream, PreviewView::Hud).unwrap().1);
    ui.set_player_preview_gear([None; 4], Some(("fixture:tool", 0)));
    let hands = &mut ui.preview.player_preview_gear.hands;
    hands[1] = hands[0].clone();
    let (_, vertices) = draw(&mut ui, &stream, PreviewView::Hud).unwrap();
    assert_eq!(triangles(&vertices), bare + 48);
    let live = &ui.gui_models.live_player;
    let local = [0, 1].map(|hand| {
        let model = &ui.gui_models.live_equipment.hands[hand].as_ref().unwrap()[0].model;
        let parent = live.frame * render_matrix(&live.hands[hand].unwrap()).unwrap();
        let scale = if hand == 0 { 1.5 } else { 1.0 };
        (parent * Affine3A::from_scale(Vec3::splat(scale))).inverse() * model.transforms[0]
    });
    assert!(
        local[0].abs_diff_eq(local[1], 1e-5),
        "both roots have the same hand-local pose"
    );
}

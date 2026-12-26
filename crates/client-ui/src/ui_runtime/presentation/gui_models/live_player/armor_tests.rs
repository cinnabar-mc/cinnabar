//! A worn piece with its own attachable model draws that model on the captured actor, as it does
//! in the world. Stock armor keeps the humanoid boxes.
use super::elytra::{WING_TRIANGLES, elytra, fixture_with};
use super::equipment::edit_item;
use super::*;

const HELMET: &str = "minecraft:iron_helmet";
const SHELL: [u8; 4] = [60, 120, 220, 255];
const DYE: [u8; 3] = [192, 64, 32];
/// The humanoid helmet box.
const BOX_TRIANGLES: usize = 12;
/// The custom helmet's shell and horn.
const HELMET_TRIANGLES: usize = 24;
const VISOR_BONE: u32 = 2;
/// The inventory player looks aside, which turns its head and everything on it.
const VIEWS: [PreviewView; 2] = [
    PreviewView::Hud,
    PreviewView::Live {
        offset: [30.0, -20.0],
    },
];

/// An original helmet for `item`: a shell, a horn standing on it and a visor its controller hides.
fn helmet(item: &str) -> Vec<(Box<str>, Vec<u8>)> {
    let mut files: Vec<(Box<str>, Vec<u8>)> = [
        ("attachables/shell.json", serde_json::json!({"format_version":"1.10.0","minecraft:attachable":{"description":{
            "identifier":item,"materials":{"default":"entity_alphatest"},
            "textures":{"default":"textures/models/shell"},"geometry":{"default":"geometry.shell"},
            "render_controllers":["controller.render.shell"]
        }}})),
        ("models/entity/shell.json", serde_json::json!({"format_version":"1.12.0","minecraft:geometry":[{
            "description":{"identifier":"geometry.shell","texture_width":64,"texture_height":32},
            "bones":[
                {"name":"head","pivot":[0,24,0],"cubes":[{"origin":[-5,23,-5],"size":[10,10,10],"uv":[0,0]}]},
                {"name":"horn","parent":"head","pivot":[4,33,0],"cubes":[{"origin":[4,33,-1],"size":[2,6,2],"uv":[0,0]}]},
                {"name":"visor","parent":"head","pivot":[0,28,-5],"cubes":[{"origin":[-4,26,-7],"size":[8,4,2],"uv":[0,0]}]}
            ]
        }]})),
        ("render_controllers/shell.json", serde_json::json!({"format_version":"1.8.0","render_controllers":{
            "controller.render.shell":{"geometry":"Geometry.default","textures":["Texture.default"],
                "materials":[{"*":"Material.default"}],"part_visibility":[{"visor":false}]}
        }})),
    ]
    .into_iter()
    .map(|(path, value)| (path.into(), serde_json::to_vec(&value).unwrap()))
    .collect();
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(64, 32, image::Rgba(SHELL))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    files.push(("textures/models/shell.png".into(), png.into_inner()));
    files
}

/// Wears `items`, helmet to boots, with nothing in hand.
fn wear(ui: &mut UiPresentationRuntime, items: [Option<&str>; 4]) {
    ui.set_player_preview_gear(items.map(|item| item.map(|item| (item, None))), None);
}

/// Sets the armor slot the session's items declare for `item`.
fn declare_slot(ui: &mut UiPresentationRuntime, item: &str, slot: Option<&str>) {
    let items = crate::ui_runtime::item_facts::SessionItemComponents::from_iter(slot.map(|slot| {
        (
            Arc::from(item),
            protocol::ItemComponents {
                wearable_slot: Some(Arc::from(slot)),
                ..protocol::ItemComponents::default()
            },
        )
    }));
    ui.gui_models
        .trim_icons
        .observe_session_items(Some(&Arc::new(items)));
}

/// Faces the captured player draws in `view`.
fn faces(
    ui: &mut UiPresentationRuntime,
    stream: &chunk_pipeline::WorldStream,
    view: PreviewView,
) -> usize {
    draw(ui, stream, view).map_or(0, |(_, drawn)| triangles(&drawn))
}

#[test]
fn custom_helmet_draws_its_own_model_on_the_posed_head() {
    for view in VIEWS {
        let (mut ui, stream) = fixture_with(helmet(HELMET));
        let bare = faces(&mut ui, &stream, view);
        wear(&mut ui, [Some(HELMET), None, None, None]);
        let (mesh, drawn) = draw(&mut ui, &stream, view).unwrap();
        assert_eq!(
            triangles(&drawn),
            bare + HELMET_TRIANGLES,
            "{view:?} draws the shell and horn, not a helmet box or the hidden visor"
        );
        let Some([layer]) = ui.gui_models.live_equipment.armor[0].as_deref() else {
            panic!("{view:?} draws the helmet as one layer");
        };
        let page = layer.icon.page;
        assert_eq!(
            ui.images.textures.pages()[usize::from(page)].pixels()[..4],
            SHELL
        );
        let batch = mesh
            .batches()
            .iter()
            .find(|batch| batch.texture_page == page)
            .expect("the helmet draws its own texture");
        assert_eq!(
            batch.alpha_cutoff,
            Some(assets::ENTITY_ALPHA_TEST_THRESHOLD)
        );

        let live = &ui.gui_models.live_player;
        let projection = player_preview::Rig::new(Default::default(), view, 0.0, [false; 2]);
        let turn = if view == PreviewView::Hud {
            Affine3A::IDENTITY
        } else {
            let (pitch, yaw) = projection.head_look();
            live.head_turn(pitch, yaw).unwrap()
        };
        let head = turn * live.frame * render_matrix(&live.head_bone.unwrap()).unwrap();
        let geometry = layer.model.geometry.as_ref().unwrap();
        let pivot = Vec3::from_array(geometry.bone_pivots[0]);
        let vertices = &drawn[batch.index_range.start as usize..batch.index_range.end as usize];
        assert_eq!(vertices.len(), geometry.vertices.len());
        for (actual, source) in vertices.iter().zip(geometry.vertices.iter()) {
            if source.bone_index == VISOR_BONE {
                continue;
            }
            let expected = projection.project(render_model::ActorVertex {
                position: head
                    .transform_point3(Vec3::from_array(source.position) - pivot)
                    .to_array(),
                uv: source.uv,
                part: 6,
            });
            let extent = glam::Vec2::new(
                player_preview::PREVIEW_WIDTH as f32,
                player_preview::PREVIEW_HEIGHT as f32,
            );
            let expected = glam::Vec2::from_array(expected.screen) / extent;
            let actual = glam::Vec2::from_array(actual.position);
            assert!(
                actual.abs_diff_eq(expected, 1e-4),
                "{view:?} bone {}: {actual} instead of {expected}",
                source.bone_index
            );
        }
    }
}

/// Neither a startup definition nor a pack one that names the stock model has its own to draw.
#[test]
fn stock_armor_keeps_the_helmet_box() {
    const BOX_PAGE: u16 = 100;
    let mut stock_model = helmet(HELMET);
    stock_model.retain(|(path, _)| path.as_ref() != "models/entity/shell.json");
    edit_item(&mut stock_model, "attachables/shell.json", |document| {
        document["minecraft:attachable"]["description"]["geometry"]["default"] =
            "geometry.humanoid.armor.helmet".into();
    });
    for view in VIEWS {
        let startup = pack_with_files(false, helmet(HELMET));
        let mut stream =
            tests::player_stream(Arc::clone(&startup.assets), Arc::clone(&startup.assets));
        equip(&mut stream, None);
        let mut ui = presentation(Arc::clone(&startup));
        let catalog = startup.equipment.clone().unwrap();
        let texture = catalog.texture("textures/models/shell").unwrap();
        ui.gui_models.sources.textures.insert(
            super::super::super::atlas::key([texture.width, texture.height], &texture.rgba8),
            IconRef {
                color_mask: None,
                page: BOX_PAGE,
                uv: [0, 0, texture.width, texture.height],
                glint: false,
            },
        );
        ui.set_preview_equipment_assets(Some(Arc::clone(&startup.assets)), None);
        ui.set_equipment_catalog(Some(Arc::clone(&catalog)));
        wear(&mut ui, [None; 4]);
        let bare = faces(&mut ui, &stream, view);
        wear(&mut ui, [Some(HELMET), None, None, None]);
        assert!(
            ui.preview
                .player_preview_gear
                .models
                .iter()
                .all(Option::is_none)
        );
        let (mesh, drawn) = draw(&mut ui, &stream, view).unwrap();
        assert_eq!(triangles(&drawn), bare + BOX_TRIANGLES, "{view:?} startup");
        assert!(
            mesh.batches()
                .iter()
                .any(|batch| batch.texture_page == BOX_PAGE)
        );

        let (mut ui, stream) = fixture_with(stock_model.clone());
        let bare = faces(&mut ui, &stream, view);
        wear(&mut ui, [Some(HELMET), None, None, None]);
        assert_eq!(
            faces(&mut ui, &stream, view),
            bare + BOX_TRIANGLES,
            "{view:?} pack art on the stock model"
        );
        assert!(ui.gui_models.live_equipment.armor[0].is_none());
    }
}

#[test]
fn swapping_pieces_redraws_only_what_is_worn_beside_an_elytra() {
    const ELYTRA: &str = assets::facts::ELYTRA_IDENTIFIER;
    let mut files = helmet(HELMET);
    files.extend(elytra());
    for view in VIEWS {
        let (mut ui, stream) = fixture_with(files.clone());
        let bare = faces(&mut ui, &stream, view);
        for (helmet, chest, added) in [
            (Some(HELMET), None, HELMET_TRIANGLES),
            (
                Some(HELMET),
                Some(ELYTRA),
                HELMET_TRIANGLES + WING_TRIANGLES,
            ),
            (None, Some(ELYTRA), WING_TRIANGLES),
            (None, None, 0),
            (Some(HELMET), None, HELMET_TRIANGLES),
        ] {
            wear(&mut ui, [helmet, chest, None, None]);
            assert_eq!(
                faces(&mut ui, &stream, view),
                bare + added,
                "{view:?} wearing {helmet:?} and {chest:?}"
            );
        }
    }
}

/// A helmet its controllers hide stays hidden; one whose scripts fail still shows as armor.
#[test]
fn hidden_custom_armor_draws_nothing_and_failed_armor_keeps_the_box() {
    for (key, value, added) in [
        (
            "render_controllers",
            serde_json::json!([{"controller.render.shell":"0"}]),
            0,
        ),
        (
            "scripts",
            serde_json::json!({"pre_animation":["loop(10000, { variable.work = variable.work + 1; });"]}),
            BOX_TRIANGLES,
        ),
    ] {
        let mut files = helmet(HELMET);
        edit_item(&mut files, "attachables/shell.json", |document| {
            document["minecraft:attachable"]["description"][key] = value;
        });
        let (mut ui, stream) = fixture_with(files);
        let bare = faces(&mut ui, &stream, PreviewView::Hud);
        wear(&mut ui, [Some(HELMET), None, None, None]);
        assert_eq!(
            faces(&mut ui, &stream, PreviewView::Hud),
            bare + added,
            "{key}"
        );
    }
}

/// A server item is worn in whichever slot holds it, or as armor of the slot it declares.
#[test]
fn custom_items_draw_their_model_with_or_without_a_declared_slot() {
    const ITEM: &str = "fixture:shell";
    for declared in [None, Some("slot.armor.head")] {
        let (mut ui, stream) = fixture_with(helmet(ITEM));
        declare_slot(&mut ui, ITEM, declared);
        let bare = faces(&mut ui, &stream, PreviewView::Hud);
        wear(&mut ui, [Some(ITEM), None, None, None]);
        assert_eq!(
            faces(&mut ui, &stream, PreviewView::Hud),
            bare + HELMET_TRIANGLES,
            "{declared:?}"
        );
    }
}

/// An item without a worn slot animates the bones it shares with the body, which declared armor
/// leaves on the body.
#[test]
fn only_slotless_items_animate_the_bones_they_share_with_the_body() {
    const ITEM: &str = "fixture:shell";
    let mut files = helmet(ITEM);
    edit_item(&mut files, "attachables/shell.json", |document| {
        let description = &mut document["minecraft:attachable"]["description"];
        description["animations"] = serde_json::json!({"lift":"animation.shell.lift"});
        description["scripts"] = serde_json::json!({"animate":["lift"]});
    });
    files.push((
        "animations/shell.json".into(),
        br#"{"format_version":"1.8.0","animations":{"animation.shell.lift":{"loop":true,"bones":{"head":{"position":[0,4,0]}}}}}"#
            .to_vec(),
    ));
    for (declared, lift) in [(None, 4.0), (Some("slot.armor.head"), 0.0)] {
        let (mut ui, stream) = fixture_with(files.clone());
        declare_slot(&mut ui, ITEM, declared);
        wear(&mut ui, [Some(ITEM), None, None, None]);
        draw(&mut ui, &stream, PreviewView::Hud).unwrap();
        let live = &ui.gui_models.live_player;
        let head = live.frame * render_matrix(&live.head_bone.unwrap()).unwrap();
        let shell = &ui.gui_models.live_equipment.armor[0].as_ref().unwrap()[0].model;
        let pivot = Vec3::from_array(shell.geometry.as_ref().unwrap().bone_pivots[0]);
        let origin = (head.inverse() * shell.transforms[0]).transform_point3(pivot);
        let expected = Vec3::Y * lift / 16.0;
        assert!(
            origin.abs_diff_eq(expected, 1e-4),
            "{declared:?}: {origin} instead of {expected}"
        );
    }
}

/// Armor too large for any frame falls back to its box, never to an empty preview.
#[test]
fn oversized_custom_armor_falls_back_to_the_helmet_box() {
    for view in VIEWS {
        let (mut ui, stream) = fixture_with(helmet(HELMET));
        let bare = faces(&mut ui, &stream, view);
        wear(&mut ui, [Some(HELMET), None, None, None]);
        draw(&mut ui, &stream, view).unwrap();
        let layers = ui.gui_models.live_equipment.armor[0].as_mut().unwrap();
        let geometry = layers[0].model.geometry.as_mut().unwrap();
        geometry.vertices = geometry
            .vertices
            .iter()
            .copied()
            .cycle()
            .take((ui::UiLimits::MAX_UI_VERTICES / 3 + 1) * 3)
            .collect();
        let (mesh, drawn) = draw_captured(&mut ui, view).unwrap();
        assert_eq!(triangles(&drawn), bare + BOX_TRIANGLES, "{view:?}");
        let (repeated, _) = draw_captured(&mut ui, view).unwrap();
        assert!(
            Arc::ptr_eq(&mesh, &repeated),
            "{view:?} keeps the fallback mesh resident"
        );
    }
}

/// A material without the overlay keeps its own colors while its wearer flashes hurt.
#[test]
fn hurt_tint_skips_armor_whose_material_takes_no_overlay() {
    const HURT: [f32; 4] = [1.0, 0.0, 0.0, 0.25];
    for (material, overlay) in [("entity_alphatest", HURT), ("plain_shell", [0.0; 4])] {
        let mut files = helmet(HELMET);
        edit_item(&mut files, "attachables/shell.json", |document| {
            document["minecraft:attachable"]["description"]["materials"]["default"] =
                material.into();
        });
        files.push((
            "materials/shell.material".into(),
            br#"{"materials":{"version":"1.0.0","plain_shell:entity_alphatest":{"-defines":["USE_OVERLAY"]}}}"#
                .to_vec(),
        ));
        let (mut ui, mut stream) = fixture_with(files);
        stream
            .submit(
                2,
                protocol::WorldEvent::Actor(protocol::ActorEvent::Status(
                    protocol::ActorStatusEvent {
                        runtime_id: 1,
                        kind: protocol::ActorStatusKind::Hurt,
                        data: 0,
                    },
                )),
            )
            .unwrap();
        wear(&mut ui, [Some(HELMET), None, None, None]);
        let (mesh, drawn) = draw(&mut ui, &stream, PreviewView::Hud).unwrap();
        assert_eq!(ui.gui_models.live_player.overlay_color, HURT);
        let page = ui.gui_models.live_equipment.armor[0].as_ref().unwrap()[0]
            .icon
            .page;
        let batch = mesh
            .batches()
            .iter()
            .find(|batch| batch.texture_page == page)
            .unwrap();
        assert!(
            drawn[batch.index_range.start as usize..batch.index_range.end as usize]
                .iter()
                .all(|vertex| vertex.overlay_color == overlay),
            "{material}"
        );
    }
}

#[test]
fn dyed_custom_armor_masks_its_dye_by_texture_alpha() {
    let mut files = helmet(HELMET);
    edit_item(&mut files, "attachables/shell.json", |document| {
        document["minecraft:attachable"]["description"]["materials"]["default"] =
            "dyed_shell".into();
    });
    files.push((
        "materials/shell.material".into(),
        br#"{"materials":{"version":"1.0.0","dyed_shell:entity_alphatest":{"+defines":["USE_COLOR_MASK"]}}}"#
            .to_vec(),
    ));
    let (mut ui, stream) = fixture_with(files);
    let [red, green, blue] = DYE;
    let dye = u32::from_be_bytes([0, red, green, blue]);
    ui.set_player_preview_gear([Some((HELMET, Some(dye))), None, None, None], None);
    let (mesh, drawn) = draw(&mut ui, &stream, PreviewView::Hud).unwrap();
    let page = ui.gui_models.live_equipment.armor[0].as_ref().unwrap()[0]
        .icon
        .page;
    let batch = mesh
        .batches()
        .iter()
        .find(|batch| batch.texture_page == page)
        .unwrap();
    assert_eq!(batch.alpha_cutoff, Some(1.0 / 255.0));
    for vertex in &drawn[batch.index_range.start as usize..batch.index_range.end as usize] {
        assert_eq!(vertex.color, [red, green, blue, 255]);
        assert_ne!(
            u32::from(vertex.style_flags) & render_model::UI_STYLE_COLOR_MASK,
            0
        );
    }
}

#[test]
fn trimmed_custom_armor_draws_its_composed_texture_on_its_own_model() {
    let mut files = helmet(HELMET);
    edit_item(&mut files, "render_controllers/shell.json", |document| {
        document["render_controllers"]["controller.render.shell"]["textures"] =
            serde_json::json!(["variable.has_trim ? variable.trim_path : Texture.default"]);
    });
    let (mut ui, stream) = fixture_with(files);
    let texture = |identifier: &str, pixel: [u8; 4]| assets::EquipmentTexture {
        identifier: identifier.into(),
        width: 1,
        height: 1,
        rgba8: Arc::from(pixel),
    };
    ui.set_equipment_catalog(Some(Arc::new(
        assets::RuntimeEquipmentCatalog::from_parts(
            [7; 32],
            Vec::new(),
            vec![
                texture("textures/trims/sentry", [100, 100, 100, 255]),
                texture(
                    "textures/trims/color_palettes/trim_palette",
                    [100, 100, 100, 255],
                ),
                texture("textures/trims/color_palettes/gold", [240, 170, 20, 255]),
            ],
        )
        .unwrap(),
    )));
    let bare = faces(&mut ui, &stream, PreviewView::Hud);
    let trim = render_api::ItemTrim {
        material: "gold".into(),
        pattern: "sentry".into(),
    };
    for trim in [None, Some(&trim)] {
        ui.set_preview_gear(
            [Some((HELMET, None, false, trim)), None, None, None],
            [None, None],
            None,
        );
        ui.finish_trim_art();
        let (mesh, drawn) = draw(&mut ui, &stream, PreviewView::Hud).unwrap();
        assert_eq!(triangles(&drawn), bare + HELMET_TRIANGLES, "{trim:?}");
        let own = ui.gui_models.live_equipment.armor[0].as_ref().unwrap()[0]
            .icon
            .page;
        let worn = ui.preview.player_preview_gear.armor[0].as_ref().unwrap();
        let composed = ui.gui_models.trim_icons.region(worn).map(|icon| icon.page);
        assert_eq!(composed.is_some(), trim.is_some());
        let drawn_on = |page: u16| {
            mesh.batches()
                .iter()
                .any(|batch| batch.texture_page == page)
        };
        assert!(drawn_on(composed.unwrap_or(own)), "{trim:?}");
        assert_eq!(drawn_on(own), trim.is_none(), "{trim:?}");
    }
}

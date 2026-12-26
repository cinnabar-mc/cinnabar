//! A worn elytra draws its own wings on the captured body, never the humanoid armor boxes.
use super::*;

const WINGS: [u8; 4] = [200, 40, 40, 255];
/// Two box-shaped wings.
pub(super) const WING_TRIANGLES: usize = 24;
const VIEWS: [PreviewView; 2] = [PreviewView::Hud, PreviewView::Live { offset: [0.0; 2] }];

/// An original elytra with separate folded and sneaking poses, named as the stock one is.
pub(super) fn elytra() -> Vec<(Box<str>, Vec<u8>)> {
    let geometry = assets::ELYTRA_GEOMETRY_IDENTIFIER;
    let wing = |name: &str, x: i32, mirror: bool| {
        serde_json::json!({"name":name,"parent":"body","pivot":[0,24,0],"mirror":mirror,
            "cubes":[{"origin":[x,0,0],"size":[10,20,2],"uv":[22,0]}]})
    };
    let mut files: Vec<(Box<str>, Vec<u8>)> = [
        ("attachables/elytra.json", serde_json::json!({"format_version":"1.10.0","minecraft:attachable":{"description":{
            "identifier":assets::facts::ELYTRA_IDENTIFIER,
            "materials":{"default":"elytra","enchanted":"elytra_glint"},
            "textures":{"default":"textures/models/wings"},"geometry":{"default":geometry},
            "animations":{"controller":"controller.animation.wings","folded":"animation.wings.folded",
                "sneaking":"animation.wings.sneaking"},
            "scripts":{"animate":["controller"]},"render_controllers":["controller.render.wings"]
        }}})),
        ("models/entity/wings.json", serde_json::json!({"format_version":"1.12.0","minecraft:geometry":[{
            "description":{"identifier":geometry,"texture_width":64,"texture_height":32},
            "bones":[{"name":"body","pivot":[0,24,0]}, wing("left_wing", -10, false), wing("right_wing", 0, true)]
        }]})),
        ("animations/wings.json", serde_json::json!({"format_version":"1.8.0","animations":{
            "animation.wings.folded":{"loop":true,"bones":{
                "left_wing":{"position":[4,0,-2],"rotation":[15,0,-13]},
                "right_wing":{"position":[-4,0,-2],"rotation":[15,0,13]}}},
            "animation.wings.sneaking":{"loop":true,"bones":{
                "left_wing":{"position":[4,-3,-2],"rotation":[40,5,-40]},
                "right_wing":{"position":[-4,-3,-2],"rotation":[40,-5,40]}}}
        }})),
        ("animation_controllers/wings.json", serde_json::json!({"format_version":"1.10.0","animation_controllers":{
            "controller.animation.wings":{"initial_state":"folded","states":{
                "folded":{"animations":["folded"],"transitions":[{"sneaking":"query.is_sneaking"}]},
                "sneaking":{"animations":["sneaking"],"transitions":[{"folded":"!query.is_sneaking"}]}
            }}
        }})),
        ("render_controllers/wings.json", serde_json::json!({"format_version":"1.8.0","render_controllers":{
            "controller.render.wings":{"geometry":"Geometry.default","textures":["Texture.default"],
                "materials":[{"*":"variable.is_enchanted ? Material.enchanted : Material.default"}]}
        }})),
    ]
    .into_iter()
    .map(|(path, value)| (path.into(), serde_json::to_vec(&value).unwrap()))
    .collect();
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(64, 32, image::Rgba(WINGS))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    files.push(("textures/models/wings.png".into(), png.into_inner()));
    files
}

/// A captured player whose session pack defines the elytra, wearing nothing yet.
fn fixture() -> (UiPresentationRuntime, chunk_pipeline::WorldStream) {
    fixture_with(elytra())
}

/// A captured player whose session pack holds `files`, wearing nothing yet.
pub(super) fn fixture_with(
    files: Vec<(Box<str>, Vec<u8>)>,
) -> (UiPresentationRuntime, chunk_pipeline::WorldStream) {
    let pack = pack_with_files(false, files);
    let mut stream = tests::player_stream(Arc::clone(&pack.assets), Arc::clone(&pack.assets));
    equip(&mut stream, None);
    let mut ui = presentation(Arc::clone(&pack));
    ui.set_preview_equipment_assets(None, Some(Arc::clone(&pack.assets)));
    ui.set_preview_pack_equipment(pack.equipment.clone());
    ui.set_player_preview_gear([None; 4], None);
    (ui, stream)
}

/// Puts the elytra in the chest slot.
fn wear(ui: &mut UiPresentationRuntime) {
    let worn = Some((assets::facts::ELYTRA_IDENTIFIER, None));
    ui.set_player_preview_gear([None, worn, None, None], None);
}

/// Where a wing's pivot sits on the unposed body, in blocks.
fn wing_origin(ui: &UiPresentationRuntime, bone: usize) -> Vec3 {
    let [wings] = ui.gui_models.live_equipment.elytra.as_slice() else {
        panic!("the wings are one layer");
    };
    let pivot = wings.model.geometry.as_ref().unwrap().bone_pivots[bone];
    let body = ui.gui_models.live_player.body.transforms[0];
    (body.inverse() * wings.model.transforms[bone]).transform_point3(Vec3::from_array(pivot))
}

#[test]
fn worn_elytra_adds_only_its_wings_to_the_hud_doll_and_inventory_player() {
    for view in VIEWS {
        let (mut ui, stream) = fixture();
        let bare = draw(&mut ui, &stream, view).map_or(0, |(_, drawn)| triangles(&drawn));
        wear(&mut ui);
        let (_, drawn) = draw(&mut ui, &stream, view).unwrap();
        assert_eq!(
            triangles(&drawn),
            bare + WING_TRIANGLES,
            "{view:?} draws two wings and no chestplate boxes"
        );
        ui.set_player_preview_gear([None; 4], None);
        let removed = draw(&mut ui, &stream, view).map_or(0, |(_, drawn)| triangles(&drawn));
        assert_eq!(removed, bare, "{view:?} drops the wings with the item");
    }
}

#[test]
fn elytra_wings_hang_from_the_posed_body_and_follow_the_authored_posture() {
    let (mut ui, mut stream) = fixture();
    wear(&mut ui);
    for (sneaking, lowered) in [(false, 0.0), (true, 3.0), (false, 0.0)] {
        stream.sync_local_player_pose(&client_world::LocalPlayerFeed {
            sneaking,
            ..cape_tests::feed()
        });
        stream.advance_actor_interpolation_ticks(1);
        draw(&mut ui, &stream, PreviewView::Hud).unwrap();
        // The fixture body pivots 16 pixels up, and rigs mirror the authored X.
        for (bone, x) in [(1, -4.0), (2, 4.0)] {
            let expected = Vec3::new(x, 16.0 - lowered, -2.0) / 16.0;
            let origin = wing_origin(&ui, bone);
            assert!(
                origin.abs_diff_eq(expected, 1e-4),
                "sneaking {sneaking}, wing {bone}: {origin} instead of {expected}"
            );
        }
    }
}

#[test]
fn a_cape_replaces_the_wing_image_and_keeps_their_cutout_and_shine() {
    const CAPE_PAGE: u16 = 100;
    for view in VIEWS {
        let (mut ui, stream) = fixture();
        wear(&mut ui);
        ui.preview.player_preview_gear.armor_glint[assets::ArmorSlot::Chestplate as usize] = true;
        let (plain, _) = draw(&mut ui, &stream, view).unwrap();
        let own_page = ui.gui_models.live_equipment.elytra[0].icon.page;
        assert_eq!(
            ui.images.textures.pages()[usize::from(own_page)].pixels()[..4],
            WINGS
        );
        ui.preview.menu_preview_model.cape_key = Some("fixture-cape".into());
        ui.menu.menu_artwork.refs.insert(
            "fixture-cape".into(),
            IconRef {
                color_mask: None,
                page: CAPE_PAGE,
                uv: [0, 0, 64, 32],
                glint: false,
            },
        );
        let (caped, _) = draw(&mut ui, &stream, view).unwrap();
        for (mesh, page, other) in [(plain, own_page, CAPE_PAGE), (caped, CAPE_PAGE, own_page)] {
            let on = |page: u16| {
                let batches = mesh.batches().iter();
                batches
                    .filter(|batch| batch.texture_page == page)
                    .collect::<Vec<_>>()
            };
            assert!(on(other).is_empty(), "{view:?} draws the wings once");
            let [wings] = on(page)[..] else {
                panic!("{view:?} draws the wings in one batch");
            };
            let range = wings.index_range.start as usize..wings.index_range.end as usize;
            assert_eq!(range.len(), WING_TRIANGLES * 3);
            assert_eq!(
                wings.alpha_cutoff,
                Some(assets::ENTITY_ALPHA_TEST_THRESHOLD)
            );
            assert!(
                mesh.vertices()[range]
                    .iter()
                    .all(|vertex| vertex.style_flags & u16::from(ui::UI_STYLE_GLINT) != 0),
                "{view:?} keeps the enchantment shine"
            );
        }
    }
}

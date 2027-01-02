//! What a pack's controllers and held models change about the first-person hand.
use super::*;
use crate::actor_publication::fishing_line::first_person_fishing_line_anchor_for;
use crate::presentation::{actors::ActorPresentationBatch, entity_layers::FirstPersonLayers};
use bevy::math::Vec3;
use bevy::prelude::PerspectiveProjection;

/// The player holding `identifier`, whose model a pack draws with two controllers.
fn held_pack_model(
    identifier: &str,
) -> (
    WorldStream,
    EquipmentRuntime,
    render_model::ActorArtworkPages,
    ActorEquipmentInput,
) {
    let (stream, mut equipment, pages, input) = native_tests::fixture(Some(identifier));
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(16, 16, image::Rgba([40, 50, 60, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let controller = serde_json::json!({
        "geometry": "Geometry.default", "materials": [{"*": "Material.default"}],
        "textures": ["Texture.default"]
    });
    let json = |value: serde_json::Value| serde_json::to_vec(&value).unwrap();
    let files: Vec<(Box<str>, Vec<u8>)> = vec![
        (
            "attachables/item.json".into(),
            json(serde_json::json!({
                "format_version": "1.10.0", "minecraft:attachable": {"description": {
                    "identifier": identifier,
                    "materials": {"default": "entity_alphatest"},
                    "textures": {"default": "textures/fixture"},
                    "geometry": {"default": "geometry.fixture.held"},
                    "render_controllers": ["controller.render.base", "controller.render.trim"]
                }}
            })),
        ),
        (
            "models/item.json".into(),
            json(serde_json::json!({
                "format_version": "1.12.0", "minecraft:geometry": [{
                    "description": {
                        "identifier": "geometry.fixture.held",
                        "texture_width": 16, "texture_height": 16
                    },
                    "bones": [{
                        "name": "item", "binding": "q.item_slot_to_bone_name(c.item_slot)",
                        "cubes": [{"origin": [0, 0, 0], "size": [2, 3, 4], "uv": [0, 0]}]
                    }]
                }]
            })),
        ),
        (
            "render_controllers/item.json".into(),
            json(serde_json::json!({
                "format_version": "1.8.0", "render_controllers": {
                    "controller.render.base": controller, "controller.render.trim": controller
                }
            })),
        ),
        ("textures/fixture.png".into(), png.into_inner()),
    ];
    let compiled = pack_entity_compiler::compile_actor_pack(files)
        .unwrap()
        .unwrap();
    let catalog = Arc::new(
        assets::RuntimeEquipmentCatalog::from_parts(
            compiled.identity,
            compiled.equipment_bindings,
            compiled.equipment_textures,
        )
        .unwrap(),
    );
    let entities = Arc::new(assets::RuntimeEntityAssets::from_compiled(compiled.entities).unwrap());
    let (pages, locations) =
        pages.with_equipment_rasters(&EquipmentRuntime::pack_rasters(&catalog));
    equipment.set_pack_layer(Some((entities, Some(catalog), locations)));
    (stream, equipment, pages, input)
}

/// A pack shield keeps the cloth composed for its stack, and its other controllers still draw.
#[test]
fn a_pack_shield_keeps_its_banner() {
    for java_mode in [false, true] {
        let (stream, mut equipment, pages, mut input) =
            held_pack_model(assets::gui_item::SHIELD_IDENTIFIER);
        let mut draw = |input: &ActorEquipmentInput| {
            native_tests::hand_source_for_mode(
                &stream,
                &mut equipment,
                &pages,
                input,
                &mut java::HandCache::default(),
                0.5,
                java_mode,
            )
        };
        let plain = draw(&input);
        assert!(plain.items[0].is_none());
        assert_eq!(plain.held_models.len(), 2);
        input.main.as_mut().unwrap().shield_pattern = Some(Arc::new(render_api::ShieldPattern {
            base: 15,
            layers: Arc::from([]),
        }));
        let decorated = draw(&input);
        let (_, atlas) = decorated.items[0].as_ref().expect("the composed layer");
        assert_eq!(&atlas.rgba8.range(0, 3)[..], assets::banner::color_rgb(15));
        assert_eq!(decorated.held_models.len(), 1, "the second controller");
    }
}

/// A line cast from a pack's rod model leaves the model, as it leaves the ordinary sprite.
#[test]
fn a_pack_fishing_rod_releases_its_line() {
    let (stream, mut equipment, pages, input) =
        held_pack_model(assets::facts::FISHING_ROD_IDENTIFIER);
    let mut source = native_tests::hand_source_for_mode(
        &stream,
        &mut equipment,
        &pages,
        &input,
        &mut java::HandCache::default(),
        0.5,
        false,
    );
    assert!(source.items[0].is_none(), "the pack's model draws the rod");
    let mut anchor = |x: f32| {
        source.motion = Mat4::from_translation(Vec3::new(x, 0.0, -3.0));
        first_person_fishing_line_anchor_for(
            &source,
            1.0,
            &Transform::IDENTITY,
            &Projection::Perspective(PerspectiveProjection::default()),
            16.0 / 9.0,
            crate::actor_publication::HAND_FOV_DEGREES.to_radians(),
        )
        .expect("a rod in view has a tip")
    };
    let (still, moved) = (anchor(0.0), anchor(0.5));
    assert_eq!(still.runtime_id, 1);
    assert!(moved.from[0] > still.from[0], "the line follows the model");
}

/// A frame out of room drops the actors submitted last, so the hand's models lead it.
#[test]
fn held_models_lead_the_actor_frame() {
    let (stream, mut equipment, pages, input) =
        held_pack_model(assets::gui_item::SHIELD_IDENTIFIER);
    let mut source = native_tests::hand_source_for_mode(
        &stream,
        &mut equipment,
        &pages,
        &input,
        &mut java::HandCache::default(),
        0.5,
        false,
    );
    let actor = source.presentation.submission.clone();
    for (model, _) in &mut source.held_models {
        model.position_remainder = [0.004; 3];
    }
    let mut batch = ActorPresentationBatch {
        submissions: vec![actor.clone()],
        skin_layers: Vec::new(),
        artwork: Default::default(),
    };
    assert!(source.append_models(&mut batch, HandRigLight::default(), (0.5, None)));
    let hand = render_model::hand::HAND_LAYER_RUNTIME_ID;
    let drawn = batch.submissions.iter();
    assert!(
        drawn
            .map(|submission| submission.input.identity.runtime_id)
            .eq([hand, hand, actor.input.identity.runtime_id])
    );
    assert_eq!(batch.artwork.len(), 2);
    // What rounding took from the player's world position has no place in the hand's space.
    let models = &batch.submissions[..2];
    assert!(
        models
            .iter()
            .all(|model| model.position_remainder == [0.0; 3])
    );
}

/// An empty hand's camera-posed arm obeys the pack's controllers. One they hide leaves no arm for
/// a fallback to draw in its place.
#[test]
fn pack_controllers_hide_a_camera_posed_arm() {
    for java_mode in [false, true] {
        let (stream, mut equipment, artwork, input) = native_tests::fixture(None);
        let mut source = native_tests::hand_source_for_mode(
            &stream,
            &mut equipment,
            &artwork,
            &input,
            &mut java::HandCache::default(),
            0.5,
            java_mode,
        );
        let arm = source.body.clone().expect("the empty hand's arm");
        let camera = source.body_camera.expect("an arm posed for the camera");
        let skin = source.presentation.submission.clone();
        let mut hidden = skin.clone();
        hidden.input.current_bones = skin
            .input
            .current_bones
            .iter()
            .zip(arm.input.current_bones.iter())
            .map(|(bone, arm)| {
                let mut bone = *bone;
                if arm.translation_scale[3] != 0.0 {
                    bone.translation_scale = [0.0; 4];
                }
                bone
            })
            .collect();
        let pack = |skin| FirstPersonLayers {
            skins: vec![skin],
            models: Vec::new(),
        };
        let ready = |source: &HandSource| {
            is_ready(
                &ActorRigFrameBuilder::new([]).unwrap(),
                Some(source),
                Some(1.0),
            )
        };
        source.apply_pack(pack(skin), true);
        assert_eq!(source.body.as_ref(), Some(&arm));
        assert_eq!(source.body_camera, Some(camera));
        assert!(
            !ready(&source),
            "an arm without geometry needs the fallback"
        );
        source.apply_pack(pack(hidden), true);
        assert!(source.body.is_none());
        assert!(ready(&source), "a hidden arm needs none");
    }
}

/// Applies `change` to the JSON fixture file at `path`.
fn edit_json(
    files: &mut [(Box<str>, Vec<u8>)],
    path: &str,
    change: impl FnOnce(&mut serde_json::Value),
) {
    let (_, file) = files.iter_mut().find(|(name, _)| &**name == path).unwrap();
    let mut json = serde_json::from_slice(file).unwrap();
    change(&mut json);
    *file = serde_json::to_vec(&json).unwrap();
}

/// Draws the first-person player holding `main` from `entities` as a server's pack.
fn wear_pack(
    stream: &mut WorldStream,
    equipment: &mut EquipmentRuntime,
    entities: Arc<assets::RuntimeEntityAssets>,
    main: Option<&str>,
) -> client_world::LocalPlayerFeed {
    let rigs = (0..entities.rig_geometries().len() as u32).collect();
    equipment.set_pack_layer(Some((Arc::clone(&entities), None, Vec::new())));
    stream.set_pack_entities(Some((entities, rigs)));
    let mut feed = native_tests::player_feed();
    feed.first_person = true;
    feed.main_hand = main.map(Arc::from);
    stream.sync_local_player_pose(&feed);
    stream.prepare_actor_appearance_fixture();
    stream.advance_actor_interpolation_frame(6);
    let rig = stream.authority().actor_rig(1).unwrap().rig;
    assert!(render_model::is_pack_rig_id(render_model::EntityRigId(
        rig.0
    )));
    feed
}

/// A server's player model takes Java's first-person hand like any other. Without every part Java
/// poses, its hand stays native with its body.
#[test]
fn a_pack_player_takes_the_java_hand_with_its_body() {
    for (main, whole) in [
        (None, true),
        (Some("minecraft:diamond_sword"), true),
        (None, false),
    ] {
        let ((mut stream, mut equipment, artwork, input), entities, _) =
            native_tests::fixture_with_files(main, false, false, true, false, false, |files| {
                edit_json(files, "models/entity/player.geo.json", |json| {
                    json["minecraft:geometry"][0]["bones"]
                        .as_array_mut()
                        .unwrap()
                        .retain(|bone| whole || bone["name"] != "leftleg");
                });
                // Vanilla's controller shows the arm of an empty hand only.
                edit_json(files, "render_controllers/test.json", |json| {
                    json["render_controllers"]["controller.render.test"]["part_visibility"] = serde_json::json!([
                        {"*": false}, {"rightarm": "query.get_equipped_item_name == ''"}
                    ]);
                });
            });
        let sample = |stream: &WorldStream, equipment: &mut EquipmentRuntime| {
            native_tests::hand_source_for_mode(
                stream,
                equipment,
                &artwork,
                &input,
                &mut java::HandCache::default(),
                0.5,
                true,
            )
        };
        let ordinary = sample(&stream, &mut equipment);
        wear_pack(&mut stream, &mut equipment, entities, main);
        let packed = sample(&stream, &mut equipment);
        let item_camera = |source: &HandSource| {
            source.items[0]
                .as_ref()
                .and_then(|(item, _)| item.java_camera)
        };
        assert_eq!(ordinary.body_camera.is_some(), main.is_none());
        assert_eq!(item_camera(&ordinary).is_some(), main.is_some());
        if whole {
            assert_eq!(packed.body_camera, ordinary.body_camera);
            assert_eq!(item_camera(&packed), item_camera(&ordinary));
        } else {
            assert!(packed.body_camera.is_none(), "the native arm moves alone");
        }
        assert_eq!(packed.body.is_some(), main.is_none());
    }
}

/// The empty arm keeps the size a pack animates, also when it changes on a hand already drawn.
#[test]
fn a_pack_resizes_the_java_arm() {
    let ((mut stream, mut equipment, artwork, input), entities, _) =
        native_tests::fixture_with_files(None, false, false, true, false, false, |files| {
            edit_json(files, "animations/player.animation.json", |json| {
                json["animations"]["animation.player_test.swing"]["bones"]["rightarm"] =
                    serde_json::json!({"scale": "query.is_sneaking ? 0.5 : 1.0"});
            });
        });
    let mut feed = wear_pack(&mut stream, &mut equipment, entities, None);
    let mut cache = java::HandCache::default();
    for (sneaking, scale) in [(false, 1.0), (true, 0.5)] {
        feed.sneaking = sneaking;
        stream.sync_local_player_pose(&feed);
        stream.advance_actor_interpolation_frame(6);
        let hand = native_tests::hand_source_for_mode(
            &stream,
            &mut equipment,
            &artwork,
            &input,
            &mut cache,
            0.5,
            true,
        );
        assert!(hand.body_camera.is_some(), "Java's own camera pose");
        let bones = hand.body.unwrap().input.current_bones;
        let scales = bones.iter().map(|bone| bone.translation_scale[3]);
        assert!(scales.filter(|shown| *shown != 0.0).eq([scale]));
    }
}

/// Every controller drawing the skin reaches the hand's pass, at the player's own placement.
#[test]
fn every_skin_layer_of_a_pack_reaches_the_hand_pass() {
    let (stream, mut equipment, artwork, input) = native_tests::fixture(None);
    let mut source = native_tests::hand_source_for_mode(
        &stream,
        &mut equipment,
        &artwork,
        &input,
        &mut java::HandCache::default(),
        0.5,
        false,
    );
    source.body = None;
    let skin = source.presentation.submission.clone();
    source.apply_pack(
        FirstPersonLayers {
            skins: vec![skin.clone(), skin],
            models: Vec::new(),
        },
        true,
    );
    let drawn: Vec<_> = source.all_submissions().collect();
    let [right, left] = drawn.as_slice() else {
        panic!("one draw per controller: {drawn:?}");
    };
    assert_eq!(right.world_from_actor, left.world_from_actor);
    assert_eq!([right.texture_layer, left.texture_layer], [0, 0]);
}

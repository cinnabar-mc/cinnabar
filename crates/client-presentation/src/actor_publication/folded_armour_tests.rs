//! Worn armor bends with the elbows, wrists, waist, knees and ankles of a dancing player.
use super::*;
use crate::presentation::equipment::{ActorEquipmentInput, EquipmentAnimation, HeldKind, WornItem};
use assets::{RuntimeAssets, RuntimeEntityAssets, RuntimeEquipmentCatalog, RuntimeIconCatalog};
use bevy::math::{Quat, Vec3};
use protocol::{ActorEvent, ActorKind, ActorSpawnEvent, WorldBootstrap, WorldEvent};

/// Cut armor reaches 0.3 pixels past the ends of the body, and is a hair wider.
const CUT_REACH: f32 = 0.31 / 16.0;

pub(super) const LIMBS: &str = r#"{"name":"body","pivot":[0,24,0],"cubes":[{"origin":[-4,12,-2],"size":[8,12,4],"uv":[16,16]}]},
    {"name":"leftArm","parent":"body","pivot":[5,22,0],"cubes":[{"origin":[4,12,-2],"size":[4,12,4],"uv":[40,16]}]},
    {"name":"rightArm","parent":"body","pivot":[-5,22,0],"cubes":[{"origin":[-8,12,-2],"size":[4,12,4],"uv":[40,16]}]},
    {"name":"leftLeg","pivot":[1.9,12,0],"cubes":[{"origin":[-0.1,0,-2],"size":[4,12,4],"uv":[0,16]}]},
    {"name":"rightLeg","pivot":[-1.9,12,0],"cubes":[{"origin":[-3.9,0,-2],"size":[4,12,4],"uv":[0,16]}]}"#;

pub(super) fn geometry(identifier: &str, bones: &str) -> String {
    format!(
        r#"{{"format_version":"1.12.0","minecraft:geometry":[{{"description":{{
            "identifier":"{identifier}","texture_width":64,"texture_height":64}},"bones":[{bones}]}}]}}"#
    )
}

/// Armor shaped exactly like the body, with a plate on a bone the body lacks.
fn fixture() -> (Arc<RuntimeEntityAssets>, Arc<RuntimeEquipmentCatalog>) {
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(64, 64, image::Rgba([180, 80, 20, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let armor = format!(
        r#"{LIMBS},{{"name":"plate","parent":"rightArm","pivot":[-6,20,1],"cubes":[
            {{"origin":[-8,12,-2],"size":[4,12,4],"uv":[40,16]}}]}}"#
    );
    let files: Vec<(Box<str>, Vec<u8>)> = vec![
        ("entity/player.json".into(), br#"{"format_version":"1.10.0","minecraft:client_entity":{"description":{
            "identifier":"minecraft:player","materials":{"default":"entity_alphatest"},
            "textures":{"default":"textures/fixture"},"geometry":{"default":"geometry.armor"},
            "render_controllers":["controller.render.fixture"]}}}"#.to_vec()),
        ("attachables/chest.json".into(), br#"{"format_version":"1.10.0","minecraft:attachable":{"description":{
            "identifier":"minecraft:iron_chestplate","materials":{"default":"armor"},
            "textures":{"default":"textures/fixture"},"geometry":{"default":"geometry.armor"},
            "render_controllers":["controller.render.fixture"]}}}"#.to_vec()),
        ("models/entity/fixture.json".into(), geometry("geometry.armor", &armor).into_bytes()),
        ("render_controllers/fixture.json".into(), br#"{"format_version":"1.8.0","render_controllers":{
            "controller.render.fixture":{"geometry":"Geometry.default","materials":[{"*":"Material.default"}],
                "textures":["Texture.default"]}}}"#.to_vec()),
        ("textures/fixture.png".into(), png.into_inner()),
    ];
    let pack = pack_entity_compiler::compile_actor_pack(files)
        .unwrap()
        .unwrap();
    let catalog = RuntimeEquipmentCatalog::from_parts(
        pack.identity,
        pack.equipment_bindings,
        pack.equipment_textures,
    )
    .unwrap();
    (
        Arc::new(RuntimeEntityAssets::from_compiled(pack.entities).unwrap()),
        Arc::new(catalog),
    )
}

/// Where a mesh's vertices land under `pose`, by the bone that carries them.
fn posed(
    mesh: &render_model::ActorRigGeometry,
    pose: &[render_model::RenderBoneTransform],
) -> Vec<(usize, Vec3)> {
    mesh.vertices
        .iter()
        .map(|vertex| {
            let index = vertex.bone_index as usize;
            let bone = pose[index];
            let [x, y, z, scale] = bone.translation_scale;
            let offset = Vec3::from(vertex.position) - Vec3::from(mesh.bone_pivots[index]);
            let turned = Quat::from_array(bone.rotation) * (offset * scale);
            (index, Vec3::new(x, y, z) + turned)
        })
        .collect()
}

#[test]
fn armor_folds_with_every_joint_of_a_dancing_body() {
    let (entities, catalog) = fixture();
    let mut stream = WorldStream::new_with_asset_sets(
        WorldBootstrap {
            local_player_unique_id: 1,
            local_player_runtime_id: 1,
            dimension: 0,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: 0,
            block_network_ids_are_hashes: false,
        },
        Arc::new(RuntimeAssets::diagnostic()),
        Arc::clone(&entities),
        [0.0; 3],
        None,
    );
    stream
        .submit(
            1,
            WorldEvent::Actor(ActorEvent::Spawn(ActorSpawnEvent {
                dimension: 0,
                unique_id: 2,
                runtime_id: 2,
                kind: ActorKind::Player {
                    uuid: [2; 16],
                    username: "fixture".into(),
                },
                position: [0.0; 3],
                velocity: [0.0; 3],
                pitch: 0.0,
                yaw: 0.0,
                head_yaw: 0.0,
                body_yaw: 0.0,
                held_item: Default::default(),
                metadata: Arc::from([]),
                attributes: Arc::from([]),
                properties: Arc::from([]),
                links: Arc::from([]),
            })),
        )
        .unwrap();
    stream.prepare_actor_appearance_fixture();
    stream.advance_actor_interpolation_ticks(1);
    let actor = stream.authority().actor(2).unwrap();
    let head = r#"{"name":"head","parent":"body","pivot":[0,24,0]}"#;
    let skin = Arc::new(
        assets::parse_skin_geometry(
            r#"{"geometry":{"default":"geometry.skin"}}"#,
            &geometry("geometry.skin", &format!("{LIMBS},{head}")),
        )
        .unwrap()
        .unwrap(),
    );
    let names: Vec<Box<str>> = skin
        .bones
        .iter()
        .map(|bone| bone.name.to_ascii_lowercase().into())
        .collect();
    let rest: Vec<_> = skin
        .bones
        .iter()
        .map(|bone| {
            let [x, y, z] = bone.pivot.unwrap().map(|value| value.get());
            actor_animation::BoneTransform {
                rotation: [0.0, 0.0, 0.0, 1.0],
                translation_scale: [-x, y, z, 1.0],
                axis_scale: [1.0; 3],
            }
        })
        .collect();
    let native = actor_animation::ActorRigSnapshot {
        bone_names: &names,
        previous: &rest,
        current: &rest,
        rest: &rest,
        skin_geometry: Some(&skin),
        skin_mesh: None,
        skin_layers: &[],
        ..stream.authority().actor_rig(2).unwrap()
    };
    let turn = |joint: &str, axis: Vec3, degrees: f32| {
        let end = Quat::from_axis_angle(axis, degrees.to_radians()).to_array();
        serde_json::json!({"joint": joint, "keys": [
            {"time": 0, "rotation": [0, 0, 0, 1], "offset": [0, 0, 0]},
            {"time": 1, "rotation": end, "offset": [0, 0, 0]},
        ]})
    };
    let dance = cosmetics::test_support::emote_clip(
        "fixture:folds",
        "Folds",
        true,
        &serde_json::json!({"version": 1, "duration": 1, "loop": false, "tracks": [
            turn("body", Vec3::Y, 30.0),
            turn("body.cinnabar_spine", Vec3::X, 25.0),
            turn("leftarm", Vec3::Z, 40.0),
            turn("leftarm.cinnabar_elbow", Vec3::X, 80.0),
            turn("rightarm.cinnabar_elbow", Vec3::X, 70.0),
            turn("rightarm.cinnabar_wrist", Vec3::Z, 35.0),
            turn("leftleg", Vec3::X, -50.0),
            turn("leftleg.cinnabar_knee", Vec3::X, 90.0),
            turn("rightleg.cinnabar_ankle", Vec3::X, 30.0),
        ]}),
    );
    let pose = actor_animation::sample_custom_emote(&native, dance, 0.9, 0.9).unwrap();
    let dancing = pose.snapshot(native);
    let icons = Arc::new(
        RuntimeIconCatalog::decode(&assets::encode_icon_catalog([1; 32], &[], &[]).unwrap())
            .unwrap(),
    );
    let (mut equipment, ..) = EquipmentRuntime::build(
        Arc::clone(&entities),
        Some(catalog),
        icons,
        None,
        None,
        Default::default(),
    );
    let input = ActorEquipmentInput {
        armor: [
            None,
            Some(WornItem {
                trim: None,
                identifier: "minecraft:iron_chestplate".into(),
                kind: HeldKind::Other,
                grip: assets::item::grip::ItemGrip::default(),
                use_facts: Default::default(),
                metadata: 0,
                damage: None,
                dye_rgb: None,
                enchanted: false,
                glint: Default::default(),
                variant: Default::default(),
                map_id: None,
                shield_pattern: None,
                charged_projectile: None,
            }),
            None,
            None,
        ],
        ..Default::default()
    };
    let mut wear = |rig: &actor_animation::ActorRigSnapshot<'_>, slot| {
        let mut body = crate::presentation::actors::actor_rig_presentation(rig, actor, None, 1.0)
            .unwrap()
            .submission;
        body.input.rig = render_model::skin_rig_id(slot);
        equipment.register_skin_rig(body.input.rig, rig.bone_names.to_vec());
        let animation = EquipmentAnimation {
            owner: actor,
            rig,
            frame_alpha: 1.0,
            delta_seconds: 0.05,
        };
        let armor = equipment.layers_for(&body, &input, Some(animation))[0]
            .submission
            .clone();
        (body, armor, equipment.take_pending_geometries())
    };
    let authored = render_model::find_geometry_index(&entities, "geometry.armor").unwrap();
    let authored = render_model::equipment_rig_id(authored);

    let (body, armor, pending) = wear(&dancing, 0);
    let mesh = pending
        .iter()
        .find(|geometry| geometry.id == armor.input.rig)
        .expect("a dance registers the folded armor");
    assert_ne!(mesh.id, authored);
    let skin = posed(dancing.skin_mesh.unwrap(), &body.input.current_bones);
    let mut pieces = std::collections::BTreeSet::new();
    for (bone, point) in posed(mesh, &armor.input.current_bones) {
        pieces.insert(bone);
        assert!(
            skin.iter()
                .any(|(_, skin)| skin.distance(point) < CUT_REACH),
            "armor bone {bone} leaves the body at {point}"
        );
    }
    // Two torso pieces and three along each limb, the plate's included.
    assert_eq!(pieces.len(), 2 + 3 * 5);

    let (_, armor, pending) = wear(&dancing, 0);
    assert!(pending.is_empty(), "the folded model is built once");
    assert_ne!(armor.input.rig, authored);
    let (_, armor, _) = wear(&native, 1);
    assert_eq!(
        armor.input.rig, authored,
        "standing players keep the authored model"
    );
}

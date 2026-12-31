//! Java poses for players whose model a server's pack replaces.
use super::*;
use actor_animation::RenderTextureLayer;
use protocol::{ActorActionEvent, ActorActionKind, ItemActorEvent, WorldEvent};
use serde_json::{Value, json};

/// Bone names, parents and pivots as a pack file has them; the loader mirrors X.
type Bones<'a> = &'a [(&'a str, Option<&'a str>, [f32; 3])];

const BODY: Bones<'_> = &[
    ("root", None, [0.0, 0.0, 0.0]),
    ("body", Some("root"), [0.0, 24.0, 0.0]),
    ("head", Some("body"), [0.0, 24.0, 0.0]),
    ("rightArm", Some("body"), [-5.0, 22.0, 0.0]),
    ("leftArm", Some("body"), [5.0, 22.0, 0.0]),
    ("rightLeg", Some("root"), [-1.9, 12.0, 0.0]),
    ("leftLeg", Some("root"), [1.9, 12.0, 0.0]),
    ("tail", Some("body"), [0.0, 12.0, 2.0]),
];
/// Slim arms sit half a pixel lower.
const SUIT: Bones<'_> = &[
    ("body", None, [0.0, 24.0, 0.0]),
    ("rightArm", Some("body"), [-5.0, 21.5, 0.0]),
    ("leftArm", Some("body"), [5.0, 21.5, 0.0]),
    ("rightLeg", None, [-1.9, 12.0, 0.0]),
    ("leftLeg", None, [1.9, 12.0, 0.0]),
];
const HAT: Bones<'_> = &[
    ("head", None, [0.0, 24.0, 0.0]),
    ("brim", Some("head"), [0.0, 32.0, 3.0]),
];
const WINGS: Bones<'_> = &[
    ("body", None, [0.0, 24.0, 0.0]),
    ("wing", Some("body"), [2.0, 22.0, 2.0]),
];
const ANIMAL: Bones<'_> = &[
    ("body", None, [0.0, 10.0, 0.0]),
    ("head", Some("body"), [0.0, 14.0, -6.0]),
    ("rightLeg", None, [-1.5, 6.0, 3.0]),
];
const MODELS: [(&str, Bones<'_>); 5] = [
    ("body", BODY),
    ("suit", SUIT),
    ("hat", HAT),
    ("wings", WINGS),
    ("animal", ANIMAL),
];

/// The pose the pack's own controllers give the player, which Java replaces.
fn native_pose() -> Value {
    json!({
        "rightArm": {"rotation": [-60, 0, 20]}, "head": {"rotation": [10, 40, 0]},
        "leftLeg": {"rotation": [35, 0, 0]}, "wing": {"rotation": [0, 50, 0]}
    })
}

/// A pack drawing `body` for the player and every other model beside it, all under `pose`.
fn pack(body: Bones<'_>, pose: Value) -> Arc<assets::RuntimeEntityAssets> {
    let mut files: Vec<(Box<str>, Vec<u8>)> = Vec::new();
    let mut add = |path: &str, json: Value| files.push((path.into(), json.to_string().into()));
    let mut geometry = serde_json::Map::new();
    let mut controllers = serde_json::Map::new();
    for (name, bones) in MODELS {
        let bones = if name == "body" { body } else { bones };
        let bones: Vec<Value> = bones
            .iter()
            .map(|(name, parent, pivot)| match parent {
                Some(parent) => json!({"name": name, "parent": parent, "pivot": pivot}),
                None => json!({"name": name, "pivot": pivot}),
            })
            .collect();
        add(
            &format!("models/entity/{name}.geo.json"),
            json!({"format_version": "1.12.0", "minecraft:geometry": [{
                "description": {"identifier": format!("geometry.{name}"),
                    "texture_width": 64, "texture_height": 64},
                "bones": bones
            }]}),
        );
        let key = if name == "body" { "default" } else { name };
        geometry.insert(key.into(), format!("geometry.{name}").into());
        controllers.insert(
            format!("controller.render.{name}"),
            json!({"geometry": format!("Geometry.{key}"),
                "materials": [{"*": "Material.default"}], "textures": ["Texture.default"]}),
        );
    }
    let clip = |bones: Value| json!({"loop": true, "bones": bones});
    add(
        "animations/player.animation.json",
        json!({"format_version": "1.8.0", "animations": {
            "animation.pose": clip(pose),
            "animation.wave": {"animation_length": 0.5, "bones": {"rightArm": {"rotation": [-150, 0, 0]}}},
            "animation.spin": clip(json!({"root": {"rotation": [0, 90, 0]}})),
            "animation.wag": clip(json!({"tail": {"rotation": [0, 30, 0]}})),
            "animation.shrink": clip(json!({"rightArm": {"scale": 0.5}})),
        }}),
    );
    let render: Vec<&String> = controllers.keys().collect();
    add(
        "entity/player.json",
        json!({"format_version": "1.10.0", "minecraft:client_entity": {"description": {
            "identifier": "minecraft:player", "materials": {"default": "entity"},
            "textures": {"default": "textures/entity/test"}, "geometry": geometry,
            "animations": {"pose": "animation.pose", "wave": "animation.wave",
                "spin": "animation.spin", "wag": "animation.wag", "shrink": "animation.shrink"},
            "scripts": {"animate": ["pose"]}, "render_controllers": render
        }}}),
    );
    add(
        "render_controllers/player.json",
        json!({"format_version": "1.8.0", "render_controllers": controllers}),
    );
    // A controller without its texture draws nothing.
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(64, 64, image::Rgba([255; 4]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    files.push(("textures/entity/test.png".into(), png.into_inner()));
    let compiled = pack_entity_compiler::compile_entity_pack(files)
        .unwrap()
        .unwrap();
    Arc::new(assets::RuntimeEntityAssets::from_compiled(compiled.assets).unwrap())
}

/// A walking, swinging local player drawn from `assets`, as the server's pack or the startup's.
fn walking(
    assets: &Arc<assets::RuntimeEntityAssets>,
    from_pack: bool,
    mut feed: client_world::LocalPlayerFeed,
) -> WorldStream {
    let mut stream = WorldStream::new_with_asset_sets(
        protocol::WorldBootstrap {
            dimension: 0,
            local_player_runtime_id: 1,
            local_player_unique_id: 1,
            player_position: [0.0, 64.0, 0.0],
            world_spawn_position: [0, 64, 0],
            air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
            block_network_ids_are_hashes: false,
        },
        Arc::new(assets::RuntimeAssets::diagnostic()),
        Arc::clone(assets),
        [0.0, 64.0, 0.0],
        None,
    );
    if from_pack {
        let rigs = (0..assets.rig_geometries().len() as u32).collect();
        stream.set_pack_entities(Some((Arc::clone(assets), rigs)));
    }
    for _ in 0..4 {
        feed.position[0] += 0.2;
        feed.velocity[0] = 0.2;
        stream.sync_local_player_pose(&feed);
        stream.prepare_actor_appearance_fixture();
        stream.advance_actor_interpolation_frame(1);
    }
    let rig = stream.authority().actor_rig(1).unwrap();
    let id = render_model::EntityRigId(rig.rig.0);
    assert_eq!(render_model::is_pack_rig_id(id), from_pack);
    stream
}

fn posed<'a>(stream: &'a WorldStream, scratch: &mut PoseScratch) -> Option<ThirdPerson<'a>> {
    let rig = stream.authority().actor_rig(1).unwrap();
    let actor = stream.authority().actor(1).unwrap();
    third_person(stream, &rig, actor, None, true, 0.25, scratch)
}

fn bone(names: &[Box<str>], name: &str) -> usize {
    names
        .iter()
        .position(|bone| bone.eq_ignore_ascii_case(name))
        .unwrap_or_else(|| panic!("no bone {name}"))
}

/// Starts the server's animation `name` on the local player and completes a tick.
fn play(stream: &mut WorldStream, sequence: u64, name: &str) {
    let action = ActorActionEvent {
        actor_runtime_ids: Arc::from([1]),
        kind: ActorActionKind::Custom {
            animation: name.into(),
            controller: "fixture.server".into(),
            next_state: "".into(),
            stop_expression: "".into(),
            stop_expression_version: 0,
        },
        data: 0.0,
        swing_source: None,
    };
    stream
        .submit(
            sequence,
            WorldEvent::ItemActor(ItemActorEvent::Action(action)),
        )
        .unwrap();
    stream.advance_actor_interpolation_frame(1);
}

fn takes_java(stream: &WorldStream) -> bool {
    eligible(&stream.authority().actor_rig(1).unwrap())
}

/// A server's model with Java's parts moves exactly as the same model without a pack, whether the
/// player wears the pack's geometry or an uploaded one.
#[test]
fn a_pack_player_takes_the_java_body() {
    let assets = pack(BODY, native_pose());
    for feed in [
        super::tests::head_feed(),
        super::tests::uploaded_skin_feed(true),
    ] {
        let [ordinary, packed] =
            [false, true].map(|from_pack| walking(&assets, from_pack, feed.clone()));
        let mut scratch = PoseScratch::default();
        let expected = posed(&ordinary, &mut scratch).unwrap();
        let mut scratch = PoseScratch::default();
        let actual = posed(&packed, &mut scratch).unwrap();
        assert_eq!(actual.bones, expected.bones);
        assert_eq!(
            actual.posed.skin_layers.len(),
            expected.posed.skin_layers.len()
        );
        for (actual, expected) in actual
            .posed
            .skin_layers
            .iter()
            .zip(&expected.posed.skin_layers)
        {
            assert_eq!(actual.current, expected.current);
        }
        let arm = bone(actual.rig.bone_names, "rightArm");
        assert_ne!(
            actual.bones[arm].rotation, actual.rig.current[arm].rotation,
            "the pack's own arm pose must be replaced"
        );
    }
}

/// Java cannot pose a skeleton without one of its parts, so the pack keeps the whole body.
#[test]
fn a_pack_player_without_a_standard_part_keeps_its_own_pose() {
    let bones: Vec<_> = BODY
        .iter()
        .copied()
        .filter(|(name, ..)| *name != "leftLeg")
        .collect();
    let stream = walking(
        &pack(&bones, native_pose()),
        true,
        super::tests::head_feed(),
    );
    assert!(posed(&stream, &mut PoseScratch::default()).is_none());
}

/// Packs hide a part by scaling it away; Java's pose must not show it again, on the body or on
/// an uploaded skin's animated layer.
#[test]
fn a_part_the_pack_scales_away_stays_hidden() {
    let assets = pack(BODY, json!({"head": {"scale": 0}}));
    for feed in [
        super::tests::head_feed(),
        super::tests::uploaded_skin_feed(true),
    ] {
        let stream = walking(&assets, true, feed);
        let posed = posed(&stream, &mut PoseScratch::default()).unwrap();
        let names = posed.rig.bone_names;
        for (index, drawn) in posed.bones.iter().enumerate() {
            let shown = index != bone(names, "head");
            assert_eq!(drawn.translation_scale[3] != 0.0, shown, "{}", names[index]);
        }
        for layer in &posed.posed.skin_layers {
            // The uploaded layer has the body's own bones.
            assert_eq!(layer.current[bone(names, "head")].translation_scale[3], 0.0);
            assert_eq!(layer.current[bone(names, "body")].translation_scale[3], 1.0);
        }
    }
}

/// An animation the server starts keeps its pose for as long as it moves the body.
#[test]
fn a_server_animation_poses_the_body_only_while_it_plays() {
    let mut stream = walking(&pack(BODY, native_pose()), true, super::tests::head_feed());
    assert!(takes_java(&stream));
    play(&mut stream, 1, "animation.wave");
    assert!(!takes_java(&stream), "the arm must wave");
    stream.advance_actor_interpolation_frame(5);
    assert!(!takes_java(&stream));
    stream.advance_actor_interpolation_frame(6);
    assert!(takes_java(&stream), "the finished wave must return to Java");
    play(&mut stream, 2, "animation.spin");
    assert!(!takes_java(&stream), "the root turns every part");
    play(&mut stream, 3, "animation.wag");
    assert!(takes_java(&stream), "only the pack's own tail moves");
    play(&mut stream, 4, "animation.shrink");
    assert!(takes_java(&stream), "scaling a part does not pose it");
    stream.advance_actor_interpolation_frame(1);
    let posed = posed(&stream, &mut PoseScratch::default()).unwrap();
    let arm = bone(posed.rig.bone_names, "rightArm");
    assert_eq!(posed.bones[arm].translation_scale[3], 0.5);
}

/// An uploaded model may hang the body from a bone the pack hangs from the body, whether the
/// player wears it when the animation starts or puts it on later.
#[test]
fn a_server_animation_poses_the_body_as_the_uploaded_skeleton_hangs_it() {
    let assets = pack(BODY, native_pose());
    let mut feed = super::tests::uploaded_skin_feed(false);
    let mut changing = walking(&assets, true, feed.clone());
    play(&mut changing, 1, "animation.wag");
    assert!(takes_java(&changing), "only the pack's own tail moves");
    let protocol::PlayerSkin::Standard(skin) = &mut feed.skin else {
        unreachable!("an uploaded skin")
    };
    let source = Arc::make_mut(skin.geometry.as_mut().unwrap());
    let body = r#"{"name":"body","#;
    assert!(source.geometry_data.contains(body));
    let hung = r#"{"name":"tail","pivot":[0,12,2]},{"name":"body","parent":"tail","#;
    source.geometry_data = source.geometry_data.replace(body, hung).into();
    changing.sync_local_player_pose(&feed);
    changing.prepare_actor_appearance_fixture();
    changing.advance_actor_interpolation_frame(1);
    let mut stream = walking(&assets, true, feed);
    assert!(takes_java(&stream));
    play(&mut stream, 1, "animation.wag");
    for stream in [changing, stream] {
        assert!(!takes_java(&stream), "the tail turns the body it carries");
    }
}

/// The models a pack draws beside the body.
struct Models<'a> {
    assets: &'a assets::RuntimeEntityAssets,
    layers: actor_animation::SharedRenderLayers<'a>,
}

impl Models<'_> {
    fn layer(&self, name: &str) -> &RenderTextureLayer {
        let identifier = format!("geometry.{name}");
        self.layers
            .render
            .iter()
            .find(|layer| {
                layer.geometry.is_some_and(|geometry| {
                    *self.assets.geometries()[geometry as usize].identifier == *identifier
                })
            })
            .unwrap_or_else(|| panic!("no model {name}"))
    }
}

/// `child`'s transform in `parent`'s frame.
fn relative(pose: &[BoneTransform], parent: usize, child: usize) -> bevy::math::Mat4 {
    let matrix = |bone: &BoneTransform| {
        bevy::math::Mat4::from_rotation_translation(
            bevy::math::Quat::from_array(bone.rotation),
            Vec3::from_slice(&bone.translation_scale[..3]),
        )
    };
    matrix(&pose[parent]).inverse() * matrix(&pose[child])
}

/// Hats, wings and replaced bodies hang from the Java parts and keep their own motion; an animal
/// has other joints and keeps the pose the pack gives it.
#[test]
fn a_packs_models_follow_the_java_body() {
    let assets = pack(BODY, native_pose());
    let stream = walking(&assets, true, super::tests::head_feed());
    let mut scratch = PoseScratch::default();
    let posed = posed(&stream, &mut scratch).unwrap();
    let mut frame = stream.authority().actor_render_frame(0.25);
    let native = Models {
        assets: &assets,
        layers: frame.layers_with_skin(1).unwrap(),
    };
    for _ in 0..2 {
        // A frame of the same tick reuses the retained transforms.
        scratch.begin_frame();
        let mut frame = stream.authority().actor_render_frame(0.25);
        scratch.pose_models(&mut frame, 1, &posed.posed);
        let models = Models {
            assets: &assets,
            layers: frame.java_layers(1).unwrap(),
        };
        for (name, bones, parts) in [
            ("hat", HAT, &["head"][..]),
            ("wings", WINGS, &["body"]),
            ("suit", SUIT, &["body", "rightLeg", "leftLeg"]),
        ] {
            let layer = models.layer(name);
            assert!(Arc::ptr_eq(&layer.previous_pose, &layer.pose));
            let pose = convert_bones(&layer.pose).unwrap();
            for part in parts {
                let index = bones.iter().position(|(name, ..)| name == part).unwrap();
                let body = posed.bones[bone(posed.rig.bone_names, part)];
                assert_eq!(pose[index], body, "{name} {part}");
            }
        }
        let suit = convert_bones(&models.layer("suit").pose).unwrap();
        for (index, arm) in [(1, "rightArm"), (2, "leftArm")] {
            let body = posed.bones[bone(posed.rig.bone_names, arm)];
            assert_eq!(suit[index].rotation, body.rotation, "{arm}");
            let lower = body.translation_scale[1] - suit[index].translation_scale[1];
            assert!(
                (lower * 16.0 - 0.5).abs() < 1e-4,
                "slim arms keep their joint"
            );
        }
        for (name, parent, child) in [("hat", 0, 1), ("wings", 0, 1)] {
            let [java, authored] =
                [&models, &native].map(|models| relative(&models.layer(name).pose, parent, child));
            assert!(java.abs_diff_eq(authored, 1e-4), "{name} keeps its motion");
        }
        let [java, authored] = [&models, &native].map(|models| models.layer("animal").pose.clone());
        assert_eq!(java, authored);
        assert_eq!(
            frame.layers_with_skin(1).unwrap().render[..],
            native.layers.render[..],
            "a native sample keeps the authored poses"
        );
    }
}

/// A held remote frame publishes the earlier pose, which its models must follow too.
#[test]
fn a_held_frame_keeps_the_pose_its_models_follow() {
    let stream = walking(&pack(BODY, native_pose()), true, super::tests::head_feed());
    let rig = stream.authority().actor_rig(1).unwrap();
    let actor = stream.authority().actor(1).unwrap();
    let mut scratch = PoseScratch::default();
    let sample = |alpha, frame, scratch: &mut PoseScratch| {
        let main = (None, false);
        third_person_at(
            &stream,
            &rig,
            actor,
            main,
            false,
            alpha,
            scratch,
            Some(frame),
        )
        .unwrap()
    };
    let first = sample(0.25, 1, &mut scratch);
    let held = first.posed.pose;
    let bones = Arc::clone(&first.bones);
    scratch.previous.insert(1, first.posed);
    let mut second = sample(0.75, 2, &mut scratch);
    assert_eq!(second.posed.pose, held);
    assert!(Arc::ptr_eq(&second.bones, &bones));
    let mut body = crate::presentation::actors::actor_rig_presentation(&rig, actor, None, 0.75)
        .unwrap()
        .submission
        .input;
    second
        .posed
        .finish(false, &mut body, &stream, 0.75, &mut scratch);
    assert_ne!(second.posed.pose, held);
    let fresh = sample(0.75, 9, &mut scratch);
    assert_eq!(second.posed.pose, fresh.posed.pose);
    assert_eq!(body.current_bones, fresh.bones);
}

/// A rider's body follows the Java heading of a player it sits on, as that player is drawn.
#[test]
fn a_pack_player_carries_its_rider_by_its_java_heading() {
    use protocol::{ActorEvent, ActorKind, ActorLinkEvent, ActorLinkType, ActorSpawnEvent};
    let assets = pack(BODY, native_pose());
    let mut stream = walking(&assets, true, super::tests::head_feed());
    let spawn = ActorSpawnEvent {
        dimension: 0,
        unique_id: 2,
        runtime_id: 2,
        kind: ActorKind::Player {
            uuid: [2; 16],
            username: Arc::from("Mount"),
        },
        position: [1.0, 64.0, 0.0],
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
    };
    let link = ActorLinkEvent {
        dimension: 0,
        ridden_unique_id: 2,
        rider_unique_id: 1,
        link_type: ActorLinkType::Rider,
        immediate: false,
        rider_initiated: false,
    };
    for (sequence, event) in [
        (1, WorldEvent::Actor(ActorEvent::Spawn(spawn))),
        (2, WorldEvent::ActorLink(link)),
    ] {
        stream.submit(sequence, event).unwrap();
    }
    stream.prepare_actor_appearance_fixture();
    stream.advance_actor_interpolation_frame(1);
    let turn = protocol::ActorMoveEvent {
        dimension: 0,
        runtime_id: 2,
        position: [Some(1.4), None, None],
        position_origin: protocol::ActorPositionOrigin::Feet,
        pitch: None,
        yaw: Some(120.0),
        head_yaw: Some(120.0),
        on_ground: Some(true),
        teleported: false,
        force_local_move: false,
        player_mode: None,
        source_tick: None,
        interpolation: protocol::ActorInterpolation {
            ticks: 3,
            force_completion: false,
        },
    };
    stream
        .submit(3, WorldEvent::Actor(ActorEvent::Move(turn)))
        .unwrap();
    stream.advance_actor_interpolation_frame(2);
    let mount = stream.authority().actor_rig(2).unwrap();
    assert!(eligible(&mount));
    assert_ne!(
        mount.java.body_yaw,
        [mount.previous_body_yaw, mount.body_yaw],
        "the two headings must differ here"
    );
    let rider = stream.authority().actor(1).unwrap();
    let heading = mounted::body_yaw(&stream, rider, 90.0, 0.25).unwrap();
    let expected = mounted::frame_body_yaw(mount.java.body_yaw, 90.0, 0.25);
    assert_eq!(heading, expected);
}

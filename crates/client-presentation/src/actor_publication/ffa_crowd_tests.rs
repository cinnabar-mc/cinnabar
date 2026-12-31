//! A 48-player FFA paces its far poses and resolves each player's equipment only when it changes,
//! while everything a server can observe stays exact.
use super::*;
use crate::presentation::equipment::{
    LAYER_MAIN_HAND, REMOTE_RESOLUTIONS, RemoteEquipment, is_armor_layer,
};

const PLAYERS: u64 = 48;
/// Players within eight blocks, always in the high tier.
const CLOSE: std::ops::RangeInclusive<u64> = 1..=8;
/// Players in the medium tier, who sample every second frame at 120 FPS.
const MID: std::ops::RangeInclusive<u64> = 9..=24;
/// Players in the low tier, who sample every fourth frame at 120 FPS.
const FAR: std::ops::RangeInclusive<u64> = 25..=48;
/// Distant players who keep attacking and so sample every frame.
const SWINGING: [u64; 12] = [9, 10, 11, 12, 25, 26, 27, 28, 29, 30, 31, 32];
/// Six draws per tick at 120 FPS.
const ALPHAS: [f32; 6] = [0.08, 0.25, 0.42, 0.58, 0.75, 0.92];
/// A whole number of ticks, and of every tier's sampling stride.
const FRAMES: usize = 60;
const ARMOR: [&str; 4] = [
    "minecraft:iron_helmet",
    CHESTPLATE,
    "minecraft:iron_leggings",
    "minecraft:iron_boots",
];

/// Where a player stands on `tick`, strafing outward from the view ray so none is targeted.
fn feet(id: u64, tick: u32) -> [f32; 3] {
    let pair = |first: &u64| ((id - first) / 2) as f32;
    let (aside, ahead) = if CLOSE.contains(&id) {
        (2.6, 3.5 + pair(CLOSE.start()) * 0.9)
    } else if MID.contains(&id) {
        (4.0, 52.0 + pair(MID.start()))
    } else {
        (6.0, 84.0 + pair(FAR.start()) * 0.5)
    };
    let side = if id.is_multiple_of(2) { 1.0 } else { -1.0 };
    [side * (aside + tick as f32 * 0.05), 0.0, -ahead]
}

/// A player with vanilla's bones, whose body overlay reads the frame its pose was sampled on, and
/// attachables for a full set of iron armor and a sword.
fn pack_files() -> Vec<(Box<str>, Vec<u8>)> {
    let json = |path: &str, value: serde_json::Value| -> (Box<str>, Vec<u8>) {
        (path.into(), serde_json::to_vec(&value).unwrap())
    };
    let cube = |identifier: &str, bone: &str| {
        serde_json::json!({
            "description": {"identifier": identifier, "texture_width": 64, "texture_height": 32,
                "visible_bounds_width": 2, "visible_bounds_height": 2,
                "visible_bounds_offset": [0, 1, 0]},
            "bones": [{"name": bone, "pivot": [0, 24, 0],
                "cubes": [{"origin": [-4, 12, -2], "size": [8, 12, 4], "uv": [0, 0]}]}]
        })
    };
    let mut player = cube("geometry.fixture", "body");
    let bones = player["bones"].as_array_mut().unwrap();
    for name in ["head", "rightarm", "leftarm", "rightleg", "leftleg"] {
        bones.push(serde_json::json!({"name": name, "pivot": [0, 24, 0]}));
    }
    bones.push(serde_json::json!({"name": "rightitem", "parent": "rightarm"}));
    let controller = serde_json::json!({
        "geometry": "Geometry.default", "materials": [{"*": "Material.default"}],
        "textures": ["Texture.default"]
    });
    let mut body = controller.clone();
    body["overlay_color"] =
        serde_json::json!({"r": "query.frame_alpha", "g": 0.0, "b": 0.0, "a": 0.5});
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(64, 32, image::Rgba([180, 80, 20, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let mut files = vec![
        ("textures/fixture.png".into(), png.into_inner()),
        json(
            "models/entity/fixture.json",
            serde_json::json!({"format_version": "1.12.0", "minecraft:geometry": [
                player,
                cube("geometry.fixture.armor", "body"),
                cube("geometry.fixture.sword", "rightitem"),
            ]}),
        ),
        json(
            "render_controllers/fixture.json",
            serde_json::json!({"format_version": "1.8.0", "render_controllers": {
                "controller.render.body": body, "controller.render.worn": controller
            }}),
        ),
        json(
            "entity/player.json",
            serde_json::json!({"format_version": "1.10.0", "minecraft:client_entity": {
            "description": {
                "identifier": "minecraft:player", "materials": {"default": "entity_alphatest"},
                "textures": {"default": "textures/fixture"},
                "geometry": {"default": "geometry.fixture"},
                "render_controllers": ["controller.render.body"]
            }}}),
        ),
    ];
    for (index, identifier) in ARMOR.into_iter().chain([SWORD]).enumerate() {
        let geometry = if identifier == SWORD {
            "geometry.fixture.sword"
        } else {
            "geometry.fixture.armor"
        };
        files.push(json(
            &format!("attachables/{index}.json"),
            serde_json::json!({"format_version": "1.10.0", "minecraft:attachable": {
            "description": {
                "identifier": identifier, "materials": {"default": "entity_alphatest"},
                "textures": {"default": "textures/fixture"},
                "geometry": {"default": geometry},
                "render_controllers": ["controller.render.worn"]
            }}}),
        ));
    }
    files
}

/// The crowd in full armor with drawn swords, and the caches one client renders it with.
struct Arena {
    stream: WorldStream,
    entities: Arc<assets::RuntimeEntityAssets>,
    artwork: ActorArtworkPages,
    caches: Caches,
    state: ActorFrameState,
    sequence: u64,
    ticks: u32,
    frames: u64,
}

/// What one rendered frame drew and spent.
struct Frame {
    /// Root placements, pick motion and hit boxes, by bits.
    observed: Vec<String>,
    /// The frame fraction each player's pose was sampled at, in id order.
    sampled_at: Vec<f32>,
    work: actor_animation::AnimationWork,
    ops: usize,
    resolutions: u32,
    reused: Vec<u64>,
    draws: Vec<render_model::ActorRigSubmission>,
}

impl Arena {
    fn new() -> Self {
        Self::with_skins(|id| skin(id, false))
    }

    /// Allow a cape wearer to share the same movement and equipment fixture.
    fn with_skins(skins: impl Fn(u64) -> protocol::PlayerSkin) -> Self {
        let pack = pack_entity_compiler::compile_actor_pack(pack_files())
            .unwrap()
            .unwrap();
        let artwork = ActorArtworkPages::default().with_pack_artwork(
            &pack.textures,
            &pack.bindings,
            &Default::default(),
        );
        let catalog = assets::RuntimeEquipmentCatalog::from_parts(
            pack.identity,
            pack.equipment_bindings,
            pack.equipment_textures,
        )
        .unwrap();
        let entities = Arc::new(assets::RuntimeEntityAssets::from_compiled(pack.entities).unwrap());
        let icons = assets::encode_icon_catalog([1; 32], &[], &[]).unwrap();
        let (mut equipment, artwork, _) = EquipmentRuntime::build(
            Arc::clone(&entities),
            Some(Arc::new(catalog)),
            Arc::new(assets::RuntimeIconCatalog::decode(&icons).unwrap()),
            None,
            None,
            artwork,
        );
        // A server pack owns the player rig, while equipment stays built in.
        equipment.set_pack_layer(Some((Arc::clone(&entities), None, Vec::new())));
        let mut stream = crowd_world(&entities, PLAYERS, skins, |id| feet(id, 0));
        stream.set_actor_camera_position(Vec3::Y.to_array());
        stream.set_actor_camera_rotation([0.0, 180.0]);
        let entries: Vec<_> = protocol::vanilla_item_registry()
            .iter()
            .filter(|entry| {
                ARMOR.contains(&entry.identifier.as_ref()) || entry.identifier.as_ref() == SWORD
            })
            .cloned()
            .collect();
        assert_eq!(entries.len(), 5, "the registry names every fixture item");
        assert!(stream.seed_item_registry(protocol::ItemRegistryEvent {
            entries: entries.into(),
        }));
        let mut arena = Self {
            stream,
            entities,
            artwork,
            caches: Caches {
                equipment: Some(equipment),
                ..Default::default()
            },
            state: ActorFrameState::default(),
            // The roster and spawns took the first events.
            sequence: PLAYERS + 2,
            ticks: 0,
            frames: 0,
        };
        let [helmet, chestplate, leggings, boots] = ARMOR.map(stack);
        for id in 1..=PLAYERS {
            arena.submit(WorldEvent::ArmorEquipment(Box::new(
                protocol::ArmorEquipmentEvent {
                    actor_runtime_id: id,
                    helmet: helmet.clone(),
                    chestplate: chestplate.clone(),
                    leggings: leggings.clone(),
                    boots: boots.clone(),
                    body: Default::default(),
                },
            )));
            arena.submit(WorldEvent::Equipment(protocol::EquipmentEvent {
                actor_runtime_id: id,
                stack: stack(SWORD),
                inventory_slot: 0,
                selected_slot: 0,
                window_id: 0,
                handedness: Some(protocol::ActorHandedness::Right),
            }));
        }
        // A swing shows from its second tick.
        for _ in 0..3 {
            arena.tick();
        }
        arena
    }

    fn submit(&mut self, event: WorldEvent) {
        self.stream.submit(self.sequence, event).unwrap();
        self.sequence += 1;
    }

    /// Moves everyone and keeps [`SWINGING`] attacking for one tick.
    fn tick(&mut self) {
        self.ticks += 1;
        for id in 1..=PLAYERS {
            self.submit(WorldEvent::Actor(ActorEvent::Move(
                protocol::ActorMoveEvent {
                    dimension: 0,
                    runtime_id: id,
                    position: feet(id, self.ticks).map(Some),
                    position_origin: protocol::ActorPositionOrigin::Feet,
                    pitch: None,
                    yaw: Some(self.ticks as f32 * 20.0),
                    head_yaw: None,
                    on_ground: Some(true),
                    teleported: false,
                    force_local_move: false,
                    player_mode: None,
                    source_tick: None,
                    interpolation: protocol::ActorInterpolation {
                        ticks: 1,
                        force_completion: false,
                    },
                },
            )));
        }
        self.submit(WorldEvent::ItemActor(protocol::ItemActorEvent::Action(
            protocol::ActorActionEvent {
                actor_runtime_ids: Arc::from(SWINGING),
                kind: protocol::ActorActionKind::SwingArm,
                data: 0.0,
                swing_source: None,
            },
        )));
        self.stream.advance_actor_interpolation_ticks(1);
    }

    /// Samples bodies and attaches equipment, optionally pacing poses at the given frame rate.
    fn frame(&mut self, alpha: f32, fps: Option<u32>) -> Frame {
        let resolved = REMOTE_RESOLUTIONS.get();
        self.caches.animation_lod = fps
            .map(|fps| actor_animation::AnimationLod::at_fps(self.frames, PLAYERS as usize, fps));
        self.frames += 1;
        self.caches.equipment.as_mut().unwrap().begin_frame();
        self.state.layer_poses.begin_frame();
        let (mut sampled, mut geometries) = self.caches.sample(&self.stream, &self.artwork, alpha);
        assert_eq!(sampled.remotes.len(), PLAYERS as usize, "everyone draws");
        let observed = animation_lod::observed(&self.stream, &sampled, alpha);
        let mut batch = select_actor_presentations(
            sampled.local_runtime_id,
            false,
            None,
            std::mem::take(&mut sampled.remotes),
        );
        layers::attach(
            &mut batch,
            Some(&self.stream),
            sampled.render_frame.as_mut(),
            layers::LayerPoses {
                local_runtime_id: sampled.local_runtime_id,
                local_equipment: &Default::default(),
                java_posed: &mut sampled.java_posed,
                combat_visuals: Default::default(),
                local_emote_pose: None,
                remote_emote_poses: &sampled.remote_emote_poses,
                native_body_sampled: false,
                local_coverage: false,
                remote_skin_layers: &sampled.remote_skin_layers,
                native_pose: &self.caches.native_pose,
            },
            layers::LayerCaches {
                java_poses: &mut Default::default(),
                layer_poses: &mut self.state.layer_poses,
                equipment: self.caches.equipment.as_mut(),
                remote_equipment: &mut sampled.remote_equipment,
                cape_state: &mut self.state.cape_state,
                skin_layers: &mut self.state.skin_layers,
                skin_rigs: &mut self.caches.skin_rigs,
                profiler: None,
            },
            &self.artwork,
            Some(&self.entities),
            &mut ActorRenderScene::default(),
            (alpha, 0.0, None),
            &mut geometries,
        );
        let drawn = |wanted: fn(u8) -> bool| {
            let layers = batch.submissions.iter().map(|d| d.input.identity.layer);
            layers.filter(|layer| wanted(*layer)).count()
        };
        // Each of these draws once resolved its owner's equipment again.
        assert_eq!(drawn(is_armor_layer), ARMOR.len() * PLAYERS as usize);
        assert_eq!(drawn(|layer| layer == LAYER_MAIN_HAND), PLAYERS as usize);
        let render_frame = sampled.render_frame.as_mut().unwrap();
        let (work, ops) = (
            render_frame.animation_work(),
            actor_animation::MAX_MOLANG_OPS_PER_RENDER_FRAME - render_frame.remaining_ops(),
        );
        let sampled_at = (1..=PLAYERS)
            .map(|id| render_frame.layers(id).unwrap()[0].overlay[0])
            .collect();
        let reused = (1..=PLAYERS)
            .filter(|&id| sampled.remote_equipment.replaying(id))
            .collect();
        self.caches.scratch.recycle(
            sampled.java_posed,
            sampled.remote_skin_layers,
            sampled.remote_equipment,
            sampled.remotes,
        );
        Frame {
            reused,
            draws: batch.submissions,
            observed,
            sampled_at,
            work,
            ops,
            resolutions: REMOTE_RESOLUTIONS.get() - resolved,
        }
    }
}

#[test]
fn a_fighting_crowd_paces_far_poses_and_keeps_unchanged_equipment() {
    let (mut paced, mut exact) = (Arena::new(), Arena::new());
    let first = paced.frame(ALPHAS[ALPHAS.len() - 1], Some(120));
    exact.frame(ALPHAS[ALPHAS.len() - 1], None);
    assert_eq!(first.work.held, 0, "players never drawn before all sample");
    assert_eq!(u64::from(first.resolutions), PLAYERS);

    let mut samples = [0_usize; PLAYERS as usize];
    let mut ops = [0; 2];
    for index in 0..FRAMES {
        let alpha = ALPHAS[index % ALPHAS.len()];
        if index % ALPHAS.len() == 0 {
            paced.tick();
            exact.tick();
        }
        let (actual, expected) = (paced.frame(alpha, Some(120)), exact.frame(alpha, None));
        assert_eq!(
            actual.observed, expected.observed,
            "frame {index}: pacing moved a root, pick or hit box"
        );
        for frame in [&actual, &expected] {
            assert_eq!(
                frame.resolutions, 0,
                "frame {index}: moving and swinging change no equipment"
            );
        }
        let work = actual.work;
        assert_eq!(
            (work.high, work.medium, work.low_frequency),
            (20, 12, 16),
            "frame {index}"
        );
        let fresh = actual.sampled_at.iter().filter(|at| **at == alpha).count();
        assert_eq!(fresh, work.crowd() - work.held, "frame {index}");
        assert!(fresh <= 32, "frame {index} sampled {fresh} of 48 poses");
        assert!(expected.sampled_at.iter().all(|at| *at == alpha));
        for (count, at) in samples.iter_mut().zip(&actual.sampled_at) {
            *count += usize::from(*at == alpha);
        }
        ops[0] += actual.ops;
        ops[1] += expected.ops;
    }
    for (id, count) in (1..=PLAYERS).zip(samples) {
        let expected = if CLOSE.contains(&id) || SWINGING.contains(&id) {
            FRAMES
        } else if MID.contains(&id) {
            FRAMES / 2
        } else {
            FRAMES / 4
        };
        assert_eq!(count, expected, "player {id} at {:?}", feet(id, 0));
    }
    assert!(
        ops[0] * 4 < ops[1] * 3,
        "holding poses must save their expressions: {ops:?} ops"
    );
}

/// At 900 FPS a swing stays live while ordinary poses keep their elapsed-time cadence.
#[test]
fn fast_frames_preserve_crowd_motion_and_combat() {
    const FPS: u32 = 900;
    const STEPS: u32 = FPS / simulation_clock::TICKS_PER_SECOND;
    let (mut paced, mut exact) = (Arena::new(), Arena::new());
    paced.frame(ALPHAS[ALPHAS.len() - 1], Some(FPS));
    exact.frame(ALPHAS[ALPHAS.len() - 1], None);
    let mut samples = [0_u32; PLAYERS as usize];
    for _ in 0..2 {
        paced.tick();
        exact.tick();
        for step in 0..STEPS {
            let alpha = (step as f32 + 0.5) / STEPS as f32;
            let actual = paced.frame(alpha, Some(FPS));
            assert_eq!(actual.observed, exact.frame(alpha, None).observed);
            let work = actual.work;
            assert_eq!((work.high, work.medium, work.low_frequency), (20, 12, 16));
            for (count, at) in samples.iter_mut().zip(actual.sampled_at) {
                *count += u32::from(at == alpha);
            }
        }
    }
    for (id, count) in (1..=PLAYERS).zip(samples) {
        if SWINGING.contains(&id) || CLOSE.contains(&id) {
            // Combat and close players pace at 240 Hz without a known refresh, plus immediate tick wakeups.
            assert!((24..=26).contains(&count), "player {id}: {count}");
        } else if MID.contains(&id) {
            assert_eq!(count, 6, "player {id}");
        } else {
            assert_eq!(count, 3, "player {id}");
        }
    }
}

/// The frame's equipment map keeps its storage, and resolving only shares what the stream holds.
#[test]
fn resolving_a_crowds_equipment_allocates_nothing_once_warm() {
    let arena = Arena::new();
    let mut equipment = RemoteEquipment::default();
    let mut frame = || {
        equipment.begin_frame(Some(&arena.stream));
        for id in 1..=PLAYERS {
            let worn = equipment.resolve(&arena.stream, id);
            assert!(worn.main.is_some() && worn.armor.iter().all(Option::is_some));
        }
    };
    frame();
    let ((), allocations) = test_alloc::count(&mut frame);
    assert_eq!(allocations, 0);
}

/// Kept equipment follows every stack, registry, palette and actor fact it was built from.
#[test]
fn remote_equipment_is_rebuilt_only_when_something_it_reads_changes() {
    let mut arena = Arena::new();
    let mut equipment = RemoteEquipment::default();
    let mut resolve = |arena: &Arena| {
        let before = REMOTE_RESOLUTIONS.get();
        equipment.begin_frame(Some(&arena.stream));
        let worn = equipment.resolve(&arena.stream, 1).clone();
        (REMOTE_RESOLUTIONS.get() - before, worn)
    };
    assert_eq!(resolve(&arena).0, 1);
    arena.tick();
    let (resolutions, worn) = resolve(&arena);
    assert_eq!(resolutions, 0, "moving changes no equipment");
    assert!(worn.main.is_some() && worn.armor[1].is_some() && !worn.sneaking);

    let mut hook = spawn(
        900,
        ActorKind::Entity {
            identifier: "minecraft:fishing_hook".into(),
        },
        [0.0, 0.0, 20.0],
    );
    hook.metadata = Arc::from([protocol::ActorMetadata {
        key: protocol_ids::ActorDataKey::Owner.wire_value(),
        value: protocol::ActorMetadataValue::Long(1),
    }]);
    let sneak = protocol::ActorMetadataUpdateEvent {
        dimension: 0,
        runtime_id: 1,
        metadata: Arc::from([protocol::ActorMetadata {
            key: protocol_ids::ActorDataKey::Flags.wire_value(),
            value: protocol::ActorMetadataValue::Flags(
                1 << protocol_ids::ActorFlag::Sneaking.wire_value(),
            ),
        }]),
        properties: Arc::from([]),
        tick: 0,
    };
    let disarm = protocol::EquipmentEvent {
        actor_runtime_id: 1,
        stack: Default::default(),
        inventory_slot: 0,
        selected_slot: 0,
        window_id: 0,
        handedness: Some(protocol::ActorHandedness::Right),
    };
    let undress = protocol::ArmorEquipmentEvent {
        actor_runtime_id: 1,
        helmet: Default::default(),
        chestplate: Default::default(),
        leggings: Default::default(),
        boots: Default::default(),
        body: Default::default(),
    };
    for (change, event) in [
        ("a cast line", WorldEvent::Actor(ActorEvent::Spawn(hook))),
        ("sneaking", WorldEvent::Actor(ActorEvent::Metadata(sneak))),
        ("an emptied hand", WorldEvent::Equipment(disarm)),
        (
            "removed armor",
            WorldEvent::ArmorEquipment(Box::new(undress)),
        ),
    ] {
        arena.submit(event);
        assert_eq!(resolve(&arena).0, 1, "{change} rebuilds the equipment");
        assert_eq!(resolve(&arena).0, 0, "{change} rebuilds it once");
    }
    let (_, worn) = resolve(&arena);
    assert!(worn.sneaking && worn.main.is_none() && worn.armor.iter().all(Option::is_none));

    assert!(
        arena
            .stream
            .seed_item_registry(protocol::ItemRegistryEvent {
                entries: protocol::vanilla_item_registry(),
            })
    );
    assert_eq!(
        resolve(&arena).0,
        1,
        "a new registry rebuilds the equipment"
    );
    arena
        .stream
        .set_sequential_id_remap(assets::SequentialIdRemap::default());
    assert_eq!(resolve(&arena).0, 1, "a new palette rebuilds the equipment");
    assert_eq!(resolve(&arena).0, 0);
}

#[test]
fn equipped_movers_replay_independently_of_a_cape_and_match_fresh_assembly() {
    let mut arena = Arena::with_skins(|id| {
        let mut skin = skin(id, false);
        if id == 1
            && let protocol::PlayerSkin::Standard(skin) = &mut skin
        {
            skin.cape = Some(render_api::CapeImage {
                width: 64,
                height: 32,
                rgba8: [28, 49, 92, 255].repeat(64 * 32).into(),
            });
        }
        skin
    });
    arena.frame(0.1, Some(100000));
    let held = arena.frame(0.25, Some(100000));
    assert!(!held.reused.contains(&1));
    assert!(held.reused.len() >= 10, "held players {:?}", held.reused);
    assert_eq!(held.resolutions, 0);
    arena.caches.scratch.remote_equipment = Default::default();
    let rebuilt = arena.frame(0.25, Some(100000));
    assert!(rebuilt.reused.is_empty());
    assert_eq!(held.draws, rebuilt.draws);
    arena.tick();
    assert!(arena.frame(0.4, Some(100000)).reused.is_empty());
}

//! A 48-player FFA paces its far poses and resolves each player's equipment only when it changes,
//! while everything a server can observe stays exact.
use super::*;
use crate::presentation::equipment::{
    LAYER_MAIN_HAND, LAYER_OFF_HAND, REMOTE_RESOLUTIONS, RemoteEquipment, is_armor_layer,
};

#[path = "ffa_crowd_tests/admission_tests.rs"]
mod admission_tests;
#[path = "ffa_crowd_tests/server_gear_tests.rs"]
mod server_gear_tests;

const PLAYERS: u64 = 48;
/// Players within eight blocks, always in the high tier.
const CLOSE: std::ops::RangeInclusive<u64> = 1..=8;
/// Players 18 to 25 blocks away, who sample every second frame at 60 Hz.
const MID: std::ops::RangeInclusive<u64> = 9..=24;
/// Players past 40 blocks, who sample every fifth frame at 60 Hz.
const FAR: std::ops::RangeInclusive<u64> = 25..=48;
/// Distant players who keep attacking and so sample every frame.
const SWINGING: [u64; 12] = [9, 10, 11, 12, 25, 26, 27, 28, 29, 30, 31, 32];
/// Rendered frames between ticks. Steps this wide outlast the tick's own sample reuse.
const ALPHAS: [f32; 3] = [0.1, 0.5, 0.9];
/// A whole number of ticks, and of every tier's sampling stride.
const FRAMES: usize = 30;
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
        (4.0, 18.0 + pair(MID.start()))
    } else {
        (6.0, 40.0 + pair(FAR.start()) * 0.5)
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
    batch: crate::presentation::actors::ActorPresentationBatch,
    replayed: Vec<u64>,
}

impl Arena {
    fn new() -> Self {
        Self::with_pack(pack_files())
    }

    /// Uses the same scene and equipment events with the supplied controller definitions.
    fn with_pack(files: Vec<(Box<str>, Vec<u8>)>) -> Self {
        Self::with_skins(files, |id| skin(id, false))
    }

    /// [`Self::with_pack`] with a skin chosen for each player.
    fn with_skins(
        files: Vec<(Box<str>, Vec<u8>)>,
        skin_of: impl Fn(u64) -> protocol::PlayerSkin,
    ) -> Self {
        let pack = pack_entity_compiler::compile_actor_pack(files)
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
        let mut stream = crowd_world(&entities, PLAYERS, skin_of, |id| feet(id, 0));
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
            arena.submit(hand_event(id, stack(SWORD)));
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
        let frame = self.draw(alpha, fps, None, 0);
        assert_eq!(frame.observed.len(), PLAYERS as usize, "everyone draws");
        let drawn = |wanted: fn(u8) -> bool| {
            let layers = frame
                .batch
                .submissions
                .iter()
                .map(|d| d.input.identity.layer);
            layers.filter(|layer| wanted(*layer)).count()
        };
        assert_eq!(drawn(is_armor_layer), ARMOR.len() * PLAYERS as usize);
        assert_eq!(drawn(|layer| layer == LAYER_MAIN_HAND), PLAYERS as usize);
        frame
    }

    /// Draws the current roster, including partially equipped or departing players.
    fn draw(
        &mut self,
        alpha: f32,
        fps: Option<u32>,
        glint: Option<&render_scene::UiGlintSettings>,
        light: u32,
    ) -> Frame {
        let resolved = REMOTE_RESOLUTIONS.get();
        self.caches.animation_lod = fps
            .map(|fps| actor_animation::AnimationLod::at_fps(self.frames, PLAYERS as usize, fps));
        self.frames += 1;
        self.caches.equipment.as_mut().unwrap().begin_frame();
        self.caches.equipment.as_mut().unwrap().begin_shield_frame();
        self.state.layer_poses.begin_frame();
        let (mut sampled, mut geometries) = self.caches.sample(&self.stream, &self.artwork, alpha);
        let observed = animation_lod::observed(&self.stream, &sampled, alpha);
        let mut batch = select_actor_presentations(
            sampled.local_runtime_id,
            false,
            None,
            std::mem::take(&mut sampled.remotes),
        );
        for draw in &mut batch.submissions {
            draw.light = light;
        }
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
            (alpha, 0.0, glint),
            &mut geometries,
        );
        self.caches
            .equipment
            .as_mut()
            .unwrap()
            .finish_shield_frame();
        let replayed = (1..=PLAYERS)
            .filter(|&id| sampled.remote_equipment.replayed(id))
            .collect();
        let render_frame = sampled.render_frame.as_mut().unwrap();
        let (work, ops) = (
            render_frame.animation_work(),
            actor_animation::MAX_MOLANG_OPS_PER_RENDER_FRAME - render_frame.remaining_ops(),
        );
        let sampled_at = (1..=PLAYERS)
            .filter(|&id| self.stream.authority().actor(id).is_some())
            .map(|id| render_frame.layers(id).unwrap()[0].overlay[0])
            .collect();
        self.caches.scratch.recycle(
            sampled.java_posed,
            sampled.remote_skin_layers,
            sampled.remote_equipment,
            sampled.remotes,
        );
        Frame {
            batch,
            replayed,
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
    let first = paced.frame(ALPHAS[2], Some(60));
    exact.frame(ALPHAS[2], None);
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
        let (actual, expected) = (paced.frame(alpha, Some(60)), exact.frame(alpha, None));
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
            FRAMES / 5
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
    paced.frame(ALPHAS[2], Some(FPS));
    exact.frame(ALPHAS[2], None);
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
        if SWINGING.contains(&id) {
            assert_eq!(count, 2 * STEPS, "player {id}");
        } else if CLOSE.contains(&id) {
            // Each new tick can wake a player before its next slot.
            assert!((24..=26).contains(&count), "player {id}: {count}");
        } else if MID.contains(&id) {
            assert_eq!(count, 3, "player {id}");
        } else {
            assert!((1..=2).contains(&count), "player {id}: {count}");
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

/// Makes the line visible to admission without adding a hook to the drawn crowd.
fn hook_behind_camera(owner: i64) -> ActorSpawnEvent {
    let mut hook = spawn(
        900,
        ActorKind::Entity {
            identifier: "minecraft:fishing_hook".into(),
        },
        [0.0, 0.0, 20.0],
    );
    hook.metadata = Arc::from([protocol::ActorMetadata {
        key: protocol_ids::ActorDataKey::Owner.wire_value(),
        value: protocol::ActorMetadataValue::Long(owner),
    }]);
    hook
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

    let hook = hook_behind_camera(1);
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
fn repeated_combat_draw_reuses_both_queues_and_matches_a_fresh_crowd() {
    let mut arena = Arena::new();
    let expected = arena.frame(ALPHAS[1], None);
    let storage = arena.caches.scratch.admission_storage();
    assert!(
        storage
            .iter()
            .all(|&(_, capacity)| capacity >= PLAYERS as usize)
    );
    let repeated = arena.frame(ALPHAS[1], None);
    assert_eq!(arena.caches.scratch.admission_storage(), storage);
    assert_eq!(repeated.observed, expected.observed);
    assert_eq!(repeated.sampled_at, expected.sampled_at);
    assert_eq!(repeated.resolutions, 0);
}

/// An enchantment list in the same little-endian item data the world canonicalizes.
fn enchanted(identifier: &str) -> protocol::NetworkItemStack {
    use sha2::{Digest, Sha256};
    let extra = b"\xff\xff\x01\x0a\0\0\x09\x04\0ench\x0a\0\0\0\0\0";
    protocol::NetworkItemStack {
        nbt_digest: Sha256::digest(extra).into(),
        extra_data: Arc::from(extra.as_slice()),
        ..stack(identifier)
    }
}

/// Changes the stack in one hand, preserving its slot and owner.
fn held_event(
    id: u64,
    hand: protocol::ActorHandedness,
    stack: protocol::NetworkItemStack,
) -> WorldEvent {
    WorldEvent::Equipment(protocol::EquipmentEvent {
        actor_runtime_id: id,
        stack,
        inventory_slot: 0,
        selected_slot: 0,
        window_id: 0,
        handedness: Some(hand),
    })
}

/// [`held_event`] for the main hand.
fn hand_event(id: u64, stack: protocol::NetworkItemStack) -> WorldEvent {
    held_event(id, protocol::ActorHandedness::Right, stack)
}

/// The two independent authorities deliberately allocate different session ids.
fn assert_same_draws(actual: &Frame, expected: &Frame, sessions: [u64; 2]) {
    assert_eq!(actual.observed, expected.observed);
    assert_eq!(actual.sampled_at, expected.sampled_at);
    let (actual, expected) = (&actual.batch, &expected.batch);
    assert_eq!(actual.skin_layers, expected.skin_layers);
    assert_eq!(actual.submissions.len(), expected.submissions.len());
    for (index, (draw, fresh)) in actual
        .submissions
        .iter()
        .zip(&expected.submissions)
        .enumerate()
    {
        let (a, b) = (draw.input.identity, fresh.input.identity);
        assert_eq!([a.session_id, b.session_id], sessions);
        assert_eq!(actual.artwork.at(index, a), expected.artwork.at(index, b));
        let mut fresh = fresh.clone();
        fresh.input.identity.session_id = a.session_id;
        assert_eq!(draw, &fresh, "draw {index}");
    }
}

#[test]
fn held_crowd_assemblies_match_cold_draws_with_moving_roots_light_and_glint() {
    let (mut warm, mut cold) = (Arena::new(), Arena::new());
    for arena in [&mut warm, &mut cold] {
        for id in 1..=PLAYERS {
            arena.submit(hand_event(id, enchanted(SWORD)));
        }
    }
    let sessions = [&warm, &cold].map(|arena| arena.stream.authority().actor_session_id());
    let mut replays = 0;
    let mut first = None;
    for step in 0..8_u8 {
        let alpha = 0.1 + f32::from(step) * 0.02;
        let light = render_model::pack_actor_light(step, 9);
        let glint = render_scene::UiGlintSettings {
            strength: alpha,
            speed: 1.0 - alpha,
        };
        let settings = (step % 2 == 0).then_some(&glint);
        cold.caches.scratch.invalidate_assemblies();
        let expected = cold.draw(alpha, Some(1000), settings, light);
        let actual = warm.draw(alpha, Some(1000), settings, light);
        assert_same_draws(&actual, &expected, sessions);
        assert!(expected.replayed.is_empty());
        replays += actual.replayed.len();
        let sword = actual
            .batch
            .submissions
            .iter()
            .find(|draw| {
                draw.input.identity.runtime_id == PLAYERS
                    && draw.input.identity.layer == LAYER_MAIN_HAND
            })
            .unwrap();
        assert_eq!(
            sword.material.glint.texture,
            render_model::GlintTexture::Item
        );
        assert_eq!(
            sword.material.glint.strength,
            settings.map_or(1.0, |glint| glint.strength)
        );
        assert_eq!(
            sword.material.glint.time_seconds,
            (sword.input.completed_tick as f32 + alpha)
                * simulation_clock::TICK_DURATION.as_secs_f32()
        );
        assert_eq!(sword.light, light);
        for draw in &actual.batch.submissions {
            if is_armor_layer(draw.input.identity.layer) {
                assert_eq!(
                    draw.material.glint.time_seconds,
                    (draw.input.completed_tick as f32 + alpha)
                        * simulation_clock::TICK_DURATION.as_secs_f32()
                );
            }
        }
        if let Some(root) = first {
            assert_ne!(sword.world_from_actor, root);
        } else {
            first = Some(sword.world_from_actor);
        }
    }
    assert!(
        replays > PLAYERS as usize,
        "the comparison must exercise real equipment hits"
    );
}

#[test]
fn controller_clocks_stay_live_when_the_body_pose_is_held() {
    let mut files = pack_files();
    let (_, bytes) = files
        .iter_mut()
        .find(|(path, _)| path.as_ref() == "render_controllers/fixture.json")
        .unwrap();
    let mut data: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    data["render_controllers"]["controller.render.worn"]["overlay_color"] =
        serde_json::json!({"r": "query.frame_alpha", "g": 0.0, "b": 0.0, "a": 1.0});
    *bytes = serde_json::to_vec(&data).unwrap();
    let mut arena = Arena::with_pack(files);
    arena.frame(0.2, Some(1000));
    let next = arena.frame(0.4, Some(1000));
    assert!(next.work.held > 0);
    assert!(
        next.replayed.is_empty(),
        "the held controller still reads frame time"
    );
}

#[test]
fn changes_to_pose_appearance_and_stacks_discard_the_previous_assembly() {
    let mut arena = Arena::new();
    let id = PLAYERS;
    let draw = |arena: &mut Arena| arena.draw(0.5, Some(1000), None, 0);
    let warm = |arena: &mut Arena| {
        draw(arena);
        assert!(draw(arena).replayed.contains(&id));
    };
    warm(&mut arena);
    arena
        .caches
        .equipment
        .as_mut()
        .unwrap()
        .set_show_custom_item_models(!ui::DEFAULT_SHOW_CUSTOM_ITEM_MODELS);
    assert!(!draw(&mut arena).replayed.contains(&id));
    warm(&mut arena);
    arena.tick();
    assert!(!draw(&mut arena).replayed.contains(&id));
    warm(&mut arena);
    arena.submit(hand_event(id, enchanted(SWORD)));
    let changed = draw(&mut arena);
    assert!(!changed.replayed.contains(&id));
    assert!(changed.batch.submissions.iter().any(|draw| {
        draw.input.identity.runtime_id == id
            && draw.input.identity.layer == LAYER_MAIN_HAND
            && draw.material.glint.texture == render_model::GlintTexture::Item
    }));
    warm(&mut arena);
    arena.submit(WorldEvent::ArmorEquipment(Box::new(
        protocol::ArmorEquipmentEvent {
            actor_runtime_id: id,
            helmet: Default::default(),
            chestplate: stack(CHESTPLATE),
            leggings: stack(ARMOR[2]),
            boots: stack(ARMOR[3]),
            body: Default::default(),
        },
    )));
    let changed = draw(&mut arena);
    assert!(!changed.replayed.contains(&id));
    assert_eq!(
        changed
            .batch
            .submissions
            .iter()
            .filter(|draw| {
                draw.input.identity.runtime_id == id && is_armor_layer(draw.input.identity.layer)
            })
            .count(),
        3
    );
    warm(&mut arena);
    arena.submit(WorldEvent::Actor(ActorEvent::Skin {
        uuid: (id as u128).to_le_bytes(),
        skin: skin(999, false),
    }));
    prepare_player_crowd(&mut arena.stream, PLAYERS as usize);
    let reskinned = draw(&mut arena);
    assert!(!reskinned.replayed.contains(&id));
    assert_ne!(reskinned.batch.skin_layers, changed.batch.skin_layers);
    for event in [
        ActorEvent::Metadata(protocol::ActorMetadataUpdateEvent {
            dimension: 0,
            runtime_id: id,
            metadata: Arc::from([protocol::ActorMetadata {
                key: protocol_ids::ActorDataKey::Flags.wire_value(),
                value: protocol::ActorMetadataValue::Flags(
                    1 << protocol_ids::ActorFlag::OnFire.wire_value(),
                ),
            }]),
            properties: Arc::from([]),
            tick: 0,
        }),
        ActorEvent::Status(protocol::ActorStatusEvent {
            runtime_id: id,
            kind: protocol::ActorStatusKind::Hurt,
            data: 0,
        }),
    ] {
        warm(&mut arena);
        arena.submit(WorldEvent::Actor(event));
        assert!(!draw(&mut arena).replayed.contains(&id));
    }
}

/// Off hands can hold ordinary items, and only the using flag shows a use in one. Neither its
/// stack nor that flag may change under a replayed assembly.
#[test]
fn ordinary_offhand_items_replay_until_their_stack_or_use_changes() {
    let id = PLAYERS;
    let offhand = |stack| held_event(id, protocol::ActorHandedness::Left, stack);
    let using = |flags: u64| {
        WorldEvent::Actor(ActorEvent::Metadata(protocol::ActorMetadataUpdateEvent {
            dimension: 0,
            runtime_id: id,
            metadata: Arc::from([protocol::ActorMetadata {
                key: protocol_ids::ActorDataKey::Flags.wire_value(),
                value: protocol::ActorMetadataValue::Flags(flags),
            }]),
            properties: Arc::from([]),
            tick: 0,
        }))
    };
    let using_item = 1 << protocol_ids::ActorFlag::UsingItem.wire_value();
    let (mut warm, mut cold) = (Arena::new(), Arena::new());
    let sessions = [&warm, &cold].map(|arena| arena.stream.authority().actor_session_id());
    let event = |change| match change {
        "an item" => offhand(stack(SWORD)),
        "a glint" => offhand(enchanted(SWORD)),
        "a use" => using(using_item),
        "its end" => using(0),
        _ => offhand(Default::default()),
    };
    // Whether the off hand then draws an item and its glint, and whether the player settles: one
    // using an item may sample a fresh pose every frame.
    for (change, held, settles) in [
        ("an item", Some(false), true),
        ("a glint", Some(true), true),
        ("a use", Some(true), false),
        ("its end", Some(true), true),
        ("an emptied hand", None, true),
    ] {
        let mut replays = 0;
        warm.submit(event(change));
        cold.submit(event(change));
        for frame in 0..3 {
            cold.caches.scratch.invalidate_assemblies();
            let expected = cold.draw(0.5, Some(1000), None, 0);
            let actual = warm.draw(0.5, Some(1000), None, 0);
            assert_same_draws(&actual, &expected, sessions);
            let glint = |wanted: u8| {
                let mut draws = actual.batch.submissions.iter().filter(|draw| {
                    let identity = draw.input.identity;
                    (identity.runtime_id, identity.layer) == (id, wanted)
                });
                let glint = draws
                    .next()
                    .map(|draw| draw.material.glint.texture == render_model::GlintTexture::Item);
                assert!(draws.next().is_none(), "{change}: one draw a hand");
                glint
            };
            assert_eq!(glint(LAYER_OFF_HAND), held, "{change}");
            assert_eq!(glint(LAYER_MAIN_HAND), Some(false), "{change}");
            let replayed = actual.replayed.contains(&id);
            assert!(frame > 0 || !replayed, "{change} replayed the old assembly");
            replays += usize::from(replayed);
        }
        assert!(replays > 0 || !settles, "{change} never replays");
    }
}

#[test]
fn departed_players_expire_and_a_new_session_cannot_replay_old_layers() {
    let mut arena = Arena::new();
    arena.frame(0.25, Some(1000));
    assert!(!arena.frame(0.26, Some(1000)).replayed.is_empty());
    for id in 2..=PLAYERS {
        arena.submit(WorldEvent::Actor(ActorEvent::Remove(
            protocol::ActorRemoveEvent {
                dimension: 0,
                unique_id: id as i64,
            },
        )));
    }
    for _ in 0..8 {
        let frame = arena.draw(0.3, Some(1000), None, 0);
        assert!(
            frame
                .batch
                .submissions
                .iter()
                .all(|draw| draw.input.identity.runtime_id == 1)
        );
    }
    assert_eq!(arena.caches.scratch.retained_players(), (1, 1));
    let previous = arena.stream.authority().actor(1).unwrap().spawn_revision;
    arena.submit(WorldEvent::Actor(ActorEvent::Remove(
        protocol::ActorRemoveEvent {
            dimension: 0,
            unique_id: 1,
        },
    )));
    arena.submit(WorldEvent::Actor(ActorEvent::Spawn(spawn(
        1,
        ActorKind::Player {
            uuid: 1_u128.to_le_bytes(),
            username: "fixture".into(),
        },
        feet(1, 0),
    ))));
    arena.submit(hand_event(1, stack(SWORD)));
    prepare_player_crowd(&mut arena.stream, 1);
    assert_ne!(
        arena.stream.authority().actor(1).unwrap().spawn_revision,
        previous
    );
    let returned = arena.draw(0.3, Some(1000), None, 0);
    assert!(returned.replayed.is_empty());
    assert_eq!(returned.observed.len(), 1);
    assert!(
        returned
            .batch
            .submissions
            .iter()
            .all(|draw| !is_armor_layer(draw.input.identity.layer))
    );
    let mut next = Arena::new();
    next.caches.scratch = arena.caches.scratch;
    assert!(next.frame(0.3, Some(1000)).replayed.is_empty());
    assert_eq!(next.caches.scratch.reach_hits(), 0, "new session");
    next.caches.scratch = Default::default();
    assert_eq!(next.caches.scratch.retained_players(), (0, 0));
    assert!(next.frame(0.3, Some(1000)).replayed.is_empty());
}

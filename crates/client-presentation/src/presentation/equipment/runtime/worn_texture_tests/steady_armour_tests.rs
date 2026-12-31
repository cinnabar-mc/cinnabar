//! Stock-shaped armour on a moving player costs nothing between changes to what it draws.
use super::*;
use serde_json::{Value, json};

const HEAD: usize = 2;

/// A live replicated equipment entry, with the fixture helmet and a sword in its registry.
fn remote_actor(kind: protocol::ActorKind) -> chunk_pipeline::WorldStream {
    let mut stream = chunk_pipeline::WorldStream::new(protocol::WorldBootstrap {
        local_player_unique_id: 1,
        local_player_runtime_id: 1,
        dimension: 0,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: 0,
        block_network_ids_are_hashes: false,
    });
    assert!(stream.seed_item_registry(protocol::ItemRegistryEvent {
        entries: protocol::vanilla_item_registry(),
    }));
    stream
        .submit(
            1,
            protocol::WorldEvent::Actor(protocol::ActorEvent::Spawn(protocol::ActorSpawnEvent {
                dimension: 0,
                unique_id: 2,
                runtime_id: 2,
                kind,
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
    stream
}

/// A one-item network stack from the test registry.
fn stack(name: &str) -> protocol::NetworkItemStack {
    protocol::NetworkItemStack {
        network_id: protocol::vanilla_item_registry()
            .iter()
            .find(|entry| entry.identifier.as_ref() == name)
            .unwrap()
            .network_id,
        count: 1,
        ..Default::default()
    }
}

/// Reused layers draw exactly like the uncached builder, including after a style change.
#[test]
fn remote_assembly_follows_movement_and_expires_with_pose_pack_and_slots() {
    use crate::presentation::equipment::RemoteEquipment;
    use protocol::{ArmorEquipmentEvent, EquipmentEvent, WorldEvent};
    let mut stream = remote_actor(owner().kind);
    let armor = |helmet| {
        WorldEvent::ArmorEquipment(Box::new(ArmorEquipmentEvent {
            actor_runtime_id: 2,
            helmet,
            chestplate: Default::default(),
            leggings: Default::default(),
            boots: Default::default(),
            body: Default::default(),
        }))
    };
    stream
        .submit(2, armor(stack("minecraft:iron_helmet")))
        .unwrap();
    let mut remote = RemoteEquipment::default();
    let (mut runtime, pages) = startup_runtime(stock_shaped_pack());
    let mut body = player_body(&mut runtime);
    let names = [
        "root",
        "body",
        "head",
        "rightArm",
        "leftArm",
        "rightItem",
        "leftItem",
    ]
    .map(Box::<str>::from);
    let mut draw = |runtime: &mut EquipmentRuntime,
                    stream: &chunk_pipeline::WorldStream,
                    body: &render_model::ActorRigSubmission,
                    alpha| {
        remote.begin_frame(Some(stream));
        runtime.begin_frame();
        let (input, cache) = remote.resolve_for_draw(stream, 2);
        let owner = stream.authority().actor(2).unwrap();
        let rig = owner_rig(owner, &names, 3);
        let animation = EquipmentAnimation {
            owner,
            rig: &rig,
            frame_alpha: alpha,
            delta_seconds: 0.001,
        };
        let profile = render_api::CombatVisuals::Legacy112;
        let revision = stream.authority().actor_presentation_revision(2).unwrap();
        let selected = runtime.remote_layers(cache, body, input, profile, animation, revision);
        let fresh = runtime.layers_for_profile(body, input, profile, Some(animation));
        assert!(selected.layers == fresh.layers);
        let count = selected.layers.len();
        for layer in selected.layers {
            layer.submission.material.glint.strength = 0.125;
        }
        (cache.hits, count)
    };
    assert_eq!(draw(&mut runtime, &stream, &body, 0.1), (0, 1));
    body.world_from_actor[0][3] = 3.5;
    body.position_remainder = [0.0001; 3];
    body.input.identity.movement_revision += 1;
    body.overlay_rgba8 = 0xff00_00ff;
    body.light = render_model::pack_actor_light(4, 9);
    assert_eq!(draw(&mut runtime, &stream, &body, 0.3), (1, 1));
    body.overlay_rgba8 = 0;
    assert_eq!(draw(&mut runtime, &stream, &body, 0.5), (2, 1));
    Arc::make_mut(&mut body.input.current_bones)[HEAD].translation_scale[0] += 0.5;
    assert_eq!(draw(&mut runtime, &stream, &body, 0.6), (2, 1));
    assert_eq!(draw(&mut runtime, &stream, &body, 0.7), (3, 1));
    let (entities, catalog) = pack_catalog(stock_shaped_pack());
    let (_, locations) = pages.with_equipment_rasters(&EquipmentRuntime::pack_rasters(&catalog));
    runtime.set_pack_layer(Some((entities, Some(catalog), locations)));
    assert_eq!(draw(&mut runtime, &stream, &body, 0.8), (3, 1));
    stream
        .submit(
            3,
            WorldEvent::Equipment(EquipmentEvent {
                actor_runtime_id: 2,
                stack: stack("minecraft:diamond_sword"),
                inventory_slot: 0,
                selected_slot: 0,
                window_id: 0,
                handedness: Some(protocol::ActorHandedness::Right),
            }),
        )
        .unwrap();
    let (hits, equipped) = draw(&mut runtime, &stream, &body, 0.9);
    assert_eq!(hits, 0);
    stream.submit(4, armor(Default::default())).unwrap();
    assert_eq!(draw(&mut runtime, &stream, &body, 1.0), (0, equipped - 1));
}

/// A controller model can supply the helmet's parent on both a player and a stand.
/// Replacing that model in the same tick must rebind the helmet before the next draw.
#[test]
fn pack_equipment_reuses_stationary_roots_and_follows_a_replaced_model() {
    use super::owner_model_tests::model_layer;
    let (models, _) = pack_catalog(coat_pack("v.coat=0;"));
    let model = render_model::find_geometry_index(&models, "geometry.test.coat_helmet").unwrap();
    let names = ["body", "head"].map(Box::<str>::from);
    for kind in [
        owner().kind,
        protocol::ActorKind::Entity {
            identifier: "minecraft:armor_stand".into(),
        },
    ] {
        let stream = remote_actor(kind);
        let owner = stream.authority().actor(2).unwrap();
        let revision = stream.authority().actor_presentation_revision(2).unwrap();
        let mut files = stock_shaped_pack();
        files.retain(|(path, _)| !path.ends_with(".player.json"));
        let mut geometry: Value = serde_json::from_slice(&files[1].1).unwrap();
        geometry["minecraft:geometry"][0]["bones"][0]["binding"] = "'head'".into();
        files[1].1 = serde_json::to_vec(&geometry).unwrap();
        let (mut runtime, _) = pack_runtime(files);
        let body = player_body(&mut runtime);
        let kit = helmet();
        let mut cache = Default::default();
        let mut draw = |render: &[actor_animation::RenderTextureLayer], frame_alpha| {
            runtime.begin_frame();
            let rig = actor_animation::ActorRigSnapshot {
                render,
                animation_variables: actor_animation::ActorAnimationVariables::of_catalog(&models),
                ..owner_rig(owner, &names, 3)
            };
            let animation = EquipmentAnimation {
                owner,
                rig: &rig,
                frame_alpha,
                delta_seconds: 0.001,
            };
            let profile = render_api::CombatVisuals::Legacy112;
            let selected =
                runtime.remote_layers(&mut cache, &body, &kit, profile, animation, revision);
            let fresh = runtime.layers_for_profile(&body, &kit, profile, Some(animation));
            assert!(selected.layers == fresh.layers);
            let height = selected.layers[0].submission.input.current_bones[0].translation_scale[1];
            (cache.hits, height)
        };
        let low = [model_layer(model, 8.0)];
        let high = [model_layer(model, 24.0)];
        let (hits, start) = draw(&low, 0.1);
        assert_eq!(hits, 0);
        assert_eq!(draw(&[model_layer(model, 8.0)], 0.2), (1, start));
        let (hits, moved) = draw(&high, 0.3);
        assert_eq!(hits, 1);
        assert_ne!(moved, start);
        assert_eq!(draw(&high, 0.4), (2, moved));
        assert_eq!(draw(&[], 0.5).0, 2);
    }
}

/// The fixture helmet authored as stock armour is: a definition only players select, an always
/// playing offset clip and a texture that gives way to a trim.
fn stock_shaped_pack() -> Vec<(Box<str>, Vec<u8>)> {
    let mut files = coat_pack("v.coat=0;");
    accept_trims(&mut files);
    let mut ordinary: Value = serde_json::from_slice(&files[0].1).unwrap();
    let description = &mut ordinary["minecraft:attachable"]["description"];
    description["scripts"] = json!({"animate": ["offset"]});
    description["animations"] = json!({"offset": "animation.test.offset"});
    let mut player = ordinary.clone();
    let description = &mut player["minecraft:attachable"]["description"];
    description["identifier"] = "minecraft:iron_helmet.player".into();
    description["item"] =
        json!({"minecraft:iron_helmet": "query.owner_identifier == 'minecraft:player'"});
    files[0].1 = serde_json::to_vec(&ordinary).unwrap();
    files.push((
        "attachables/coat_helmet.player.json".into(),
        serde_json::to_vec(&player).unwrap(),
    ));
    files.push((
        "animations/offset.json".into(),
        serde_json::to_vec(&json!({"format_version": "1.8.0", "animations": {
            "animation.test.offset": {"loop": true, "bones": {"head": {"position": [
                "query.get_root_locator_offset('armor_offset.helmet', 0)", 0, 0
            ]}}}
        }}))
        .unwrap(),
    ));
    files
}

/// Every frame has its own tick fraction, so work keyed by it repeats for the whole crowd.
#[test]
fn stock_shaped_armour_on_a_moving_player_allocates_nothing_between_changes() {
    let (mut runtime, _) = startup_runtime(stock_shaped_pack());
    let mut body = player_body(&mut runtime);
    let mut turned = body.input.current_bones.to_vec();
    turned[HEAD].translation_scale[0] = 1.0;
    body.input.current_bones = turned.into();
    let (owner, input) = (owner(), helmet());
    let names = [
        "root",
        "body",
        "head",
        "rightArm",
        "leftArm",
        "rightItem",
        "leftItem",
    ]
    .map(Box::<str>::from);
    let mut draw = |tick, frame_alpha| {
        let rig = owner_rig(&owner, &names, tick);
        runtime.begin_frame();
        let layers = runtime.layers_for(
            &body,
            &input,
            Some(EquipmentAnimation {
                owner: &owner,
                rig: &rig,
                frame_alpha,
                delta_seconds: 0.004,
            }),
        );
        assert_eq!(layers.len(), 1);
        let drawn = &layers[0].submission.input;
        assert_eq!(drawn.previous_bones[0], body.input.previous_bones[HEAD]);
        assert_eq!(drawn.current_bones[0], body.input.current_bones[HEAD]);
    };
    for tick in 1..4 {
        draw(tick, 0.5);
    }
    let ((), allocations) = test_alloc::count(|| {
        for tick in 4..8 {
            for alpha in [0.1, 0.3, 0.6, 0.9] {
                draw(tick, alpha);
            }
        }
    });
    assert_eq!(allocations, 0);
}

/// Draws `input` on `count` players and returns each one's rig and artwork.
fn dress_crowd(
    runtime: &mut EquipmentRuntime,
    input: &ActorEquipmentInput,
    count: u64,
) -> Vec<(
    render_model::EntityRigId,
    render_model::ActorArtworkLocation,
)> {
    let body = player_body(runtime);
    (0..count)
        .map(|index| {
            let mut owner = owner();
            owner.runtime_id += index;
            let drawn = layers(runtime, &body, &owner, input, 1);
            assert_eq!(drawn.len(), 1, "player {index}");
            (drawn[0].submission.input.rig, drawn[0].location)
        })
        .collect()
}

/// Stock armour asks only for a player, so a crowd searches the catalogs once per item, and a
/// replaced pack is searched again.
#[test]
fn a_crowd_shares_one_search_for_each_stock_item() {
    let (mut runtime, base_pages) = startup_runtime(stock_shaped_pack());
    let startup = dress_crowd(&mut runtime, &helmet(), 40);
    assert_eq!(runtime.selection_searches(), 1);
    assert!(startup.iter().all(|drawn| *drawn == startup[0]));

    let (entities, catalog) = pack_catalog(stock_shaped_pack());
    let (_, locations) =
        base_pages.with_equipment_rasters(&EquipmentRuntime::pack_rasters(&catalog));
    runtime.set_pack_layer(Some((entities, Some(catalog), locations)));
    let packed = dress_crowd(&mut runtime, &helmet(), 40);
    assert_eq!(runtime.selection_searches(), 2);
    assert_ne!(packed[0], startup[0], "the pack's definition draws instead");
    assert!(packed.iter().all(|drawn| *drawn == packed[0]));
}

/// A condition that reads the slot or the player's own state is answered for every player.
#[test]
fn owner_specific_definitions_are_never_shared() {
    let item = "minecraft:iron_chestplate";
    let (mut runtime, base_pages) = startup_runtime(owner_armour_pack(item, false));
    let (entities, catalog) = pack_catalog(owner_armour_pack(item, true));
    let (_, locations) =
        base_pages.with_equipment_rasters(&EquipmentRuntime::pack_rasters(&catalog));
    runtime.set_pack_layer(Some((entities, Some(catalog), locations)));
    dress_crowd(&mut runtime, &worn_armour(item, 1), 5);
    assert_eq!(runtime.selection_searches(), 5);
}

/// Equal mob types share searches without borrowing the player's conditional definition.
#[test]
fn selections_are_scoped_to_the_owner_identifier() {
    let (mut runtime, _) = startup_runtime(stock_shaped_pack());
    let body = player_body(&mut runtime);
    let mut mob = owner();
    let kit = helmet();
    for identifier in ["minecraft:zombie", "minecraft:skeleton", "minecraft:zombie"] {
        mob.kind = protocol::ActorKind::Entity {
            identifier: identifier.into(),
        };
        mob.runtime_id += 1;
        assert_eq!(layers(&mut runtime, &body, &mob, &kit, 1).len(), 1);
    }
    assert_eq!(runtime.selection_searches(), 2);
    dress_crowd(&mut runtime, &kit, 2);
    assert_eq!(runtime.selection_searches(), 3);
}

/// Stock helmet scripts have no dependencies on the main hand's charging animation.
#[test]
fn static_helmet_ignores_the_main_hand_clock() {
    use crate::presentation::equipment::runtime::placement_cache::WornClocks;
    let (assets, _) = pack_catalog(stock_shaped_pack());
    let index = assets
        .attachable_rig_binding("minecraft:iron_helmet.player")
        .unwrap();
    let clocks = WornClocks::inspect(&assets, index).unwrap();
    let mut input = actor_animation::AttachableAnimationInput {
        use_elapsed_ticks: Some(5),
        max_use_ticks: 42,
        animation_frame: 3,
        ..Default::default()
    };
    clocks.apply(&mut input);
    assert_eq!(
        (
            input.use_elapsed_ticks,
            input.max_use_ticks,
            input.animation_frame
        ),
        (None, 0, 0)
    );
}

/// Empty slots skip equipment style resolution only when the actor is completely bare.
#[test]
fn every_attachment_slot_prevents_the_bare_body_shortcut() {
    let helmet = helmet().armor[0].take().unwrap();
    let mut input = ActorEquipmentInput::default();
    assert!(input.is_empty());
    for slot in 0..input.armor.len() {
        input.armor[slot] = Some(helmet.clone());
        assert!(!input.is_empty());
        input.armor[slot] = None;
    }
    input.body = Some(helmet.clone());
    assert!(!input.is_empty());
    input.main = input.body.take();
    assert!(!input.is_empty());
    input.off = input.main.take();
    assert!(!input.is_empty());
}

/// Worn animations retain exactly the clock values that can affect their output.
#[test]
fn worn_clips_keep_observed_clocks() {
    use crate::presentation::equipment::runtime::placement_cache::WornClocks;
    for (query, expected) in [
        ("query.get_animation_frame", (None, 0, 3)),
        ("query.main_hand_item_use_duration", (Some(5), 42, 0)),
        ("query.is_using_item", (Some(0), 0, 0)),
        ("context.is_first_person ? 1.0 : 2.0", (None, 0, 0)),
        ("query.get_animation_frame * 2.0", (None, 0, 3)),
    ] {
        let mut files = stock_shaped_pack();
        let (_, bytes) = files
            .iter_mut()
            .find(|(name, _)| name.as_ref() == "animations/offset.json")
            .unwrap();
        let mut file: Value = serde_json::from_slice(bytes).unwrap();
        file["animations"]["animation.test.offset"]["bones"]["head"]["position"][0] = json!(query);
        *bytes = serde_json::to_vec(&file).unwrap();
        let (assets, _) = pack_catalog(files);
        let index = assets
            .attachable_rig_binding("minecraft:iron_helmet.player")
            .unwrap();
        let clocks = WornClocks::inspect(&assets, index).unwrap();
        let mut input = actor_animation::AttachableAnimationInput {
            use_elapsed_ticks: Some(5),
            max_use_ticks: 42,
            animation_frame: 3,
            ..Default::default()
        };
        clocks.apply(&mut input);
        assert_eq!(
            (
                input.use_elapsed_ticks,
                input.max_use_ticks,
                input.animation_frame
            ),
            expected,
            "{query}"
        );
    }
}

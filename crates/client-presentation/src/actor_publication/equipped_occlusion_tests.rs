//! Terrain hides equipped players only when it covers everything they could draw.
use super::*;

/// Far enough behind the wall for its slab to separate the player from the camera.
const FEET: [f32; 3] = [0.0, 0.0, -10.0];
const SWORD: &str = "minecraft:iron_sword";
const CHESTPLATE: &str = "minecraft:iron_chestplate";
const ELYTRA: &str = "minecraft:elytra";

/// Covers the bare body alone, so anything drawn past it pokes out from behind the corner.
fn narrow_wall(cell: [i32; 3]) -> bool {
    cell[2] == -5 && (-2..=1).contains(&cell[0])
}

/// Covers the player with everything a known attachment could reach.
fn wide_wall(cell: [i32; 3]) -> bool {
    cell[2] == -5 && (-12..=11).contains(&cell[0])
}

/// One remote player at [`FEET`] with `skin`, and the art it is sampled with.
fn world(skin: protocol::PlayerSkin) -> (WorldStream, ActorArtworkPages) {
    world_at(skin, FEET)
}

/// One remote player at `feet` with `skin`, and the art it is sampled with.
fn world_at(skin: protocol::PlayerSkin, feet: [f32; 3]) -> (WorldStream, ActorArtworkPages) {
    let (assets, artwork) = catalog(None, true, "Geometry.default");
    let mut stream = player_world(&assets, 0, |_| skin.clone(), feet);
    let entries: Vec<_> = protocol::vanilla_item_registry()
        .iter()
        .filter(|entry| [SWORD, CHESTPLATE, ELYTRA].contains(&entry.identifier.as_ref()))
        .cloned()
        .collect();
    assert_eq!(entries.len(), 3, "the registry names every fixture item");
    assert!(stream.seed_item_registry(protocol::ItemRegistryEvent {
        entries: entries.into(),
    }));
    (stream, artwork)
}

/// A single `identifier` stack as the server sends it.
fn stack(identifier: &str) -> protocol::NetworkItemStack {
    let network_id = protocol::vanilla_item_registry()
        .iter()
        .find(|entry| entry.identifier.as_ref() == identifier)
        .unwrap()
        .network_id;
    protocol::NetworkItemStack {
        network_id,
        count: 1,
        ..Default::default()
    }
}

/// Puts a sword in the player's main hand.
fn hold_sword(stream: &mut WorldStream) {
    stream
        .submit(
            3,
            WorldEvent::Equipment(protocol::EquipmentEvent {
                actor_runtime_id: 1,
                stack: stack(SWORD),
                inventory_slot: 0,
                selected_slot: 0,
                window_id: 0,
                handedness: Some(protocol::ActorHandedness::Right),
            }),
        )
        .unwrap();
    assert!(
        crate::presentation::equipment::remote_input(stream, 1)
            .main
            .is_some()
    );
}

/// Puts `identifier` in the player's chest slot.
fn wear(stream: &mut WorldStream, identifier: &str) {
    stream
        .submit(
            3,
            WorldEvent::ArmorEquipment(Box::new(protocol::ArmorEquipmentEvent {
                actor_runtime_id: 1,
                helmet: Default::default(),
                chestplate: stack(identifier),
                leggings: Default::default(),
                boots: Default::default(),
                body: Default::default(),
            })),
        )
        .unwrap();
    assert!(crate::presentation::equipment::remote_input(stream, 1).armor[1].is_some());
}

/// An attachable drawing one cube `width` pixels wide on the bone named `bone`.
fn attachable(
    identifier: &str,
    bone: &str,
    width: i32,
) -> (
    Arc<assets::RuntimeEntityAssets>,
    Arc<assets::RuntimeEquipmentCatalog>,
) {
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(16, 16, image::Rgba([180, 80, 20, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let geometry = if identifier == ELYTRA {
        assets::ELYTRA_GEOMETRY_IDENTIFIER
    } else {
        "geometry.worn_fixture"
    };
    let files: Vec<(Box<str>, Vec<u8>)> = vec![
        (
            "attachables/fixture.json".into(),
            serde_json::to_vec(&serde_json::json!({
                "format_version": "1.10.0", "minecraft:attachable": {"description": {
                    "identifier": identifier, "materials": {"default": "armor"},
                    "textures": {"default": "textures/worn"},
                    "geometry": {"default": geometry},
                    "render_controllers": ["controller.render.worn"]
                }}
            }))
            .unwrap(),
        ),
        (
            "models/entity/worn.json".into(),
            serde_json::to_vec(&serde_json::json!({
                "format_version": "1.12.0", "minecraft:geometry": [{
                    "description": {"identifier": geometry, "texture_width": 16, "texture_height": 16},
                    "bones": [{"name": bone, "pivot": [0, 24, 0], "cubes": [
                        {"origin": [-width / 2, 12, -2], "size": [width, 12, 4], "uv": [0, 0]}
                    ]}]
                }]
            }))
            .unwrap(),
        ),
        (
            "render_controllers/worn.json".into(),
            serde_json::to_vec(&serde_json::json!({
                "format_version": "1.8.0", "render_controllers": {"controller.render.worn": {
                    "geometry": "Geometry.default",
                    "materials": [{"*": "Material.default"}], "textures": ["Texture.default"]
                }}
            }))
            .unwrap(),
        ),
        ("textures/worn.png".into(), png.into_inner()),
    ];
    let pack = pack_entity_compiler::compile_actor_pack(files)
        .unwrap()
        .unwrap();
    let catalog = assets::RuntimeEquipmentCatalog::from_parts(
        pack.identity,
        pack.equipment_bindings,
        pack.equipment_textures,
    )
    .unwrap();
    (
        Arc::new(assets::RuntimeEntityAssets::from_compiled(pack.entities).unwrap()),
        Arc::new(catalog),
    )
}

/// An equipment runtime whose built-in catalog holds only `definition`.
fn equipment(
    definition: Option<(
        Arc<assets::RuntimeEntityAssets>,
        Arc<assets::RuntimeEquipmentCatalog>,
    )>,
) -> EquipmentRuntime {
    let (entities, catalog) = match definition {
        Some((entities, catalog)) => (entities, Some(catalog)),
        None => (catalog(None, true, "Geometry.default").0, None),
    };
    let icons = Arc::new(
        assets::RuntimeIconCatalog::decode(
            &assets::encode_icon_catalog([1; 32], &[], &[]).unwrap(),
        )
        .unwrap(),
    );
    EquipmentRuntime::build(entities, catalog, icons, None, None, Default::default()).0
}

/// Whether production sampling still draws the player from behind `wall`.
fn drawn(
    caches: &mut Caches,
    stream: &WorldStream,
    artwork: &ActorArtworkPages,
    wall: fn([i32; 3]) -> bool,
) -> bool {
    caches.wall = Some(wall);
    let (sampled, _) = caches.sample(stream, artwork, 0.5);
    let drawn = !sampled.remotes.is_empty();
    assert_eq!(
        sampled.occlusion.hidden_by_occlusion,
        u32::from(!drawn),
        "only the wall may remove this player"
    );
    drawn
}

/// Requires a wall over the full reach to hide the player and one over the bare body not to.
fn assert_hidden_only_when_covered(
    caches: &mut Caches,
    stream: &WorldStream,
    artwork: &ActorArtworkPages,
    what: &str,
) {
    assert!(
        !drawn(caches, stream, artwork, wide_wall),
        "a wall covers the player and their {what}"
    );
    assert!(
        drawn(caches, stream, artwork, narrow_wall),
        "the {what} could reach past the corner"
    );
}

#[test]
fn a_bare_player_hides_behind_a_wall_just_wider_than_the_body() {
    let (stream, artwork) = world(skin(1, false));
    assert!(!drawn(
        &mut Caches::default(),
        &stream,
        &artwork,
        narrow_wall
    ));
}

#[test]
fn a_held_weapon_widens_the_wall_that_hides_its_player() {
    let (mut stream, artwork) = world(skin(1, false));
    hold_sword(&mut stream);
    let mut caches = Caches {
        equipment: Some(equipment(None)),
        ..Default::default()
    };
    assert_hidden_only_when_covered(&mut caches, &stream, &artwork, "sword");
}

#[test]
fn armor_is_measured_from_the_model_it_draws() {
    let (mut stream, artwork) = world(skin(1, false));
    wear(&mut stream, CHESTPLATE);
    let mut caches = Caches {
        equipment: Some(equipment(Some(attachable(CHESTPLATE, "body", 64)))),
        ..Default::default()
    };
    assert_hidden_only_when_covered(&mut caches, &stream, &artwork, "oversized chestplate");
}

#[test]
fn elytra_wings_widen_the_wall_that_hides_their_player() {
    let (mut stream, artwork) = world(skin(1, false));
    wear(&mut stream, ELYTRA);
    let mut caches = Caches {
        equipment: Some(equipment(Some(attachable(ELYTRA, "body", 8)))),
        ..Default::default()
    };
    assert_hidden_only_when_covered(&mut caches, &stream, &artwork, "wings");
}

#[test]
fn a_cape_widens_the_wall_that_hides_its_player() {
    let protocol::PlayerSkin::Standard(mut skin) = skin(1, false) else {
        unreachable!()
    };
    skin.cape = Some(render_api::CapeImage {
        width: 64,
        height: 32,
        rgba8: [50, 180, 90, 255].repeat(64 * 32).into(),
    });
    let (stream, artwork) = world(protocol::PlayerSkin::Standard(skin));
    let mut caches = Caches {
        cape_reach: 1.25,
        ..Default::default()
    };
    assert_hidden_only_when_covered(&mut caches, &stream, &artwork, "cape");
}

#[test]
fn rigid_cosmetics_are_measured_and_free_moving_ones_keep_the_player_drawn() {
    use render_model::hats::fixture;
    let (stream, artwork) = world(skin(1, false));
    let spawn_revision = stream.authority().actor(1).unwrap().spawn_revision;
    let wearing = |hat| Caches {
        remote_hats: vec![RemoteHat {
            runtime_id: 1,
            spawn_revision,
            hat,
        }],
        ..Default::default()
    };
    assert_hidden_only_when_covered(
        &mut wearing(fixture::rigid()),
        &stream,
        &artwork,
        "rigid cosmetic",
    );
    for hat in [
        fixture::ground_companion(),
        fixture::cloth(),
        fixture::dragon_wings(),
        fixture::sparkling_crown(),
    ] {
        assert!(
            drawn(&mut wearing(hat), &stream, &artwork, wide_wall),
            "{} has no bounded reach",
            hat.descriptor().id
        );
    }
}

#[test]
fn models_of_unknown_extent_keep_the_player_drawn_behind_any_wall() {
    // A server pack's held model is posed by its own animations.
    let (mut stream, artwork) = world(skin(1, false));
    hold_sword(&mut stream);
    let mut runtime = equipment(None);
    let (entities, catalog) = attachable(SWORD, "rightitem", 8);
    let (_, locations) = ActorArtworkPages::default()
        .with_equipment_rasters(&EquipmentRuntime::pack_rasters(&catalog));
    runtime.set_pack_layer(Some((entities, Some(catalog), locations)));
    let mut caches = Caches {
        equipment: Some(runtime),
        ..Default::default()
    };
    assert!(drawn(&mut caches, &stream, &artwork, wide_wall));

    // An armor bone the wearer lacks is placed by the attachable, not the wearer's pose.
    let (mut stream, artwork) = world(skin(1, false));
    wear(&mut stream, CHESTPLATE);
    let mut caches = Caches {
        equipment: Some(equipment(Some(attachable(CHESTPLATE, "banner", 8)))),
        ..Default::default()
    };
    assert!(drawn(&mut caches, &stream, &artwork, wide_wall));
}

/// The persona fixture with its base or animated-face visibility box removed.
fn persona_without_bounds(model: &str) -> protocol::PlayerSkin {
    let protocol::PlayerSkin::Standard(mut skin) = persona_skin() else {
        unreachable!()
    };
    let source = Arc::make_mut(skin.geometry.as_mut().unwrap());
    let mut data: serde_json::Value = serde_json::from_str(&source.geometry_data).unwrap();
    for geometry in data["minecraft:geometry"].as_array_mut().unwrap() {
        let description = geometry["description"].as_object_mut().unwrap();
        if description["identifier"] == model {
            description.retain(|field, _| !field.starts_with("visible_bounds"));
        }
    }
    source.geometry_data = data.to_string().into();
    protocol::PlayerSkin::Standard(skin)
}

#[test]
fn persona_layers_hide_with_their_boxes_and_unbounded_skins_stay_drawn() {
    // The persona box is ten blocks to each side, so it needs distance to sit behind the wall.
    let far = [0.0, 0.0, -60.0];
    let (stream, artwork) = world_at(persona_skin(), far);
    assert_eq!(
        stream.authority().actor_rig(1).unwrap().skin_layers.len(),
        1
    );
    assert!(!drawn(&mut Caches::default(), &stream, &artwork, wide_wall));
    for model in ["geometry.fixture_1", "geometry.face"] {
        let (stream, artwork) = world_at(persona_without_bounds(model), far);
        assert!(
            drawn(&mut Caches::default(), &stream, &artwork, wide_wall),
            "{model} without an authored box has no known extent"
        );
    }
}

/// Hiding a body must leave name tags, picks and the actor's own ticks untouched.
#[test]
fn hiding_an_equipped_player_leaves_simulation_and_picks_unchanged() {
    let run = |wall: Option<fn([i32; 3]) -> bool>| {
        let (mut stream, artwork) = world(skin(1, false));
        hold_sword(&mut stream);
        let mut caches = Caches {
            equipment: Some(equipment(None)),
            wall,
            ..Default::default()
        };
        let mut states = Vec::new();
        for _ in 0..4 {
            let bodies = caches.sample(&stream, &artwork, 0.5).0.remotes.len();
            assert_eq!(bodies, usize::from(wall.is_none()));
            stream.advance_actor_interpolation_ticks(1);
            let authority = stream.authority();
            let actor = authority.actor(1).unwrap();
            states.push((
                authority.actor_rig(1).unwrap().completed_tick,
                authority.pick_motion(actor),
                actor_animation::AnimatedActor::bounding_box(actor),
                actor.interpolated_position(0.5),
            ));
        }
        states
    };
    assert_eq!(run(None), run(Some(wide_wall)));
}

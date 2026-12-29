//! Terrain hides equipped actors only when it covers everything they could draw.
use super::*;

#[path = "ffa_crowd_tests.rs"]
mod ffa_crowd;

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
    seed_equipment(&mut stream);
    (stream, artwork)
}

/// Shares the same item facts between player and mob equipment.
fn seed_equipment(stream: &mut WorldStream) {
    let mut entries: Vec<_> = protocol::vanilla_item_registry()
        .iter()
        .filter(|entry| [SWORD, CHESTPLATE, ELYTRA].contains(&entry.identifier.as_ref()))
        .cloned()
        .collect();
    // The fixture pack has no item visuals, so the sword's upright grip comes from the server.
    for entry in &mut entries {
        if entry.identifier.as_ref() == SWORD {
            entry.components = Some(Arc::new(protocol::ItemComponents {
                hand_equipped: Some(true),
                hand_equipped_declared: true,
                ..Default::default()
            }));
        }
    }
    assert_eq!(entries.len(), 3, "the registry names every fixture item");
    assert!(stream.seed_item_registry(protocol::ItemRegistryEvent {
        entries: entries.into(),
    }));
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
    attachable_with_material(identifier, bone, width, None)
}

/// [`attachable`] drawn with a pack material of the given fields instead of the stock armor one.
fn attachable_with_material(
    identifier: &str,
    bone: &str,
    width: i32,
    fields: Option<serde_json::Value>,
) -> (
    Arc<assets::RuntimeEntityAssets>,
    Arc<assets::RuntimeEquipmentCatalog>,
) {
    let material = if fields.is_some() {
        "worn_fixture"
    } else {
        "armor"
    };
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(16, 16, image::Rgba([180, 80, 20, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let geometry = if identifier == ELYTRA {
        assets::ELYTRA_GEOMETRY_IDENTIFIER
    } else {
        "geometry.worn_fixture"
    };
    let mut files: Vec<(Box<str>, Vec<u8>)> = vec![
        (
            "attachables/fixture.json".into(),
            serde_json::to_vec(&serde_json::json!({
                "format_version": "1.10.0", "minecraft:attachable": {"description": {
                    "identifier": identifier, "materials": {"default": material},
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
    if let Some(fields) = fields {
        files.push((
            "materials/worn.material".into(),
            serde_json::to_vec(&serde_json::json!({"materials": {
                "version": "1.0.0", "worn_fixture:entity_alphatest": fields
            }}))
            .unwrap(),
        ));
    }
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

/// An equipment runtime whose server pack holds only `definition`.
fn pack_equipment(
    (entities, catalog): (
        Arc<assets::RuntimeEntityAssets>,
        Arc<assets::RuntimeEquipmentCatalog>,
    ),
) -> EquipmentRuntime {
    let mut runtime = equipment(None);
    let (_, locations) = ActorArtworkPages::default()
        .with_equipment_rasters(&EquipmentRuntime::pack_rasters(&catalog));
    runtime.set_pack_layer(Some((entities, Some(catalog), locations)));
    runtime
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
fn a_static_pack_model_hides_only_behind_a_wall_covering_its_reach() {
    let (mut stream, artwork) = world(skin(1, false));
    hold_sword(&mut stream);
    let mut caches = Caches {
        equipment: Some(pack_equipment(attachable(SWORD, "rightitem", 8))),
        ..Default::default()
    };
    assert_hidden_only_when_covered(&mut caches, &stream, &artwork, "pack sword");
}

#[test]
fn models_of_unknown_extent_keep_the_player_drawn_behind_any_wall() {
    // An armor bone the wearer lacks is placed by the attachable, not the wearer's pose.
    let (mut stream, artwork) = world(skin(1, false));
    wear(&mut stream, CHESTPLATE);
    let mut caches = Caches {
        equipment: Some(equipment(Some(attachable(CHESTPLATE, "banner", 8)))),
        ..Default::default()
    };
    assert!(drawn(&mut caches, &stream, &artwork, wide_wall));
}

/// Pack armor that ignores terrain depth stays visible through any wall.
#[test]
fn see_through_pack_armor_keeps_its_player_drawn_behind_any_wall() {
    let (mut stream, artwork) = world(skin(1, false));
    wear(&mut stream, CHESTPLATE);
    for (fields, see_through) in [
        (serde_json::json!({"depthFunc": "LessEqual"}), false),
        (serde_json::json!({"depthFunc": "Always"}), true),
        (serde_json::json!({"+states": ["DisableDepthTest"]}), true),
    ] {
        let armor = attachable_with_material(CHESTPLATE, "body", 8, Some(fields.clone()));
        let mut caches = Caches {
            equipment: Some(pack_equipment(armor)),
            ..Default::default()
        };
        // The second frame reads the cached measurement.
        for _ in 0..2 {
            assert_eq!(
                drawn(&mut caches, &stream, &artwork, wide_wall),
                see_through,
                "{fields}"
            );
        }
    }
}

/// Sets the fixture actor's replicated fire flag.
fn ignite(stream: &mut WorldStream) {
    stream
        .submit(
            stream.committed_sequence() + 1,
            WorldEvent::Actor(ActorEvent::Metadata(protocol::ActorMetadataUpdateEvent {
                dimension: 0,
                runtime_id: 1,
                metadata: Arc::from([protocol::ActorMetadata {
                    key: protocol_ids::ActorDataKey::Flags.wire_value(),
                    value: protocol::ActorMetadataValue::Flags(
                        1 << protocol_ids::ActorFlag::OnFire.wire_value(),
                    ),
                }]),
                properties: Arc::from([]),
                tick: 0,
            })),
        )
        .unwrap();
}

/// Flames extend past the body's measured box.
#[test]
fn a_burning_player_stays_drawn_behind_any_wall() {
    let (mut stream, artwork) = world(skin(1, false));
    let mut caches = Caches::default();
    assert!(!drawn(&mut caches, &stream, &artwork, wide_wall));
    ignite(&mut stream);
    assert!(drawn(&mut caches, &stream, &artwork, wide_wall));
}

/// Fire and emotes defer culling but cannot take a visible player's skin slot.
#[test]
fn layered_players_behind_the_camera_release_batched_and_immediate_skins() {
    let count = render_model::MAX_PLAYER_SKIN_SLOTS as u64 + 2;
    let (assets, artwork) = catalog(
        None,
        true,
        "query.frame_alpha > 0.75 ? Geometry.wide : Geometry.default",
    );
    let mut stream = crowd_world(
        &assets,
        count,
        |id| skin(id, false),
        |id| [0.0, 0.0, if id <= 2 { 20.0 } else { -30.0 }],
    );
    ignite(&mut stream);
    let mut caches = Caches {
        remote_emotes: vec![RemoteEmote {
            runtime_id: 2,
            spawn_revision: stream.authority().actor(2).unwrap().spawn_revision,
            emote: cosmetics::test_support::playback_emote(),
            elapsed: 0.1,
        }],
        ..Default::default()
    };
    let (sampled, _) = caches.sample(&stream, &artwork, 0.5);
    let drawn = sampled
        .remotes
        .iter()
        .map(|body| body.submission.input.identity.runtime_id);
    assert!(drawn.eq(3..=count));
}

/// An emote can move the body anywhere; one left by an earlier spawn must not count.
#[test]
fn an_emoting_player_stays_drawn_behind_any_wall() {
    let (stream, artwork) = world(skin(1, false));
    let spawn_revision = stream.authority().actor(1).unwrap().spawn_revision;
    for (spawn_revision, emoting) in [(spawn_revision + 1, false), (spawn_revision, true)] {
        let mut caches = Caches {
            remote_emotes: vec![RemoteEmote {
                runtime_id: 1,
                spawn_revision,
                emote: cosmetics::test_support::playback_emote(),
                elapsed: 0.1,
            }],
            ..Default::default()
        };
        assert_eq!(drawn(&mut caches, &stream, &artwork, wide_wall), emoting);
    }
}

/// The line starts at its owner's hand, so only the owner's body must stay.
#[test]
fn a_player_with_a_cast_line_stays_drawn_behind_any_wall() {
    for (owner, cast) in [(99, false), (1, true)] {
        let (mut stream, artwork) = world(skin(1, false));
        // Behind the camera, so the hook itself never counts as a drawn body.
        let mut hook = spawn(
            3,
            ActorKind::Entity {
                identifier: "minecraft:fishing_hook".into(),
            },
            [0.0, 0.0, 20.0],
        );
        hook.metadata = Arc::from([protocol::ActorMetadata {
            key: protocol_ids::ActorDataKey::Owner.wire_value(),
            value: protocol::ActorMetadataValue::Long(owner),
        }]);
        stream
            .submit(3, WorldEvent::Actor(ActorEvent::Spawn(hook)))
            .unwrap();
        assert_eq!(
            drawn(&mut Caches::default(), &stream, &artwork, wide_wall),
            cast
        );
    }
}

/// Gives the production sampler a frame-dependent layer and a replicated baby flag.
fn mob(choice: &str, baby: bool, feet: [f32; 3]) -> (WorldStream, ActorArtworkPages) {
    let (assets, artwork) = catalog(Some("query.frame_alpha < 0.75"), true, choice);
    let mut stream = entity_world(&assets, feet);
    stream
        .submit(
            2,
            WorldEvent::Actor(ActorEvent::Metadata(protocol::ActorMetadataUpdateEvent {
                dimension: 0,
                runtime_id: 1,
                metadata: Arc::from([protocol::ActorMetadata {
                    key: protocol_ids::ActorDataKey::Flags.wire_value(),
                    value: protocol::ActorMetadataValue::Flags(
                        u64::from(baby) << protocol_ids::ActorFlag::Baby.wire_value(),
                    ),
                }]),
                properties: Arc::from([]),
                tick: 0,
            })),
        )
        .unwrap();
    stream.advance_actor_interpolation_frame(3);
    (stream, artwork)
}

/// An opaque slab saves all pose work. A partial wall must produce the unobstructed draw.
fn check_mob(caches: &mut Caches, stream: &WorldStream, artwork: &ActorArtworkPages) {
    caches.wall = Some(wide_wall);
    let hidden = caches.sample(stream, artwork, 0.5).0;
    assert_eq!(hidden.occlusion.hidden_by_occlusion, 1);
    assert!(hidden.remotes.is_empty());
    assert_eq!(caches.poses.presentation_builds(), 0);
    let frame = hidden.render_frame.unwrap();
    assert_eq!(frame.body_sample_count(), 0);
    assert_eq!(
        frame.remaining_ops(),
        actor_animation::MAX_MOLANG_OPS_PER_RENDER_FRAME
    );

    let mut draw = |wall| {
        caches.wall = wall;
        let mut sampled = caches.sample(stream, artwork, 0.5).0;
        let mut batch =
            select_actor_presentations(sampled.local_runtime_id, false, None, sampled.remotes);
        crate::presentation::entity_layers::apply_render_layers_cached(
            &mut batch,
            |id| sampled.render_frame.as_mut().unwrap().layers_with_skin(id),
            artwork,
            &mut crate::presentation::entity_layers::LayerPoseCache::default(),
        );
        assert_eq!(batch.submissions.len(), 1);
        assert_eq!(batch.submissions[0].route, ActorRigRoute::Compiled);
        assert_eq!(sampled.render_frame.unwrap().body_sample_count(), 1);
        batch.submissions
    };
    assert_eq!(draw(Some(narrow_wall)), draw(None));
}

#[test]
fn terrain_must_cover_both_adult_and_baby_models_before_pose_sampling() {
    let choice = "query.is_baby ? Geometry.wide : Geometry.default";
    for baby in [false, true] {
        let (stream, artwork) = mob(choice, baby, [0.0, 0.0, -30.0]);
        let world = stream.authority();
        let rig = world.actor_rig(1).unwrap();
        let (assets, base) = rig.geometry_source().unwrap();
        let selected = rig.render[0]
            .geometry
            .map_or(base, |geometry| geometry as usize);
        assert_eq!(
            assets.geometries()[selected].identifier.as_ref() == "geometry.wide",
            baby
        );
        assert!(world.actor_render_frame(0.5).may_replace_body_geometry(1));
        check_mob(&mut Caches::default(), &stream, &artwork);
    }
}

#[test]
fn held_and_worn_mob_items_are_culled_only_with_their_full_reach() {
    for armor in [false, true] {
        let (mut stream, artwork) = mob("Geometry.default", false, FEET);
        seed_equipment(&mut stream);
        let definition = if armor {
            wear(&mut stream, CHESTPLATE);
            Some(attachable(CHESTPLATE, "body", 64))
        } else {
            hold_sword(&mut stream);
            None
        };
        let mut caches = Caches {
            equipment: Some(equipment(definition)),
            ..Default::default()
        };
        check_mob(&mut caches, &stream, &artwork);
    }
}

#[test]
fn armor_alone_can_reach_the_frustum_even_when_the_mob_is_burning() {
    let (mut stream, artwork) = mob("Geometry.default", false, [8.0, 0.0, -5.0]);
    seed_equipment(&mut stream);
    let mut caches = Caches {
        equipment: Some(equipment(Some(attachable(CHESTPLATE, "body", 64)))),
        ..Default::default()
    };
    assert!(caches.sample(&stream, &artwork, 0.5).0.remotes.is_empty());
    wear(&mut stream, CHESTPLATE);
    assert_eq!(caches.sample(&stream, &artwork, 0.5).0.remotes.len(), 1);
    ignite(&mut stream);
    assert_eq!(caches.sample(&stream, &artwork, 0.5).0.remotes.len(), 1);
}

#[test]
fn fire_and_unbounded_items_bypass_only_terrain_occlusion() {
    for burning in [false, true] {
        for (feet, visible) in [(FEET, true), ([0.0, 0.0, 30.0], false)] {
            let (mut stream, artwork) = mob("Geometry.default", false, feet);
            seed_equipment(&mut stream);
            hold_sword(&mut stream);
            let equipment = if burning {
                ignite(&mut stream);
                equipment(None)
            } else {
                pack_equipment(attachable_with_material(
                    SWORD,
                    "rightitem",
                    8,
                    Some(serde_json::json!({"depthFunc": "Always"})),
                ))
            };
            let mut caches = Caches {
                equipment: Some(equipment),
                wall: Some(wide_wall),
                ..Default::default()
            };
            let sampled = caches.sample(&stream, &artwork, 0.5).0;
            assert_eq!(sampled.occlusion.candidates, 1);
            assert_eq!(sampled.occlusion.hidden_by_occlusion, 0);
            assert_eq!(sampled.remotes.len(), usize::from(visible));
            if !visible {
                assert_eq!(caches.poses.presentation_builds(), 0);
                assert_eq!(sampled.render_frame.unwrap().body_sample_count(), 0);
            }
        }
    }
}

/// A shader pack's shadow map draws hidden bodies too, so the frame must ignore terrain occlusion.
#[test]
fn a_shader_pack_camera_keeps_occluded_players() {
    use bevy::ecs::system::SystemState;
    use bevy::prelude::{PerspectiveProjection, Projection, Time, Transform, World};
    use bevy::time::Real;

    for shader_pack in [false, true] {
        let (mut stream, artwork) = world(skin(1, false));
        let (entities, _) = catalog(None, true, "Geometry.default");
        let mut world = World::new();
        let mut time = Time::<Real>::default();
        time.advance_by(simulation_clock::TICK_DURATION);
        world.insert_resource(time);
        world.insert_resource(render_scene::ActorArtworkResource(artwork));
        world.insert_resource(
            render_scene::ActorRenderScene::with_runtime_entity_assets(&entities).unwrap(),
        );
        world.insert_resource(HandRigBuilder::from_runtime_assets(&entities).unwrap());
        world.init_resource::<ActorFrameState>();
        world.init_resource::<PreparedActorPublication>();
        world.init_resource::<ActorFramePartialTick>();
        world.init_resource::<render_scene::HandRigScene>();
        world.init_resource::<crate::local_player::LocalAvatarPresentation>();
        world.init_resource::<crate::local_player::LocalAvatarVisibilityCarrier>();
        world.init_resource::<crate::camera::CameraSettingsAuthority>();
        world.init_resource::<crate::local_player::LocalViewPose>();
        let camera = world
            .spawn((
                Transform::from_translation(Vec3::Y),
                Projection::Perspective(PerspectiveProjection::default()),
                crate::camera::FlyCamera::default(),
            ))
            .id();
        if shader_pack {
            world
                .entity_mut(camera)
                .insert(render_scene::shaderpack::ShaderPackRendering);
        }
        let mut params = SystemState::<ActorFramePublication>::new(&mut world);
        let mut prepared_artwork = None;
        advance_actor_frame(
            ActorWorld {
                stream: Some(&mut stream),
                collisions: None,
                entity_assets: Some(&entities),
                pack_entities: None,
                session_items: None,
                prepared_actor_artwork: &mut prepared_artwork,
            },
            input(),
            |_| {},
            |_, _| (None, None),
            params.get_mut(&mut world).unwrap(),
        );
        prepare_actor_render_frame(
            ActorWorld {
                stream: Some(&mut stream),
                collisions: None,
                entity_assets: Some(&entities),
                pack_entities: None,
                session_items: None,
                prepared_actor_artwork: &mut prepared_artwork,
            },
            None,
            |_, _, _, _| true,
            None,
            params.get_mut(&mut world).unwrap(),
        );
        let drawn = world
            .resource::<PreparedActorPublication>()
            .submissions()
            .unwrap()
            .iter()
            .any(|body| body.input.identity.runtime_id == 1);
        assert_eq!(drawn, shader_pack);
    }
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

/// The equipment occlusion measures serves later frames until the player's stacks change.
#[test]
fn measured_equipment_lasts_until_it_changes() {
    use crate::presentation::equipment::REMOTE_RESOLUTIONS;
    let (mut stream, artwork) = world(skin(1, false));
    hold_sword(&mut stream);
    let mut caches = Caches {
        equipment: Some(equipment(None)),
        wall: Some(narrow_wall),
        ..Default::default()
    };
    for (held, resolutions) in [(true, 1), (true, 0), (false, 1), (false, 0)] {
        // Each tick proves the player against the wall again, which measures the equipment.
        stream.advance_actor_interpolation_ticks(1);
        if !held && resolutions == 1 {
            stream
                .submit(
                    4,
                    WorldEvent::Equipment(protocol::EquipmentEvent {
                        actor_runtime_id: 1,
                        stack: Default::default(),
                        inventory_slot: 0,
                        selected_slot: 0,
                        window_id: 0,
                        handedness: Some(protocol::ActorHandedness::Right),
                    }),
                )
                .unwrap();
        }
        let before = REMOTE_RESOLUTIONS.get();
        let (mut sampled, _) = caches.sample(&stream, &artwork, 0.5);
        assert_eq!(REMOTE_RESOLUTIONS.get() - before, resolutions);
        let worn = sampled.remote_equipment.resolve(&stream, 1);
        assert_eq!(worn.main.is_some(), held);
        assert_eq!(REMOTE_RESOLUTIONS.get() - before, resolutions);
        caches.scratch.recycle(
            sampled.java_posed,
            sampled.remote_skin_layers,
            sampled.remote_equipment,
            sampled.remotes,
        );
    }
}

/// A clear line of sight serves the rest of its tick, but a hidden player is proven every frame, so
/// one uncovered by a mined block or a step within a block shows at once.
#[test]
fn only_visible_verdicts_outlive_the_frame_that_proved_them() {
    let (mut stream, artwork) = world(skin(1, false));
    let mut caches = Caches::default();
    let mut sees = |stream: &WorldStream, wall: bool, eye: [f32; 3]| {
        caches.wall = wall.then_some(wide_wall as fn([i32; 3]) -> bool);
        let before = caches.proofs.get();
        let view = render_model::ActorCullView {
            camera_position: eye.into(),
            ..view()
        };
        let (sampled, _) = caches.sample_with_view(stream, &artwork, 0.5, Some(view));
        (!sampled.remotes.is_empty(), caches.proofs.get() - before)
    };
    let (eye, same_block, next_block) = ([0.1, 1.0, 0.0], [0.4, 1.2, 0.3], [-0.1, 1.0, 0.0]);
    assert_eq!(sees(&stream, false, eye), (true, 1));
    assert_eq!(sees(&stream, false, same_block), (true, 0));
    assert_eq!(sees(&stream, true, eye), (true, 0), "drawn until the tick");
    assert_eq!(sees(&stream, true, next_block), (false, 1));
    assert_eq!(sees(&stream, true, next_block), (false, 1));
    assert_eq!(sees(&stream, true, eye), (false, 1), "back in a block");
    assert_eq!(sees(&stream, false, next_block), (true, 1), "no pop-in");
    assert_eq!(sees(&stream, true, next_block), (true, 0));
    stream.advance_actor_interpolation_ticks(1);
    assert_eq!(sees(&stream, true, next_block), (false, 1));
}

/// A rig's bone envelope is measured once for its tick poses and matches a fresh measurement.
#[test]
fn bone_envelopes_are_measured_once_a_tick() {
    let (mut stream, _) = world(skin(1, false));
    let mut envelopes = occlusion::BoneEnvelopes::default();
    for tick in 1..=3_u64 {
        stream.advance_actor_interpolation_ticks(1);
        let rig = stream.authority().actor_rig(1).unwrap();
        let fresh = occlusion::BoneEnvelopes::default().of(&rig);
        for _ in 0..3 {
            envelopes.begin_frame();
            assert_eq!(envelopes.of(&rig), fresh);
        }
        assert_eq!(envelopes.hits, tick * 2, "tick {tick} measured once");
    }
}

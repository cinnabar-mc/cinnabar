//! Pack replacement must reach dropped geometry even when atlas regions stay unchanged.
use super::*;
use bevy::{ecs::system::SystemState, prelude::World};
use client_ui::ui_runtime::{
    UiRuntime,
    presentation::{SessionIcon, SessionIcons},
};

#[path = "pack_texture_tests/shield_tests.rs"]
mod shields;
#[path = "pack_texture_tests/trim_tests.rs"]
mod trims;

const ITEM: &str = "minecraft:stone";

/// Creates original one-pixel base artwork and an ordinary dropped stack.
fn fixture(metadata: u32) -> (UiPresentationRuntime, WorldStream) {
    fixture_item(ITEM, metadata, 0)
}

/// Supplies original artwork and a stack with the requested retained block runtime ID.
fn fixture_item(
    identifier: &str,
    metadata: u32,
    block_runtime_id: i32,
) -> (UiPresentationRuntime, WorldStream) {
    let catalog = assets::RuntimeIconCatalog::decode(
        &assets::encode_icon_catalog(
            [5; 32],
            &[assets::IconSprite {
                width: 1,
                height: 1,
                rgba8: Arc::from([20, 30, 40, 255]),
            }],
            &[assets::IconEntry {
                identifier: identifier.into(),
                metadata: 0,
                sprite: 0,
            }],
        )
        .unwrap(),
    )
    .unwrap();
    fixture_item_with_catalog(identifier, metadata, block_runtime_id, catalog)
}

/// Spawns a retained block item with the supplied original startup artwork.
fn fixture_with_catalog(
    metadata: u32,
    catalog: assets::RuntimeIconCatalog,
) -> (UiPresentationRuntime, WorldStream) {
    fixture_item_with_catalog(ITEM, metadata, 1, catalog)
}

/// Spawns a named item using original startup artwork and its retained block identity.
fn fixture_item_with_catalog(
    identifier: &str,
    metadata: u32,
    block_runtime_id: i32,
    catalog: assets::RuntimeIconCatalog,
) -> (UiPresentationRuntime, WorldStream) {
    let icons = UiPresentationRuntime::with_hud_and_icons(
        ui_engine::test_support::fixture_font(),
        client_ui::test_support::fixture_hud(),
        Arc::new(catalog),
    )
    .unwrap();
    let mut stream = stream(false, 1);
    let id = protocol::vanilla_item_registry()
        .iter()
        .find(|entry| entry.identifier.as_ref() == identifier)
        .unwrap()
        .network_id;
    stream
        .submit(
            1,
            protocol::WorldEvent::Actor(protocol::ActorEvent::Spawn(protocol::ActorSpawnEvent {
                dimension: 0,
                unique_id: 7,
                runtime_id: 7,
                kind: protocol::ActorKind::Entity {
                    identifier: "minecraft:item".into(),
                },
                position: [1.0, 2.0, 3.0],
                velocity: [0.0; 3],
                pitch: 0.0,
                yaw: 0.0,
                head_yaw: 0.0,
                body_yaw: 0.0,
                held_item: protocol::NetworkItemStack {
                    network_id: id,
                    metadata,
                    block_runtime_id,
                    count: 1,
                    ..Default::default()
                },
                metadata: Arc::from([]),
                attributes: Arc::from([]),
                properties: Arc::from([]),
                links: Arc::from([]),
            })),
        )
        .unwrap();
    (icons, stream)
}

/// Installs pack artwork through the same UI build boundary used by the client.
fn install(icons: &mut UiPresentationRuntime, color: Option<u8>, cube: bool, metadata: u32) {
    install_item(icons, ITEM, color, cube, metadata);
}

/// Installs one named item override through normal UI admission.
fn install_item(
    icons: &mut UiPresentationRuntime,
    identifier: &str,
    color: Option<u8>,
    cube: bool,
    metadata: u32,
) {
    let artwork = color.map(|color| {
        let [width, height] = assets::BLOCK_ITEM_SHEET_SIZE.map(u32::from);
        let sheet = SessionIcon {
            identifier: identifier.into(),
            metadata,
            width,
            height,
            rgba8: (0..width * height)
                .flat_map(|pixel| {
                    let face = (pixel / width / u32::from(assets::BLOCK_ITEM_FACE_SIDE))
                        * u32::from(assets::BLOCK_ITEM_SHEET_GRID[0])
                        + (pixel % width / u32::from(assets::BLOCK_ITEM_FACE_SIDE));
                    [color, face as u8, 80, 255]
                })
                .collect::<Vec<_>>()
                .into(),
        };
        Arc::new(SessionIcons {
            icons: vec![SessionIcon {
                identifier: identifier.into(),
                metadata,
                width: 1,
                height: 1,
                rgba8: Box::new([color, 0, 80, 255]),
            }],
            block_sheets: if cube { vec![sheet] } else { vec![] },
            ..Default::default()
        })
    });
    install_artwork(icons, artwork);
}

/// Replaces the session's whole icon set through normal UI admission.
fn install_artwork(icons: &mut UiPresentationRuntime, artwork: Option<Arc<SessionIcons>>) {
    let mut runtime = UiRuntime::new(1);
    runtime.set_session_icons(artwork);
    icons
        .build(
            &player_state::PlayerState::new(1),
            &runtime,
            0,
            [800, 600],
            ui::DpiScale::new(1.0).unwrap(),
        )
        .unwrap();
}

#[test]
fn dropped_pack_cubes_replace_all_faces_and_restore_base_after_removal() {
    let (mut icons, stream) = fixture(0);
    let mut world = World::new();
    world.init_resource::<DroppedItemScene>();
    let mut publisher = SystemState::<DroppedItemPublisher<'_, '_>>::new(&mut world);
    let mut previous = 0;
    for color in [Some(90), Some(160), None] {
        install(&mut icons, color, true, 0);
        publisher.get_mut(&mut world).unwrap().publish(
            Some(&icons),
            Some(&stream),
            None,
            (None, None),
            Default::default(),
            (None, Default::default()),
        );
        let scene = world.resource::<DroppedItemScene>();
        assert_eq!(scene.instances.len(), 1);
        assert!(scene.models_revision > previous);
        previous = scene.models_revision;
        let model = &scene.models[scene.instances[0].model as usize];
        match color {
            Some(color) => {
                let DroppedItemModel::Cube(cube) = model else {
                    panic!("pack block sheets must draw as cubes");
                };
                for (face, pixels) in cube.faces.iter().enumerate() {
                    assert!(
                        pixels
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .all(|pixel| *pixel == [color, face as u8, 80, 255])
                    );
                    assert_eq!(cube.tints[face], render_model::OPAQUE_WHITE);
                }
            }
            None => {
                let DroppedItemModel::NativeSprite(sprite) = model else {
                    panic!("removing a pack restores base artwork");
                };
                assert_eq!(sprite.rgba8.as_ref(), [20, 30, 40, 255]);
            }
        }
    }
}

#[test]
fn dropped_sprites_follow_pack_replacement_at_the_same_atlas_region() {
    let (mut icons, stream) = fixture(0);
    let mut world = World::new();
    world.init_resource::<DroppedItemScene>();
    let mut publisher = SystemState::<DroppedItemPublisher<'_, '_>>::new(&mut world);
    let mut region = None;
    for color in [90, 160] {
        install(&mut icons, Some(color), false, 0);
        let icon = icons.item_icon(ITEM, 0).unwrap();
        assert_eq!(*region.get_or_insert(icon), icon);
        publisher.get_mut(&mut world).unwrap().publish(
            Some(&icons),
            Some(&stream),
            None,
            (None, None),
            Default::default(),
            (None, Default::default()),
        );
        let scene = world.resource::<DroppedItemScene>();
        assert_eq!(scene.instances.len(), 1);
        let DroppedItemModel::NativeSprite(sprite) =
            &scene.models[scene.instances[0].model as usize]
        else {
            panic!("ordinary pack icons remain sprites");
        };
        assert_eq!(sprite.rgba8.as_ref(), [color, 0, 80, 255]);
    }
}

/// Packs hide an item's flat icon with alpha 1 texels, which the inventory page draws solid.
#[test]
fn faint_pack_icons_never_become_slabs_in_drops_or_frames() {
    let (mut icons, stream) = fixture(0);
    install_artwork(
        &mut icons,
        Some(Arc::new(SessionIcons {
            icons: vec![SessionIcon {
                identifier: ITEM.into(),
                metadata: 0,
                width: 2,
                height: 1,
                rgba8: [90_u8, 0, 80, 1].repeat(2).into(),
            }],
            cut_out: [Arc::from(ITEM)].into(),
            ..Default::default()
        })),
    );
    let mut world = World::new();
    world.init_resource::<DroppedItemScene>();
    world.insert_resource(render_scene::StaticItemPlacementsResource(
        render_model::StaticItemPlacements(vec![render_model::StaticItemPlacement {
            shield_pattern: None,
            trim: None,
            allow_block_models: false,
            identifier: ITEM.into(),
            metadata: 0,
            potted_block: None,
            carried_block: None,
            world_from_item: render_model::dropped_item_transform([10.0, 2.0, 3.0], 0.0, 1.0),
            world_from_block: None,
            light: None,
        }]),
    ));
    let mut publisher = SystemState::<DroppedItemPublisher<'_, '_>>::new(&mut world);
    publisher.get_mut(&mut world).unwrap().publish(
        Some(&icons),
        Some(&stream),
        None,
        (None, None),
        Default::default(),
        (None, Default::default()),
    );
    let scene = world.resource::<DroppedItemScene>();
    assert_eq!(scene.instances.len(), 2);
    for instance in scene.instances.iter() {
        let (DroppedItemModel::NativeSprite(sprite) | DroppedItemModel::Sprite(sprite)) =
            &scene.models[instance.model as usize]
        else {
            panic!("a flat pack icon stays a sprite");
        };
        assert_eq!(
            sprite.rgba8.as_ref(),
            [90_u8, 0, 80, 0].repeat(2),
            "every texel must be a hole"
        );
    }
}

#[test]
fn framed_cube_faces_follow_pack_replacement_and_removal() {
    let (mut icons, stream) = fixture(0);
    let mut world = World::new();
    world.init_resource::<DroppedItemScene>();
    world.insert_resource(render_scene::StaticItemPlacementsResource(
        render_model::StaticItemPlacements(vec![render_model::StaticItemPlacement {
            shield_pattern: None,
            trim: None,
            allow_block_models: true,
            identifier: ITEM.into(),
            metadata: 0,
            potted_block: None,
            carried_block: Some(assets::BlockVisualId(1)),
            world_from_item: render_model::dropped_item_transform([10.0, 2.0, 3.0], 0.0, 1.0),
            world_from_block: None,
            light: None,
        }]),
    ));
    let mut publisher = SystemState::<DroppedItemPublisher<'_, '_>>::new(&mut world);
    for color in [Some(90), Some(160), None] {
        install(&mut icons, color, true, 0);
        publisher.get_mut(&mut world).unwrap().publish(
            Some(&icons),
            Some(&stream),
            None,
            (None, None),
            Default::default(),
            (None, Default::default()),
        );
        let scene = world.resource::<DroppedItemScene>();
        let instance = scene
            .instances
            .iter()
            .find(|instance| instance.world_from_item[0][3] == 10.0)
            .expect("the framed item remains visible");
        match (color, &scene.models[instance.model as usize]) {
            (Some(color), DroppedItemModel::Cube(cube)) => {
                for (face, pixels) in cube.faces.iter().enumerate() {
                    assert!(
                        pixels
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .all(|pixel| *pixel == [color, face as u8, 80, 255])
                    );
                }
            }
            (None, DroppedItemModel::Sprite(sprite)) => {
                assert_eq!(sprite.rgba8.as_ref(), [20, 30, 40, 255])
            }
            _ => panic!("frames must retain the current pack's cube artwork"),
        }
    }
}

#[test]
fn dropped_cube_uses_exact_metadata_without_borrowing_another_variant() {
    for (metadata, sheet_metadata, custom) in [(7, 7, true), (7, 0, true), (3, 7, false)] {
        let (mut icons, stream) = fixture(metadata);
        install(&mut icons, Some(160), true, sheet_metadata);
        let mut world = World::new();
        world.init_resource::<DroppedItemScene>();
        let mut publisher = SystemState::<DroppedItemPublisher<'_, '_>>::new(&mut world);
        publisher.get_mut(&mut world).unwrap().publish(
            Some(&icons),
            Some(&stream),
            None,
            (None, None),
            Default::default(),
            (None, Default::default()),
        );
        let scene = world.resource::<DroppedItemScene>();
        assert_eq!(scene.instances.len(), 1);
        let model = &scene.models[scene.instances[0].model as usize];
        if custom {
            let DroppedItemModel::Cube(cube) = model else {
                panic!("matching pack sheet must replace the base");
            };
            assert_eq!(cube.faces[0][0], 160);
        } else {
            let DroppedItemModel::NativeSprite(sprite) = model else {
                panic!("an unrelated variant must retain base artwork");
            };
            assert_eq!(sprite.rgba8.as_ref(), [20, 30, 40, 255]);
        }
    }
}

/// Builds a dropped block with original startup cube artwork.
fn carried_fixture() -> (
    UiPresentationRuntime,
    WorldStream,
    Arc<RuntimeAssets>,
    [assets::IconSprite; 6],
) {
    let (compiled, records) = barrels();
    let assets = Arc::new(RuntimeAssets::decode(&assets::encode_blob(&compiled).unwrap()).unwrap());
    let visual = assets::BlockVisualId(
        records
            .iter()
            .find(|record| record.name.as_ref() == "minecraft:barrel")
            .unwrap()
            .sequential_id,
    );
    let tiles = std::array::from_fn(|face| assets::IconSprite {
        width: assets::BLOCK_ITEM_FACE_SIDE,
        height: assets::BLOCK_ITEM_FACE_SIDE,
        rgba8: [31 + face as u8, 70, 90, 255]
            .repeat(usize::from(assets::BLOCK_ITEM_FACE_SIDE).pow(2))
            .into(),
    });
    let catalog = assets::RuntimeIconCatalog::decode(
        &assets::encode_icon_catalog_with_gui_cube_sheets(
            assets.provenance().source_manifest_sha256,
            &[
                assets::IconSprite {
                    width: 1,
                    height: 1,
                    rgba8: Arc::from([20, 30, 40, 255]),
                },
                assets::compose_block_item_sheet(&tiles).unwrap(),
            ],
            &[assets::IconEntry {
                identifier: ITEM.into(),
                metadata: 0,
                sprite: 0,
            }],
            &[assets::IconBlockSheet { visual, sprite: 1 }],
            &[],
            &[],
            &[],
        )
        .unwrap(),
    )
    .unwrap();
    let (icons, mut stream) = fixture_with_catalog(0, catalog);
    stream.set_sequential_id_remap(assets::SequentialIdRemap::from_palette(
        vec![0, visual.0],
        visual.0 + 1,
    ));
    (icons, stream, assets, tiles)
}

#[test]
fn dropped_session_artwork_precedes_startup_carried_cubes() {
    let (mut icons, stream, assets, tiles) = carried_fixture();
    let mut world = World::new();
    world.init_resource::<DroppedItemScene>();
    world.insert_resource(ChunkTextureAssets::new(assets));
    let mut publisher = SystemState::<DroppedItemPublisher<'_, '_>>::new(&mut world);
    for (color, sheet) in [(Some(90), false), (Some(160), true), (None, false)] {
        install(&mut icons, color, sheet, 0);
        publisher.get_mut(&mut world).unwrap().publish(
            Some(&icons),
            Some(&stream),
            None,
            (None, None),
            Default::default(),
            (None, Default::default()),
        );
        let scene = world.resource::<DroppedItemScene>();
        assert_eq!(scene.instances.len(), 1);
        match (
            color,
            sheet,
            &scene.models[scene.instances[0].model as usize],
        ) {
            (Some(color), false, DroppedItemModel::NativeSprite(sprite)) => {
                assert_eq!(sprite.rgba8.as_ref(), [color, 0, 80, 255]);
            }
            (Some(color), true, DroppedItemModel::Cube(cube)) => {
                assert_eq!(cube.faces[0][0], color);
            }
            (None, _, DroppedItemModel::Cube(cube)) => {
                for (face, pixels) in cube.faces.iter().enumerate() {
                    assert_eq!(pixels.as_ref(), tiles[face].rgba8.as_ref());
                }
            }
            _ => panic!("session sheets and sprites must precede startup carried artwork"),
        }
    }
}

/// Keeps unrelated models demanded so only `free` atlas layers remain for item artwork.
fn pressured_cache(free: usize) -> ModelCache {
    let mut cache = ModelCache::default();
    cache.begin_frame();
    cache.finish_demand();
    for id in 0..(render_model::MAX_ITEM_LAYERS - 1 - free) as u32 {
        cache
            .model(
                ModelKey::Block { hashed: false, id },
                || render_model::dropped_item::ItemModelCost::new(1, 1, 4, 36),
                || {
                    Some(DroppedItemModel::Sprite(DroppedItemSprite {
                        width: 1,
                        height: 1,
                        rgba8: Arc::from([255; 4]),
                    }))
                },
            )
            .unwrap();
    }
    cache
}

#[test]
fn dropped_session_cube_uses_session_sprite_under_cache_pressure() {
    let (mut icons, stream) = fixture(0);
    install(&mut icons, Some(160), true, 0);
    let mut views = Vec::new();
    stream.authority().dropped_items_into(0.0, &mut views);
    let view = &views[0];
    let preparation = DropPreparation {
        view,
        native_origin: view.position,
        camera: None,
        frustum: None,
        mod_transform: None,
    };
    for free in 1..assets::BlockFace::ALL.len() {
        let mut cache = pressured_cache(free);
        let prepared =
            DroppedItemPublisher::dropped_model(&mut cache, &icons, None, None, None, &preparation)
                .expect("a refused cube must try its one-layer session sprite");
        let mut instances = Vec::new();
        prepared.append(view, &mut instances, |_| (0, 15));
        assert_eq!(instances.len(), 1);
        let DroppedItemModel::NativeSprite(sprite) = &cache.models[instances[0].model as usize]
        else {
            panic!("session sprite must precede startup artwork");
        };
        assert_eq!(sprite.rgba8.as_ref(), [160, 0, 80, 255]);
        assert_eq!(cache.budget_fallbacks, 1);
    }
}

#[test]
fn framed_session_cube_uses_session_sprite_under_cache_pressure() {
    let (mut icons, _) = fixture(0);
    install(&mut icons, Some(160), true, 0);
    let placement = render_model::StaticItemPlacement {
        shield_pattern: None,
        trim: None,
        allow_block_models: true,
        identifier: ITEM.into(),
        metadata: 0,
        potted_block: None,
        carried_block: Some(assets::BlockVisualId(1)),
        world_from_item: render_model::dropped_item_transform([0.0; 3], 0.0, 0.5),
        world_from_block: None,
        light: None,
    };
    for free in 1..assets::BlockFace::ALL.len() {
        let mut cache = pressured_cache(free);
        let model = DroppedItemPublisher::placement_model(
            &mut cache,
            &icons,
            None,
            &placement,
            icons.startup_item_icon(ITEM, 0),
        )
        .expect("a refused framed cube must try its one-layer session sprite");
        let DroppedItemModel::Sprite(sprite) = &cache.models[model as usize] else {
            panic!("session sprite must precede startup artwork");
        };
        assert_eq!(sprite.rgba8.as_ref(), [160, 0, 80, 255]);
        assert_eq!(cache.budget_fallbacks, 1);
    }
}

#[test]
fn refused_session_artwork_reuses_resident_startup_sprites() {
    let (mut icons, stream) = fixture(0);
    install(&mut icons, Some(160), true, 0);
    let startup_icon = icons.startup_item_icon(ITEM, 0).unwrap();
    assert_ne!(Some(startup_icon), icons.session_item_icon(ITEM, 0));
    let mut views = Vec::new();
    stream.authority().dropped_items_into(0.0, &mut views);
    let view = &views[0];
    let preparation = DropPreparation {
        view,
        native_origin: view.position,
        camera: None,
        frustum: None,
        mod_transform: None,
    };
    let placement = render_model::StaticItemPlacement {
        shield_pattern: None,
        trim: None,
        allow_block_models: true,
        identifier: ITEM.into(),
        metadata: 0,
        potted_block: None,
        carried_block: Some(assets::BlockVisualId(1)),
        world_from_item: render_model::dropped_item_transform([0.0; 3], 0.0, 0.5),
        world_from_block: None,
        light: None,
    };
    for native in [false, true] {
        let mut cache = pressured_cache(1);
        let startup = DroppedItemPublisher::resolved_icon_model(
            &mut cache,
            &icons,
            startup_icon,
            native,
            || resolved_icon_sprite(&icons, startup_icon, native),
        )
        .unwrap();
        let model = if native {
            let prepared = DroppedItemPublisher::dropped_model(
                &mut cache,
                &icons,
                None,
                None,
                None,
                &preparation,
            )
            .expect("resident startup sprites must survive refused session artwork");
            let mut instances = Vec::new();
            prepared.append(view, &mut instances, |_| (0, 15));
            instances[0].model
        } else {
            DroppedItemPublisher::placement_model(
                &mut cache,
                &icons,
                None,
                &placement,
                Some(startup_icon),
            )
            .expect("resident startup sprites must survive refused session artwork")
        };
        assert_eq!(model, startup);
        let (DroppedItemModel::Sprite(sprite) | DroppedItemModel::NativeSprite(sprite)) =
            &cache.models[model as usize]
        else {
            panic!("startup sprite must be retained");
        };
        assert_eq!(sprite.rgba8.as_ref(), [20, 30, 40, 255]);
        assert_eq!(cache.budget_fallbacks, 1);
        cache.begin_frame();
        assert_eq!(cache.budget_fallbacks, 0);
    }
}

/// Installs original checkerboard pixels whose extrusion exceeds the shared mesh budget.
fn checkerboard_session_icon(icons: &mut UiPresentationRuntime, identifier: &str) -> ui::IconRef {
    let mut runtime = UiRuntime::new(1);
    runtime.set_session_icons(Some(Arc::new(SessionIcons {
        icons: vec![SessionIcon {
            identifier: identifier.into(),
            metadata: 0,
            width: 512,
            height: 512,
            rgba8: (0_u32..512 * 512)
                .flat_map(|pixel| {
                    [
                        90,
                        0,
                        80,
                        if (pixel / 512 + pixel % 512).is_multiple_of(2) {
                            255
                        } else {
                            0
                        },
                    ]
                })
                .collect(),
        }],
        ..Default::default()
    })));
    test_time::eventually("checkerboard session icon installation", || {
        icons
            .build(
                &player_state::PlayerState::new(1),
                &runtime,
                0,
                [800, 600],
                ui::DpiScale::new(1.0).unwrap(),
            )
            .unwrap();
        icons.session_item_icon(identifier, 0).is_some()
    });
    icons.session_item_icon(identifier, 0).unwrap()
}

#[test]
fn regression_checkerboard_session_icon_is_validated_once() {
    let (mut icons, stream, assets, _) = carried_fixture();
    let icon = checkerboard_session_icon(&mut icons, ITEM);
    let pixels = icons.resolved_item_sprite(icon, 512).unwrap();
    assert_eq!([pixels.width, pixels.height], [512; 2]);
    let mut cache = ModelCache::default();
    cache.begin_frame();
    cache.finish_demand();
    let mut dropped = Vec::new();
    stream.authority().dropped_items_into(0.0, &mut dropped);
    let view = &dropped[0];
    let preparation = DropPreparation {
        view,
        native_origin: view.position,
        camera: None,
        frustum: None,
        mod_transform: None,
    };
    for _ in 0..8 {
        cache.begin_frame();
        cache.request(&ModelKey::icon(icon, true));
        cache.finish_demand();
        let prepared = DroppedItemPublisher::dropped_model(
            &mut cache,
            &icons,
            Some(&assets),
            None,
            item_block_id(
                &stream,
                view.item.visual,
                view.item.identifier.as_deref(),
                Some(&assets),
            ),
            &preparation,
        );
        let prepared = prepared.expect("valid startup artwork remains available");
        let mut instances = Vec::new();
        prepared.append(view, &mut instances, |_| (0, 15));
        assert!(
            matches!(
                cache.models[instances[0].model as usize],
                DroppedItemModel::Cube(_)
            ),
            "an undrawable session extrusion must try the startup cube"
        );
    }
    assert_eq!(
        cache.mesh_validations.get(&ModelKey::icon(icon, true)),
        Some(&1)
    );
}

/// Installs distinct original cube sheets and matching one-layer session sprites.
fn framed_icons(count: u32) -> UiPresentationRuntime {
    let (mut icons, _) = fixture(0);
    let [width, height] = assets::BLOCK_ITEM_SHEET_SIZE.map(u32::from);
    let mut runtime = UiRuntime::new(1);
    runtime.set_session_icons(Some(Arc::new(SessionIcons {
        icons: (0..count)
            .map(|metadata| SessionIcon {
                identifier: ITEM.into(),
                metadata,
                width: 1,
                height: 1,
                rgba8: Box::new([metadata as u8, 0, 80, 255]),
            })
            .collect(),
        block_sheets: (0..count)
            .map(|metadata| SessionIcon {
                identifier: ITEM.into(),
                metadata,
                width,
                height,
                rgba8: [metadata as u8, 0, 80, 255]
                    .repeat((width * height) as usize)
                    .into(),
            })
            .collect(),
        ..Default::default()
    })));
    test_time::eventually("all framed session sheets and sprites", || {
        icons
            .build(
                &player_state::PlayerState::new(1),
                &runtime,
                0,
                [800, 600],
                ui::DpiScale::new(1.0).unwrap(),
            )
            .unwrap();
        icons.session_block_sheet(ITEM, count - 1).is_some()
            && icons.session_item_icon(ITEM, count - 1).is_some()
    });
    icons
}

#[test]
fn framed_cubes_fall_back_to_sprites_at_the_device_layer_limit() {
    let icons = framed_icons(43);
    let mut cache = ModelCache::default();
    cache.budget = render_model::dropped_item::ItemModelBudget::new(
        assets::texture::policy::device_policy(),
        256,
        u64::MAX,
    );
    for _ in 0..2 {
        cache.begin_frame();
        cache.finish_demand();
        let models: Vec<_> = (0..43)
            .map(|metadata| {
                let placement = render_model::StaticItemPlacement {
                    shield_pattern: None,
                    trim: None,
                    allow_block_models: true,
                    identifier: ITEM.into(),
                    metadata,
                    potted_block: None,
                    carried_block: Some(assets::BlockVisualId(1)),
                    world_from_item: render_model::dropped_item_transform([0.0; 3], 0.0, 1.0),
                    world_from_block: None,
                    light: None,
                };
                DroppedItemPublisher::placement_model(
                    &mut cache,
                    &icons,
                    None,
                    &placement,
                    icons.startup_item_icon(ITEM, metadata),
                )
                .expect("every frame has drawable artwork")
            })
            .collect();
        assert!(
            models[..42]
                .iter()
                .all(|&slot| matches!(cache.models[slot as usize], DroppedItemModel::Cube(_)))
        );
        assert!(
            matches!(
                cache.models[models[42] as usize],
                DroppedItemModel::Sprite(_)
            ),
            "the overflowing cube must select a sprite"
        );
        cache.finish_frame();
        let mut budget = cache.budget;
        budget.reset();
        for slot in models {
            let model = &cache.shared[slot as usize];
            let mesh = model
                .mesh(model.atlas_side(budget.policy()).unwrap(), 1)
                .unwrap();
            assert!(
                budget.admit(model, mesh.len()).is_some(),
                "every selected model must fit the renderer budget"
            );
        }
    }
}

/// Checks plan selection and recovery using the same cache across scene changes.
fn assert_framed_plan_recovers(layers: usize, counts: [u32; 3]) {
    let icons = framed_icons(counts[0]);
    let mut cache = ModelCache::default();
    cache.budget = render_model::dropped_item::ItemModelBudget::new(
        assets::texture::policy::device_policy(),
        layers,
        u64::MAX,
    );
    let mut previous = None;
    for count in counts {
        let cube_count = (layers - 1) / BlockFace::ALL.len();
        let mixed_count = cube_count + (layers - 1) % BlockFace::ALL.len();
        let downgraded = count as usize > mixed_count;
        let models: Vec<_> = cache.prepare(|cache| {
            (0..count)
                .map(|metadata| {
                    let placement = render_model::StaticItemPlacement {
                        shield_pattern: None,
                        trim: None,
                        allow_block_models: true,
                        identifier: ITEM.into(),
                        metadata,
                        potted_block: None,
                        carried_block: Some(assets::BlockVisualId(1)),
                        world_from_item: render_model::dropped_item_transform([0.0; 3], 0.0, 1.0),
                        world_from_block: None,
                        light: None,
                    };
                    DroppedItemPublisher::placement_model(
                        cache,
                        &icons,
                        None,
                        &placement,
                        icons.startup_item_icon(ITEM, metadata),
                    )
                })
                .collect()
        });
        let models: Vec<_> = models
            .into_iter()
            .map(|model| model.expect("every item in the completed plan has drawable artwork"))
            .collect();
        assert_eq!(models.len(), count as usize);
        assert_eq!(cache.cube_plan_downgrades, u64::from(downgraded));
        for (index, &slot) in models.iter().enumerate() {
            if downgraded || index >= cube_count {
                let DroppedItemModel::Sprite(sprite) = &cache.models[slot as usize] else {
                    panic!("the selected sprite route must retain session artwork");
                };
                assert_eq!(sprite.rgba8[2], 80, "session artwork keeps precedence");
            } else {
                assert!(matches!(
                    cache.models[slot as usize],
                    DroppedItemModel::Cube(_)
                ));
            }
        }
        cache.finish_frame();
        if let Some((previous_count, revision, builds)) = previous
            && previous_count == count
        {
            assert_eq!(
                cache.revision, revision,
                "unchanged artwork keeps its upload revision"
            );
            assert_eq!(
                cache.model_builds, builds,
                "unchanged plans reuse validated source costs and resident sprites"
            );
        }
        previous = Some((count, cache.revision, cache.model_builds));
        let mut budget = cache.budget;
        budget.reset();
        for slot in models {
            let model = &cache.shared[slot as usize];
            let mesh = model
                .mesh(model.atlas_side(budget.policy()).unwrap(), 1)
                .unwrap();
            assert!(
                budget.admit(model, mesh.len()).is_some(),
                "every selected model must fit the renderer budget"
            );
        }
    }
}

#[test]
fn regression_all_46_framed_cubes_render_as_sprites() {
    assert_framed_plan_recovers(256, [46, 46, 42]);
}

#[test]
fn fitting_cube_plan_reclaims_unused_fallback_sprites() {
    assert_framed_plan_recovers(render_model::MAX_ITEM_LAYERS, [87, 87, 80]);
}

#[test]
fn equally_complete_plans_keep_cubes_with_the_last_item_using_a_sprite() {
    assert_framed_plan_recovers(render_model::MAX_ITEM_LAYERS, [86, 86, 80]);
}

#[test]
fn borrowed_artwork_costs_match_constructed_pixels_and_geometry() {
    let (mut icons, _) = fixture(0);
    install(&mut icons, Some(90), true, 0);
    for native in [false, true] {
        for icon in [
            icons.startup_item_icon(ITEM, 0),
            icons.session_item_icon(ITEM, 0),
        ]
        .into_iter()
        .flatten()
        {
            let before = test_alloc::thread_allocations();
            let cost = source_cost::icon_cost(&icons, icon, native).unwrap();
            assert_eq!(test_alloc::thread_allocations(), before);
            let built = resolved_icon_sprite(&icons, icon, native).unwrap();
            assert_eq!(
                Some(cost),
                render_model::dropped_item::ItemModelCost::from_model(&built)
            );
        }
    }
    let sheet = icons.session_block_sheet(ITEM, 0).unwrap();
    let before = test_alloc::thread_allocations();
    let cost = icons.session_block_cost(ITEM, 0, sheet).unwrap();
    assert_eq!(test_alloc::thread_allocations(), before);
    let built = icons.session_block_model(ITEM, 0, sheet).unwrap();
    assert_eq!(
        Some(cost),
        render_model::dropped_item::ItemModelCost::from_model(&built)
    );
    let (icons, stream, assets, _) = carried_fixture();
    let mut views = Vec::new();
    stream.authority().dropped_items_into(0.0, &mut views);
    let view = &views[0];
    let (mode, id) = item_block_id(
        &stream,
        view.item.visual,
        view.item.identifier.as_deref(),
        Some(&assets),
    )
    .unwrap();
    let cost = source_cost::carried_cost(&icons, &assets, mode, id).unwrap();
    let built = DroppedItemModel::Cube(
        icons
            .carried_block_cube(id, assets.provenance().source_manifest_sha256)
            .unwrap(),
    );
    assert_eq!(
        Some(cost),
        render_model::dropped_item::ItemModelCost::from_model(&built)
    );
    let cost = source_cost::block_cost(&assets, mode, id).unwrap();
    let built = block_cube(&assets, mode, id)
        .map(DroppedItemModel::Cube)
        .or_else(|| block_template(&assets, mode, id).map(DroppedItemModel::Block))
        .unwrap();
    assert_eq!(
        Some(cost),
        render_model::dropped_item::ItemModelCost::from_model(&built)
    );
}

#[test]
fn session_block_sheets_render_without_startup_identity_but_campfire_items_stay_flat() {
    let (mut icons, _) = fixture(0);
    install(&mut icons, Some(90), true, 0);
    let mut placement = render_model::StaticItemPlacement {
        shield_pattern: None,
        trim: None,
        identifier: ITEM.into(),
        metadata: 0,
        potted_block: None,
        carried_block: None,
        allow_block_models: true,
        world_from_item: render_model::dropped_item_transform([0.0; 3], 0.0, 1.0),
        world_from_block: None,
        light: None,
    };
    let mut cache = ModelCache::default();
    for block_models in [true, false, true] {
        placement.allow_block_models = block_models;
        let slot = cache
            .prepare(|cache| {
                DroppedItemPublisher::placement_model(cache, &icons, None, &placement, None)
            })
            .unwrap();
        assert_eq!(
            matches!(cache.models[slot as usize], DroppedItemModel::Cube(_)),
            block_models
        );
        cache.finish_frame();
    }
}

#[path = "pack_texture_tests/model_tests.rs"]
mod model_tests;

/// Spawns one ordinary dropped stack on `stream` as the server's next actor event.
fn spawn_dropped(stream: &mut WorldStream, identifier: &str) {
    let id = protocol::vanilla_item_registry()
        .iter()
        .find(|entry| entry.identifier.as_ref() == identifier)
        .unwrap()
        .network_id;
    let sequence = stream.authority().actor_sequence_frontier() + 1;
    stream
        .submit(
            sequence,
            protocol::WorldEvent::Actor(protocol::ActorEvent::Spawn(protocol::ActorSpawnEvent {
                dimension: 0,
                unique_id: 7,
                runtime_id: 7,
                kind: protocol::ActorKind::Entity {
                    identifier: "minecraft:item".into(),
                },
                position: [1.0, 2.0, 3.0],
                velocity: [0.0; 3],
                pitch: 0.0,
                yaw: 0.0,
                head_yaw: 0.0,
                body_yaw: 0.0,
                held_item: protocol::NetworkItemStack {
                    network_id: id,
                    count: 1,
                    ..Default::default()
                },
                metadata: Arc::from([]),
                attributes: Arc::from([]),
                properties: Arc::from([]),
                links: Arc::from([]),
            })),
        )
        .unwrap();
}

/// Once two empty frames have settled, further empty frames skip publication, and an item
/// spawned on the same stream publishes in full.
#[test]
fn settled_empty_frames_skip_publication_until_the_frame_changes() {
    let (icons, _) = fixture(0);
    let mut stream = stream(false, 1);
    let mut world = World::new();
    world.init_resource::<DroppedItemScene>();
    let mut publisher = SystemState::<DroppedItemPublisher<'_, '_>>::new(&mut world);
    let mut publish = |world: &mut World, stream: &WorldStream| {
        publisher.get_mut(world).unwrap().publish(
            Some(&icons),
            Some(stream),
            None,
            (None, None),
            Default::default(),
            (None, Default::default()),
        );
    };
    let held = || publication::HELD_FRAMES.with(std::cell::Cell::get);
    let before = held();
    for _ in 0..5 {
        publish(&mut world, &stream);
        assert!(world.resource::<DroppedItemScene>().instances.is_empty());
    }
    assert_eq!(
        held() - before,
        3,
        "frames after two settled empty frames are skippable"
    );

    spawn_dropped(&mut stream, ITEM);
    stream.advance_actor_interpolation_frame(0);
    publish(&mut world, &stream);
    assert_eq!(world.resource::<DroppedItemScene>().instances.len(), 1);
    assert_eq!(held() - before, 3, "an item publishes in full");
}

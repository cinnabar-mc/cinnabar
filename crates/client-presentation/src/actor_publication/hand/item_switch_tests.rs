use super::*;
use crate::presentation::equipment::{HeldKind, WornItem};
use native_tests::{fixture, hand_source_for_mode, player_feed};

/// Builds an ordinary stack without any live inventory or installed game assets.
fn item(identifier: &str) -> WornItem {
    WornItem {
        trim: None,
        variant: Default::default(),
        map_id: None,
        shield_pattern: None,
        charged_projectile: None,
        identifier: identifier.into(),
        metadata: 0,
        damage: None,
        grip: assets::item::grip::builtin_item_grip(identifier),
        use_facts: client_world::EffectiveItemUse::default(),
        kind: HeldKind::Sprite,
        dye_rgb: None,
        enchanted: false,
        glint: Default::default(),
    }
}

/// Returns the actual main-hand mesh chosen by the production publication path.
fn main_mesh(source: HandSource) -> render_model::EntityRigId {
    source.items[0]
        .as_ref()
        .expect("the fixture item draws")
        .0
        .presentation
        .submission
        .input
        .rig
}

#[test]
fn both_modes_draw_the_outgoing_stack_until_the_equip_low_point() {
    for java_mode in [false, true] {
        for (old, new) in [
            ("minecraft:diamond_sword", "minecraft:shield"),
            ("minecraft:shield", "minecraft:diamond_sword"),
        ] {
            let (mut stream, mut equipment, artwork, mut input) = fixture(Some(old));
            let mut cache = java::HandCache::default();
            let outgoing = main_mesh(hand_source_for_mode(
                &stream,
                &mut equipment,
                &artwork,
                &input,
                &mut cache,
                1.0,
                java_mode,
            ));
            let mut feed = player_feed();
            feed.first_person = true;
            feed.main_hand = Some(new.into());
            stream.sync_local_player_pose(&feed);
            input.main = Some(item(new));

            // Input changes before the next animation tick; artwork still belongs to the old item.
            assert_eq!(
                main_mesh(hand_source_for_mode(
                    &stream,
                    &mut equipment,
                    &artwork,
                    &input,
                    &mut cache,
                    1.0,
                    java_mode,
                )),
                outgoing
            );
            for tick in 1..=6 {
                stream.advance_actor_interpolation_frame(1);
                let rig = stream.authority().actor_rig(1).unwrap();
                let height = if java_mode {
                    rig.java.equip[1]
                } else {
                    rig.hand[1].arm_height
                };
                for alpha in [0.0, 0.25, 0.75, 1.0] {
                    let drawn = main_mesh(hand_source_for_mode(
                        &stream,
                        &mut equipment,
                        &artwork,
                        &input,
                        &mut cache,
                        alpha,
                        java_mode,
                    ));
                    assert_eq!(drawn == outgoing, tick < 3, "mode {java_mode}, tick {tick}");
                }
                if tick == 3 {
                    assert_eq!(height, 0.0);
                }
                if tick == 6 {
                    assert_eq!(height, 1.0);
                }
            }
        }
    }
}

/// A live controller with only the base of its three required samplers still needs the icon.
#[test]
fn hidden_offhand_requires_more_than_a_missing_sampler() {
    let ((mut stream, mut equipment, pages, mut input), entities, catalog) =
        native_tests::fixture_with_files(None, false, false, true, false, false, |files| {
            let (_, document) = files
                .iter_mut()
                .find(|(name, _)| name.as_ref() == "attachables/bow.json")
                .unwrap();
            let mut json: serde_json::Value = serde_json::from_slice(document).unwrap();
            json["minecraft:attachable"]["description"]["materials"]["default"] = "llama".into();
            *document = serde_json::to_vec(&json).unwrap();
        });
    let binding = entities.attachable_rig_binding("minecraft:bow").unwrap();
    let [layer] = entities.render_layers(binding) else {
        panic!("one active controller");
    };
    assert!(layer.condition.is_none() && !layer.unresolved_textures);
    assert_eq!(layer.slot_count, 1);
    assert!(layer.material_state.is_some_and(|state| state.multitexture));

    let (pages, locations) =
        pages.with_equipment_rasters(&EquipmentRuntime::pack_rasters(&catalog));
    equipment.set_pack_layer(Some((entities.clone(), Some(catalog), locations)));
    let geometries = (0..entities.rig_geometries().len() as u32).collect();
    stream.set_pack_entities(Some((entities, geometries)));
    let mut feed = player_feed();
    feed.first_person = true;
    feed.off_hand = Some("minecraft:bow".into());
    input.off = Some(item("minecraft:bow"));
    stream.sync_local_player_pose(&feed);
    stream.prepare_actor_appearance_fixture();
    stream.advance_actor_interpolation_frame(6);
    equipment.begin_frame();
    let frame = hand_source_for_mode(
        &stream,
        &mut equipment,
        &pages,
        &input,
        &mut java::HandCache::default(),
        0.5,
        false,
    );
    assert!(!frame.draws_models());
    assert!(
        frame.items[1].is_some(),
        "the missing samplers still need a fallback"
    );
    assert!(!frame.hides_empty_hand);
}

/// The player hides its arms for the selected item before that item replaces the empty hand.
#[test]
fn hidden_offhand_keeps_the_empty_equip_frame_ready() {
    check_hidden_offhand(Offhand::Masked, false);
}

#[test]
fn hidden_offhand_with_an_inactive_controller_also_stays_hidden() {
    check_hidden_offhand(Offhand::Inactive, false);
}

#[test]
fn hidden_offhand_does_not_hide_a_visible_sleeve() {
    check_hidden_offhand(Offhand::Masked, true);
}

#[test]
fn empty_offhand_keeps_the_same_equip_frame_ready() {
    check_hidden_offhand(Offhand::Empty, false);
}

enum Offhand {
    Empty,
    Masked,
    Inactive,
}

/// Steps from an empty hand into a visible item while the pack controls arm visibility.
fn check_hidden_offhand(offhand: Offhand, show_sleeve: bool) {
    let ((mut stream, mut equipment, pages, mut input), entities, catalog) =
        native_tests::fixture_with_files(None, false, false, true, false, false, |files| {
            let mut edit = |path: &str, change: &dyn Fn(&mut serde_json::Value)| {
                let (_, document) = files
                    .iter_mut()
                    .find(|(name, _)| name.as_ref() == path)
                    .unwrap();
                let mut json: serde_json::Value = serde_json::from_slice(document).unwrap();
                change(&mut json);
                *document = serde_json::to_vec(&json).unwrap();
            };
            edit("models/entity/player.geo.json", &|json| {
                let bones = json["minecraft:geometry"][0]["bones"]
                    .as_array_mut()
                    .unwrap();
                bones.push(serde_json::json!({
                    "name":"rightSleeve","parent":"rightarm","pivot":[4,22,0],
                    "cubes":[{"origin":[4,12,0],"size":[4,12,4],"uv":[0,0]}]
                }));
            });
            edit("render_controllers/test.json", &|json| {
                json["render_controllers"]["controller.render.test"]["part_visibility"] = serde_json::json!([{"*": false}, {"rightarm": "!v.is_holding_right"}, {"rightSleeve": show_sleeve}]);
            });
            if matches!(offhand, Offhand::Masked) {
                edit("models/entity/item.geo.json", &|json| {
                    json["minecraft:geometry"][0]["bones"][0]
                        .as_object_mut()
                        .unwrap()
                        .remove("cubes");
                });
            } else {
                edit("attachables/bow.json", &|json| {
                    json["minecraft:attachable"]["description"]["render_controllers"] =
                        serde_json::json!([{"controller.render.test": "0"}]);
                });
            }
        });
    let (pages, locations) =
        pages.with_equipment_rasters(&EquipmentRuntime::pack_rasters(&catalog));
    equipment.set_pack_layer(Some((entities.clone(), Some(catalog), locations)));
    let geometries = (0..entities.rig_geometries().len() as u32).collect();
    stream.set_pack_entities(Some((entities, geometries)));
    let mut feed = player_feed();
    feed.first_person = true;
    if !matches!(offhand, Offhand::Empty) {
        feed.off_hand = Some("minecraft:bow".into());
        input.off = Some(item("minecraft:bow"));
    }
    stream.sync_local_player_pose(&feed);
    stream.prepare_actor_appearance_fixture();
    stream.advance_actor_interpolation_frame(6);
    let builder = ActorRigFrameBuilder::new([]).unwrap();
    let mut cache = java::HandCache::default();
    let mut sample = |stream: &WorldStream,
                      input: &ActorEquipmentInput,
                      pages: &render_model::ActorArtworkPages| {
        equipment.begin_frame();
        hand_source_for_mode(stream, &mut equipment, pages, input, &mut cache, 0.5, false)
    };
    let initial = sample(&stream, &input, &pages);
    assert!(initial.body.is_some());
    assert!(
        initial.items[1].is_none(),
        "a hidden offhand must not draw its icon"
    );
    assert!(
        !is_ready(&builder, Some(&initial), Some(1.0)),
        "the visible arm needs geometry"
    );

    feed.main_hand = Some("minecraft:diamond_sword".into());
    input.main = Some(item("minecraft:diamond_sword"));
    stream.sync_local_player_pose(&feed);
    for tick in 1..=3 {
        stream.advance_actor_interpolation_frame(1);
        let frame = sample(&stream, &input, &pages);
        assert!(frame.items[1].is_none());
        assert!(
            !frame.draws_models(),
            "the pack draws no held or player model"
        );
        if tick < 3 && show_sleeve {
            assert!(frame.body.is_some(), "the sleeve still needs a draw");
            assert!(!is_ready(&builder, Some(&frame), Some(1.0)));
        } else if tick < 3 {
            assert_eq!(frame.all_submissions().count(), 0);
            assert!(is_ready(&builder, Some(&frame), Some(1.0)));
            assert!(!is_ready(&builder, Some(&frame), None));
        } else {
            assert!(frame.items[0].is_some());
            assert!(
                !is_ready(&builder, Some(&frame), Some(1.0)),
                "the new item needs geometry"
            );
        }
    }
    let missing = sample(&stream, &input, &render_model::ActorArtworkPages::default());
    assert!(missing.items[0].is_none());
    assert!(
        !missing.hides_empty_hand,
        "missing artwork still needs fallback"
    );
    assert!(!is_ready(&builder, Some(&missing), Some(1.0)));
}

#[test]
fn equip_samples_and_retained_source_keys_follow_every_frame_fraction() {
    let (mut stream, _, _, _) = fixture(Some("minecraft:diamond_sword"));
    let mut feed = player_feed();
    feed.first_person = true;
    feed.main_hand = Some("minecraft:shield".into());
    stream.sync_local_player_pose(&feed);
    let mut previous_end = None;
    for _ in 0..6 {
        stream.advance_actor_interpolation_frame(1);
        let rig = stream.authority().actor_rig(1).unwrap();
        let at = |alpha| {
            [
                hand_progress(rig.hand, None, alpha).equip,
                java::first_person_hand(&rig, None, None, None, alpha, None, false).equip,
            ]
        };
        let start = at(0.0);
        let end = at(1.0);
        if let Some(previous) = previous_end {
            assert_eq!(start, previous);
        }
        for alpha in [0.25, 0.5, 0.75] {
            let sampled = at(alpha);
            for mode in 0..2 {
                assert!(
                    (sampled[mode] - (start[mode] + (end[mode] - start[mode]) * alpha)).abs()
                        < 1e-6
                );
            }
        }
        assert!(source_key(&stream, None, None, 0.25) != source_key(&stream, None, None, 0.75));
        previous_end = Some(end);
    }
}

#[test]
fn same_stack_updates_refresh_artwork_without_re_equipping() {
    let (mut stream, _, _, mut input) = fixture(Some("minecraft:diamond_sword"));
    let mut cache = java::HandCache::default();
    let rig = stream.authority().actor_rig(1).unwrap();
    cache.remember(&rig, input.main.as_ref());
    let mut feed = player_feed();
    feed.first_person = true;
    feed.main_hand = Some("minecraft:diamond_sword".into());
    feed.main_hand_stack_id = Some(17);
    stream.sync_local_player_pose(&feed);
    stream.advance_actor_interpolation_frame(1);
    feed.main_hand_metadata = 12;
    stream.sync_local_player_pose(&feed);
    let selected = input.main.as_mut().unwrap();
    selected.damage = Some(12);
    selected.enchanted = true;
    for _ in 0..3 {
        stream.advance_actor_interpolation_frame(1);
        let rig = stream.authority().actor_rig(1).unwrap();
        cache.remember(&rig, input.main.as_ref());
        assert_eq!(rig.hand.map(|hand| hand.arm_height), [1.0; 2]);
        assert_eq!(rig.java.equip, [1.0; 2]);
        let drawn = [
            cache.native_displayed_main(rig.main_hand_equipped, input.main.as_ref()),
            cache.displayed_main(rig.java_equipped, input.main.as_ref()),
        ];
        for item in drawn {
            let item = item.expect("the unchanged item remains drawn");
            assert_eq!(item.damage, Some(12));
            assert!(item.enchanted);
        }
    }
}

#[test]
fn a_missing_retained_stack_never_draws_the_unadopted_selection() {
    let (stream, _, _, input) = fixture(Some("minecraft:diamond_sword"));
    let mut rig = stream.authority().actor_rig(1).unwrap();
    let selected = item("minecraft:shield");
    let mut cache = java::HandCache::default();
    assert!(
        cache
            .native_displayed_main(rig.main_hand_equipped, Some(&selected))
            .is_none()
    );
    assert!(
        cache
            .displayed_main(rig.java_equipped, Some(&selected))
            .is_none()
    );

    cache.remember(&rig, input.main.as_ref());
    assert_eq!(
        cache
            .native_displayed_main(rig.main_hand_equipped, Some(&selected))
            .unwrap()
            .identifier,
        input.main.as_ref().unwrap().identifier,
    );
    rig.actor.spawn_revision += 1;
    cache.remember(&rig, Some(&selected));
    assert!(
        cache
            .native_displayed_main(rig.main_hand_equipped, Some(&selected))
            .is_none()
    );
    assert!(
        cache
            .displayed_main(rig.java_equipped, Some(&selected))
            .is_none()
    );
}

/// Items sharing an artwork page each bring only their own layer, under one lasting identity.
#[test]
fn a_held_item_publishes_only_its_layer_of_a_shared_page() {
    let (stream, mut equipment, artwork, input) = fixture(Some("minecraft:diamond_sword"));
    let held = input.main.as_ref().unwrap();
    let rasters = [10_u8, 20, 30].map(|value| render_model::EquipmentRaster {
        width: 2,
        height: 2,
        rgba8: vec![value; 16].into(),
    });
    let (artwork, locations) = artwork.with_equipment_rasters(&rasters);
    // A page downscaled to fit the artwork budget keeps its layers in one allocation.
    let mut joined = artwork.clone();
    let mut pages = artwork.pages().to_vec();
    for page in &mut pages {
        page.rgba8 = page.rgba8.joined().into_owned().into();
    }
    joined.pages = pages.into();
    for java_mode in [false, true] {
        let mut source = hand_source_for_mode(
            &stream,
            &mut equipment,
            &artwork,
            &input,
            &mut java::HandCache::default(),
            0.5,
            java_mode,
        );
        for (raster, location) in rasters.iter().zip(&locations) {
            let location = location.expect("the fixture raster fits");
            let page = &artwork.pages()[usize::from(location.page()) - 1];
            assert_eq!(page.layers(), 3, "the items share one page");
            let mut atlas = |artwork: &render_model::ActorArtworkPages| {
                let (mut layer, _) = source.items[0].take().unwrap();
                layer.presentation.location = location;
                layer.presentation.submission.texture_layer = location.layer();
                let atlas =
                    decorated_item_atlas(&mut equipment, held, &mut layer, artwork).unwrap();
                assert_eq!((atlas.width, atlas.height, atlas.layers), (2, 2, 1));
                assert_eq!(atlas.rgba8.joined()[..], raster.rgba8[..]);
                source.items[0] = Some((layer, atlas.clone()));
                let submission = source.submissions()[1].take().unwrap();
                assert_eq!(
                    submission.texture_layer & render_model::hand::HAND_TEXTURE_LAYER_MASK,
                    0
                );
                atlas
            };
            let first = atlas(&artwork);
            assert!(first.rgba8.ptr_eq(&atlas(&artwork).rgba8));
            atlas(&joined);
        }
    }
}

#[test]
fn hidden_pack_attachable_suppresses_the_main_icon_without_a_player_override() {
    for java in [false, true] {
        let ((stream, mut equipment, pages, input), entities, catalog) =
            native_tests::fixture_with_files(
                Some("minecraft:bow"),
                false,
                false,
                true,
                false,
                false,
                |files| {
                    let (_, document) = files
                        .iter_mut()
                        .find(|(name, _)| name.as_ref() == "attachables/bow.json")
                        .unwrap();
                    let mut json: serde_json::Value = serde_json::from_slice(document).unwrap();
                    json["minecraft:attachable"]["description"]["render_controllers"] =
                        serde_json::json!([{"controller.render.test":"0"}]);
                    *document = serde_json::to_vec(&json).unwrap();
                },
            );
        let (pages, locations) =
            pages.with_equipment_rasters(&EquipmentRuntime::pack_rasters(&catalog));
        equipment.set_pack_layer(Some((entities, Some(catalog), locations)));
        equipment.begin_frame();
        let frame = hand_source_for_mode(
            &stream,
            &mut equipment,
            &pages,
            &input,
            &mut java::HandCache::default(),
            1.0,
            java,
        );
        assert!(
            frame.items[0].is_none(),
            "the inactive model owns the hand, Java mode {java}"
        );
        assert!(!frame.draws_models());
        assert!(
            is_ready(
                &ActorRigFrameBuilder::new([]).unwrap(),
                Some(&frame),
                Some(1.0)
            ),
            "an intentionally hidden item must not request a second fallback"
        );
    }
}

#[test]
fn held_flipbook_reaches_the_camera_and_actor_layer_and_clears_on_reload() {
    use crate::presentation::equipment::StagedSessionIcons;
    use client_ui::ui_runtime::presentation::{SessionIcon, SessionIcons};
    use render_model::equipment::blocks::{FaceAnimation, SheetAnimation};

    let name: Arc<str> = Arc::from("test:lamp");
    let (stream, mut equipment, base, input) = fixture(Some(&name));
    let [width, height] = assets::BLOCK_ITEM_SHEET_SIZE.map(u32::from);
    let mut icons = SessionIcons {
        block_sheets: vec![SessionIcon {
            identifier: name.clone(),
            metadata: 0,
            width,
            height,
            rgba8: vec![80; (width * height * 4) as usize].into(),
        }],
        ..Default::default()
    };
    let frames = [0, 1].map(|layer| assets::TextureRef::new(1, layer).unwrap());
    let animation = Arc::new(SheetAnimation {
        tracks: vec![FaceAnimation {
            faces: 0b11_1111,
            animation: assets::Animation {
                frame_start: 0,
                frame_count: 2,
                ticks_per_frame: 5,
                atlas_index: 0,
                atlas_tile_variant: 0,
                replicate: 1,
                flags: 0,
            },
            frames: frames.into(),
            tiles: frames
                .into_iter()
                .map(|frame| {
                    let bytes = usize::from(assets::BLOCK_ITEM_FACE_SIDE).pow(2) * 4;
                    (frame, vec![80 + frame.layer() as u8; bytes].into())
                })
                .collect(),
        }],
    });
    icons.block_animations.insert(name, animation.clone());
    for animated in [true, false] {
        let staged = StagedSessionIcons::stage_icons(&icons).unwrap();
        let (artwork, locations) = staged.place(base.clone());
        let location = locations[0].unwrap();
        assert_eq!(
            artwork
                .sheet_animation(location.page(), location.layer())
                .is_some(),
            animated
        );
        equipment.set_session_items(None, Some(staged), locations);
        for java in [false, true] {
            let source = hand_source_for_mode(
                &stream,
                &mut equipment,
                &artwork,
                &input,
                &mut java::HandCache::default(),
                0.5,
                java,
            );
            let (_, atlas) = source.items[0].as_ref().expect("the carried cube draws");
            assert_eq!(atlas.animation.is_some(), animated);
            if animated {
                assert!(Arc::ptr_eq(atlas.animation.as_ref().unwrap(), &animation));
                assert_eq!([atlas.width, atlas.height], assets::BLOCK_ITEM_SHEET_SIZE);
            }
        }
        icons.block_animations.clear();
    }
}

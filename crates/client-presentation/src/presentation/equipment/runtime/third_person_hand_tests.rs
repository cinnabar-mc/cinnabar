use super::*;
use crate::presentation::equipment::{LAYER_MAIN_HAND, display::LAYER_OFF_HAND};
use render_model::equipment::{
    SpriteGrip, held_block_display_for_hand, held_sprite_display_for_hand,
};

/// Gives both item bones the same pose so only the hand's display transform separates the draws.
fn two_hand_fixture(
    kind: HeldKind,
    upright: bool,
) -> (EquipmentRuntime, ActorRigSubmission, WornItem) {
    let (mut runtime, mut body, mut item) = block_fixture();
    runtime.register_skin_rig(body.input.rig, vec!["rightItem".into(), "leftItem".into()]);
    let hand = body.input.current_bones[0];
    body.input.previous_bones = Arc::from([hand; 2]);
    body.input.current_bones = Arc::clone(&body.input.previous_bones);
    item.kind = kind;
    item.grip = assets::item::grip::ItemGrip::Session {
        upright,
        mirrored_art: false,
    };
    let sprite = IconSprite {
        width: 16,
        height: 16,
        rgba8: vec![255; 16 * 16 * 4].into(),
    };
    runtime.icons = Arc::new(
        RuntimeIconCatalog::decode(
            &assets::encode_icon_catalog(
                [1; 32],
                std::slice::from_ref(&sprite),
                &[assets::IconEntry {
                    identifier: item.identifier.as_ref().into(),
                    metadata: 0,
                    sprite: 0,
                }],
            )
            .unwrap(),
        )
        .unwrap(),
    );
    let atlas = SpriteAtlas::pack(&[sprite]);
    runtime.placements = atlas.placements;
    let (_, locations) = ActorArtworkPages::default().with_equipment_rasters(&atlas.layers);
    runtime.atlas_locations = locations;
    (runtime, body, item)
}

#[test]
fn repeated_sprites_resolve_once_but_follow_each_owners_hands_and_glint() {
    use crate::presentation::equipment::tests::held_animation_tests::{owner, owner_rig};
    let (mut runtime, mut body, item) = two_hand_fixture(HeldKind::Sprite, true);
    let mut actor = owner();
    let mut input = ActorEquipmentInput {
        main: Some(item),
        ..Default::default()
    };
    let display = held_sprite_display_for_hand(SpriteGrip::HandEquipped, false);
    HELD_MESH_LOOKUPS.with(|count| count.set(0));
    for id in 2..62 {
        actor.runtime_id = id;
        body.input.identity.runtime_id = id;
        body.light = id as u32;
        Arc::make_mut(&mut body.input.previous_bones)[0].translation_scale[0] = id as f32;
        Arc::make_mut(&mut body.input.current_bones)[0].translation_scale[1] = id as f32;
        let enchanted = id % 2 == 0;
        input.main.as_mut().unwrap().enchanted = enchanted;
        let rig = owner_rig(&actor, &[]);
        let layers = runtime.layers_for(
            &body,
            &input,
            Some(EquipmentAnimation {
                owner: &actor,
                rig: &rig,
                frame_alpha: 0.5,
                delta_seconds: 0.016,
            }),
        );
        assert_eq!(layers.len(), 1);
        let draw = &layers[0].submission;
        assert_eq!(draw.input.identity.runtime_id, id);
        assert_eq!(draw.light, body.light);
        assert_eq!(
            draw.material.glint.texture == render_model::GlintTexture::Item,
            enchanted
        );
        assert_eq!(
            draw.input.previous_bones[0],
            attach_to_bone(body.input.previous_bones[0], display).unwrap()
        );
        assert_eq!(
            draw.input.current_bones[0],
            attach_to_bone(body.input.current_bones[0], display).unwrap()
        );
    }
    assert_eq!(HELD_MESH_LOOKUPS.with(|count| count.get()), 1);
}

#[test]
fn warmed_sprite_tracks_metadata_session_replacement_grip_and_scale() {
    use crate::presentation::equipment::tests::held_animation_tests::{owner, owner_rig};
    use client_ui::ui_runtime::presentation::{SessionIcon, SessionIcons};
    let (mut runtime, body, mut item) = two_hand_fixture(HeldKind::Sprite, true);
    let owner = owner();
    let draw = |runtime: &mut EquipmentRuntime, item: &WornItem, scale| {
        let mut rig = owner_rig(&owner, &[]);
        rig.held_item_scale = Some(scale);
        runtime.layers_for(
            &body,
            &ActorEquipmentInput {
                main: Some(item.clone()),
                ..Default::default()
            },
            Some(EquipmentAnimation {
                owner: &owner,
                rig: &rig,
                frame_alpha: 0.25,
                delta_seconds: 0.016,
            }),
        )[0]
        .submission
        .clone()
    };
    let default = draw(&mut runtime, &item, 1.);
    let scaled = draw(&mut runtime, &item, 2.);
    assert_eq!(
        scaled.input.current_bones[0].translation_scale[3],
        default.input.current_bones[0].translation_scale[3] * 2.
    );
    item.grip = assets::item::grip::ItemGrip::Session {
        upright: false,
        mirrored_art: false,
    };
    let flat = draw(&mut runtime, &item, 2.);
    assert_ne!(scaled.input.current_bones, flat.input.current_bones);
    let icons = SessionIcons {
        icons: [0, 1]
            .map(|metadata| SessionIcon {
                identifier: Arc::clone(&item.identifier),
                metadata,
                width: 1,
                height: 1,
                rgba8: Box::new([metadata as u8, 20, 30, 255]),
            })
            .into(),
        ..Default::default()
    };
    let staged = StagedSessionIcons::stage_icons(&icons).unwrap();
    let (_, locations) = ActorArtworkPages::default().with_equipment_rasters(staged.rasters());
    runtime.set_session_items(None, Some(staged), locations);
    let first = draw(&mut runtime, &item, 2.);
    assert_ne!(first.input.rig, flat.input.rig);
    item.metadata = 1;
    let second = draw(&mut runtime, &item, 2.);
    assert_ne!(second.input.rig, first.input.rig);
    item.metadata = 0;
    assert_eq!(first, draw(&mut runtime, &item, 2.));
    runtime.set_session_items(None, None, Vec::new());
    assert_eq!(flat, draw(&mut runtime, &item, 2.));
}

#[test]
fn third_person_offhand_uses_its_own_native_grip() {
    for (kind, upright) in [
        (HeldKind::Sprite, false),
        (HeldKind::Sprite, true),
        (HeldKind::Block(7), false),
    ] {
        let (mut runtime, body, item) = two_hand_fixture(kind, upright);
        let layers = runtime.layers_for(
            &body,
            &ActorEquipmentInput {
                main: Some(item.clone()),
                off: Some(item),
                ..Default::default()
            },
            None,
        );
        assert_eq!(layers.len(), 2);
        for (layer, off_hand) in [(LAYER_MAIN_HAND, false), (LAYER_OFF_HAND, true)] {
            let display = if matches!(kind, HeldKind::Block(_)) {
                held_block_display_for_hand(off_hand)
            } else {
                held_sprite_display_for_hand(SpriteGrip::new(upright, false), off_hand)
            };
            let expected = attach_to_bone(body.input.current_bones[0], display).unwrap();
            let actual = layers
                .iter()
                .find(|draw| draw.submission.input.identity.layer == layer)
                .unwrap();
            assert_eq!(&*actual.submission.input.current_bones, &[expected]);
            assert_eq!(&*actual.submission.input.previous_bones, &[expected]);
        }
    }
}

#[test]
fn native_and_icon_fallback_sprites_keep_the_offhand_grip() {
    for upright in [false, true] {
        let (mut runtime, body, item) = two_hand_fixture(HeldKind::Sprite, upright);
        let (_, bones) = runtime.body_bones_for(body.input.rig).unwrap();
        let mut layers = Vec::new();
        runtime.push_icon_attached(&body, &item, LAYER_OFF_HAND, Some(1), 1.0, &mut layers);
        runtime.push_native_held(
            &body,
            &item,
            LAYER_OFF_HAND,
            &bones,
            None,
            actor_animation::AttachableAnimationInput {
                off_hand: true,
                ..Default::default()
            },
            &mut layers,
        );
        assert_eq!(layers.len(), 2);
        let expected = attach_to_bone(
            body.input.current_bones[1],
            held_sprite_display_for_hand(SpriteGrip::new(upright, false), true),
        )
        .unwrap();
        for draw in layers {
            assert_eq!(&*draw.submission.input.current_bones, &[expected]);
            assert_eq!(&*draw.submission.input.previous_bones, &[expected]);
        }
    }
}

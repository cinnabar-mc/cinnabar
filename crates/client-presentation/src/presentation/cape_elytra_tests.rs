//! Cape-backed wings keep their draw and glint while replacing only the texture source.

use super::{ACTOR_LAYER_CAPE, apply_capes, tests::fixture_cape};
use crate::presentation::{actors::ActorPresentationBatch, equipment::ELYTRA_LAYER};
use assets::EntityRenderMaterial;
use client_world::PlayerProfile;
use protocol::PlayerSkin;
use render_api::PoseGeneration;
use render_api::{CapeImage, StandardSkin};
use render_model::{
    ACTOR_LAYER_BODY, ActorArtworkPages, ActorGlint, ActorMaterial, ActorRenderIdentity,
    ActorRigRenderInput, ActorRigRoute, ActorRigSubmission, EquipmentRaster,
};
use render_model::{EntityRigId, RenderBoneTransform, STANDARD_SKIN_BYTES, STANDARD_SKIN_SIDE};
use std::{collections::HashMap, sync::Arc};

/// Supplies a body and one enchanted wing draw with an ordinary equipment artwork route.
fn batch() -> ActorPresentationBatch {
    let pose = Arc::from([RenderBoneTransform {
        rotation: [0.0, 0.0, 0.0, 1.0],
        translation_scale: [0.0, 0.0, 0.0, 1.0],
        axis_scale: render_model::UNIT_AXIS_SCALE,
    }]);
    let body = ActorRigSubmission {
        material: Default::default(),
        culling_bounds: Default::default(),
        input: ActorRigRenderInput {
            identity: ActorRenderIdentity {
                session_id: 1,
                dimension: 0,
                runtime_id: 2,
                spawn_revision: std::num::NonZeroU64::MIN,
                ingress_sequence: 1,
                source_tick: None,
                movement_revision: 0,
                pose_generation: PoseGeneration::new(1),
                layer: ACTOR_LAYER_BODY,
            },
            rig: EntityRigId(1),
            previous_bones: Arc::clone(&pose),
            current_bones: pose,
            completed_tick: 4,
            reset_generation: 0,
        },
        world_from_actor: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ],
        position_remainder: [0.0; 3],
        texture_layer: 0,
        route: ActorRigRoute::Compiled,
        tint: 0,
        uv_anim: render_model::IDENTITY_UV_ANIM,
        light: 0,
        overlay_rgba8: 0,
    };
    let (_, locations) = ActorArtworkPages::default().with_equipment_rasters(&[EquipmentRaster {
        width: 64,
        height: 32,
        rgba8: vec![200; 64 * 32 * 4].into(),
    }]);
    let location = locations[0].unwrap();
    let mut wing = body.clone();
    wing.input.identity.layer = ELYTRA_LAYER;
    wing.input.rig = EntityRigId(7);
    wing.texture_layer = location.layer();
    wing.material = ActorMaterial {
        kind: EntityRenderMaterial::Glint,
        state: Some(assets::EntityRenderMaterialState {
            alpha_test: true,
            ..Default::default()
        }),
        render_state: Some(assets::entity::material::UNAUTHORED_RENDER_STATE),
        glint: ActorGlint {
            time_seconds: 4.0,
            ..Default::default()
        },
        ..Default::default()
    };
    ActorPresentationBatch {
        artwork: HashMap::from([(wing.input.identity, location)]),
        submissions: vec![body, wing],
        skin_layers: vec![vec![0; STANDARD_SKIN_BYTES].into()],
    }
}

/// A synthetic player skin with an optional solid cape raster.
fn profile(has_cape: bool) -> PlayerProfile {
    PlayerProfile {
        unique_id: 2,
        listed_unique_id: 2,
        username: "cape-test".into(),
        verified: true,
        xuid: "".into(),
        skin: PlayerSkin::Standard(StandardSkin {
            width: STANDARD_SKIN_SIDE as u32,
            height: STANDARD_SKIN_SIDE as u32,
            rgba8: vec![0; STANDARD_SKIN_BYTES].into(),
            geometry: None,
            cape: has_cape.then(|| CapeImage {
                width: 64,
                height: 32,
                rgba8: [9, 8, 7, 255].repeat(64 * 32).into(),
            }),
        }),
    }
}

#[test]
fn player_cape_replaces_the_wings_texture_and_suppresses_a_separate_cape_draw() {
    let mut batch = batch();
    let profile = profile(true);
    let cape = fixture_cape();
    let mut preparation = prepared_cape(&profile);
    let before = batch.submissions[1].clone();
    apply_capes(
        &mut batch,
        &cape,
        &mut preparation,
        |_| None,
        |_| Some(&profile),
        |_| None,
        |_| true,
    );
    assert_eq!(batch.submissions.len(), 2);
    assert!(
        !batch
            .submissions
            .iter()
            .any(|draw| draw.input.identity.layer == ACTOR_LAYER_CAPE)
    );
    let wing = &batch.submissions[1];
    assert_eq!(wing.input, before.input);
    assert_eq!(wing.world_from_actor, before.world_from_actor);
    assert_eq!(
        wing.material, before.material,
        "cape replacement retains enchant glint"
    );
    assert_eq!(wing.texture_layer, 1);
    assert!(!batch.artwork.contains_key(&wing.input.identity));
    assert_eq!(batch.skin_layers.len(), 2);
    assert_eq!(&batch.skin_layers[1][..4], &[9, 8, 7, 255]);
}

/// Capes share the body skins' arrays, so a crowd's distinct skins must leave them room.
#[test]
fn a_crowd_of_distinct_skins_keeps_the_nearest_players_cape() {
    let mut batch = batch();
    let crowd = 150_u32;
    batch.skin_layers = (0..crowd)
        .map(|id| id.to_le_bytes().repeat(64 * 64).into())
        .collect();
    let profile = profile(true);
    let mut preparation = prepared_cape(&profile);
    apply_capes(
        &mut batch,
        &fixture_cape(),
        &mut preparation,
        |_| None,
        |_| Some(&profile),
        |_| None,
        |_| true,
    );
    assert_eq!(batch.submissions[1].texture_layer, crowd);
    assert_eq!(batch.skin_layers.len(), crowd as usize + 1);
}

#[test]
fn capeless_player_keeps_the_pack_wings_texture_without_adding_a_skin_layer() {
    let mut batch = batch();
    let profile = profile(false);
    let cape = fixture_cape();
    let mut preparation = prepared_cape(&profile);
    let before = batch.submissions[1].clone();
    let artwork = batch.artwork.clone();
    apply_capes(
        &mut batch,
        &cape,
        &mut preparation,
        |_| None,
        |_| Some(&profile),
        |_| None,
        |_| true,
    );
    assert_eq!(batch.submissions.len(), 2);
    assert_eq!(batch.submissions[1], before);
    assert_eq!(batch.artwork, artwork);
    assert_eq!(batch.skin_layers.len(), 1);
}

#[test]
fn java_cape_motion_cannot_replace_worn_wing_pose_or_glint() {
    let mut batch = batch();
    let mut extra = batch.submissions[1].clone();
    let location = batch.artwork[&extra.input.identity];
    extra.input.identity.layer = (0..=u8::MAX)
        .find(|&layer| {
            layer != ELYTRA_LAYER && crate::presentation::equipment::is_elytra_layer(layer)
        })
        .unwrap();
    batch.artwork.insert(extra.input.identity, location);
    batch.submissions.push(extra);
    let profile = profile(true);
    let cape = fixture_cape();
    let mut preparation = prepared_cape(&profile);
    let before = batch.submissions[1..].to_vec();
    let java_calls = std::cell::Cell::new(0);
    apply_capes(
        &mut batch,
        &cape,
        &mut preparation,
        |_| None,
        |_| Some(&profile),
        |_| {
            java_calls.set(java_calls.get() + 1);
            Some(render_model::java_animation::JavaCapeInput {
                chase: bevy::math::Vec3::new(0.4, -0.8, 0.7),
                bob: 0.1,
                walked: 12.5,
                sneaking: true,
                ..Default::default()
            })
        },
        |_| true,
    );
    assert_eq!(
        java_calls.get(),
        0,
        "worn wings suppress Java cape evaluation"
    );
    assert_eq!(batch.submissions.len(), 3);
    for (wing, before) in batch.submissions[1..].iter().zip(before) {
        assert_eq!(wing.input, before.input);
        assert_eq!(wing.world_from_actor, before.world_from_actor);
        assert_eq!(wing.material, before.material);
        assert_eq!(
            &batch.skin_layers[wing.texture_layer as usize][..4],
            &[9, 8, 7, 255]
        );
        assert!(!batch.artwork.contains_key(&wing.input.identity));
    }
}

#[test]
fn independent_equal_capes_share_prepared_pixels() {
    let first_profile = profile(true);
    let next_profile = profile(true);
    let cape = fixture_cape();
    let mut preparation = prepared_cape(&first_profile);
    let mut first = batch();
    let mut next = batch();
    apply_capes(
        &mut first,
        &cape,
        &mut preparation,
        |_| None,
        |_| Some(&first_profile),
        |_| None,
        |_| true,
    );
    apply_capes(
        &mut next,
        &cape,
        &mut preparation,
        |_| None,
        |_| Some(&next_profile),
        |_| None,
        |_| true,
    );
    preparation.finish_fixture_batch();
    apply_capes(
        &mut next,
        &cape,
        &mut preparation,
        |_| None,
        |_| Some(&next_profile),
        |_| None,
        |_| true,
    );
    assert!(
        Arc::ptr_eq(first.skin_layers[1].pixels(), next.skin_layers[1].pixels()),
        "equal wire allocations must reuse their normalized cape"
    );
}

#[test]
fn cold_cape_preserves_wings_until_the_worker_is_ready() {
    let profile = profile(true);
    let cape = fixture_cape();
    let mut preparation = actor_animation::CapePreparationQueue::default();
    let mut pending = batch();
    let wings = pending.submissions[1].clone();
    let artwork = pending.artwork.clone();
    apply_capes(
        &mut pending,
        &cape,
        &mut preparation,
        |_| None,
        |_| Some(&profile),
        |_| None,
        |_| true,
    );
    assert_eq!(pending.submissions[1], wings);
    assert_eq!(pending.artwork, artwork);
    assert_eq!(pending.skin_layers.len(), 1);
    preparation.finish_fixture_batch();
    let mut ready = batch();
    apply_capes(
        &mut ready,
        &cape,
        &mut preparation,
        |_| None,
        |_| Some(&profile),
        |_| None,
        |_| true,
    );
    assert_eq!(ready.skin_layers.len(), 2);
    assert_eq!(ready.submissions[1].material, wings.material);
    assert_eq!(ready.submissions[1].input, wings.input);
    assert_eq!(&ready.skin_layers[1][..4], &[9, 8, 7, 255]);
}

/// Makes this fixture's cape ready without relying on a worker deadline.
fn prepared_cape(profile: &PlayerProfile) -> actor_animation::CapePreparationQueue {
    let mut preparation = actor_animation::CapePreparationQueue::default();
    if let PlayerSkin::Standard(skin) = &profile.skin
        && let Some(cape) = &skin.cape
    {
        preparation.request(cape);
        preparation.submit();
        preparation.finish_fixture_batch();
    }
    preparation
}

#[test]
fn visibility_hidden_body_keeps_cape_backed_wings_but_never_adds_a_cape() {
    for wings in [false, true] {
        let mut batch = batch();
        batch.submissions[0].route = ActorRigRoute::NoDraw;
        let profile = profile(true);
        let cape = fixture_cape();
        let mut preparation = prepared_cape(&profile);
        let before = batch.submissions[1].clone();
        apply_capes(
            &mut batch,
            &cape,
            &mut preparation,
            |_| panic!("hidden body must not pose a cape"),
            |_| Some(&profile),
            |_| None,
            |_| wings,
        );
        assert_eq!(batch.submissions.len(), 2);
        assert_eq!(batch.submissions[0].route, ActorRigRoute::NoDraw);
        assert_eq!(batch.submissions[1].route, before.route);
        assert_eq!(batch.submissions[1].input, before.input);
        assert_eq!(batch.skin_layers.len(), if wings { 2 } else { 1 });
    }
}

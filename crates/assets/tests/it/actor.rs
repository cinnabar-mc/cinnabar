use assets::{
    CompiledEntityAssets, EntityAssetKind, EntityAssetSource, EntityAssetSymbol,
    RuntimeActorCatalog, encode_actor_catalog, encode_entity_blob,
};
use sha2::{Digest, Sha256};

#[path = "actor/inheritance.rs"]
mod inheritance;

/// Builds a single-cube geometry for UV eligibility checks.
fn geometry(size: [f32; 3], uv: assets::EntityGeometryUv) -> assets::EntityGeometry {
    use assets::{EntityGeometryBone, EntityGeometryCube, EntityGeometryScalar as Scalar};
    assets::EntityGeometry {
        animation_no_head_bob: false,
        visible_bounds: None,
        identifier: "geometry.projectile".into(),
        inherits: None,
        source_index: 0,
        texture_width: 8,
        texture_height: 8,
        bones: vec![EntityGeometryBone {
            locators: Box::default(),
            name: "body".into(),
            parent: None,
            binding: None,
            pivot: None,
            rotation: None,
            bind_pose_rotation: None,
            mirror: None,
            inflate: None,
            never_render: None,
            reset: None,
            texture_meshes: Box::default(),
            poly_mesh: None,
            cubes: vec![EntityGeometryCube {
                origin: [Scalar::ZERO; 3],
                size: size.map(|v| Scalar::new(v).unwrap()),
                pivot: [Scalar::ZERO; 3],
                rotation: [Scalar::ZERO; 3],
                uv,
                inflate: Scalar::ZERO,
                mirror: false,
            }]
            .into(),
        }]
        .into(),
    }
}

#[test]
fn item_sprite_plane_does_not_require_the_unused_box_uv_envelope() {
    let geometry = geometry(
        [8.0, 8.0, 0.0],
        assets::EntityGeometryUv::Box([assets::EntityGeometryScalar::ZERO; 2]),
    );
    assert!(assets::neutral_actor_geometry_uvs_are_supported(
        &[geometry],
        0
    ));
}

#[test]
fn fish_fins_validate_drawable_uvs_instead_of_the_unused_box_layout() {
    use assets::{EntityGeometryScalar as Scalar, EntityGeometryUv};
    // Authored cod dorsal fin, salmon side fin, pufferfish tail and tropical tail.
    for (size, uv) in [
        ([0.0, 1.0, 6.0], [20.0, -6.0]),
        ([2.0, 0.0, 2.0], [-2.0, 0.0]),
        ([3.0, 0.0, 3.0], [-3.0, 0.0]),
        ([0.0, 3.0, 4.0], [24.0, -4.0]),
    ] {
        let mut model = geometry(
            size,
            EntityGeometryUv::Box(uv.map(|value| Scalar::new(value).unwrap())),
        );
        model.texture_width = 32;
        model.texture_height = 32;
        assert!(assets::neutral_actor_geometry_uvs_are_supported(
            &[model],
            0
        ));
    }
}

#[test]
fn a_fish_fin_with_out_of_bounds_drawable_uvs_is_still_rejected() {
    use assets::{EntityGeometryScalar as Scalar, EntityGeometryUv};
    for (size, uv) in [
        ([0.0, 1.0, 3.0], [3.0, -3.0]), // Opposing side ends beyond texture width.
        ([0.0, 1.0, 3.0], [2.0, -4.0]), // Both sides start above the texture.
        ([3.0, 0.0, 3.0], [-4.0, 0.0]), // Top starts left of the texture.
        ([3.0, 0.0, 3.0], [0.0, 0.0]),  // Opposing bottom ends beyond texture width.
    ] {
        let model = geometry(
            size,
            EntityGeometryUv::Box(uv.map(|value| Scalar::new(value).unwrap())),
        );
        assert!(!assets::neutral_actor_geometry_uvs_are_supported(
            &[model],
            0
        ));
    }
}

#[test]
fn inflated_fins_validate_faces_that_gained_area() {
    use assets::{EntityGeometryScalar as Scalar, EntityGeometryUv};
    for bone_inflate in [false, true] {
        let mut model = geometry(
            [0.0, 1.0, 3.0],
            EntityGeometryUv::Box([Scalar::new(2.0).unwrap(), Scalar::new(-3.0).unwrap()]),
        );
        let mut bones = model.bones.to_vec();
        if bone_inflate {
            bones[0].inflate = Scalar::new(0.1);
        }
        // Both producer paths resolve inflation on the cube before UV admission.
        let mut cubes = bones[0].cubes.to_vec();
        cubes[0].inflate = Scalar::new(0.1).unwrap();
        bones[0].cubes = cubes.into();
        model.bones = bones.into();
        assert!(!assets::neutral_actor_geometry_uvs_are_supported(
            &[model],
            0
        ));
    }
}

#[test]
fn omitted_face_uv_size_uses_cube_dimensions_for_bounds() {
    use assets::{
        EntityGeometryFaceUv, EntityGeometryFaceUvs, EntityGeometryScalar as Scalar,
        EntityGeometryUv,
    };
    let geometry = geometry(
        [0.0, 5.0, 16.0],
        EntityGeometryUv::Faces(EntityGeometryFaceUvs {
            north: None,
            south: None,
            east: Some(EntityGeometryFaceUv {
                uv_rotation: Default::default(),
                uv: [Scalar::ZERO; 2],
                uv_size: None,
            }),
            west: None,
            up: None,
            down: None,
        }),
    );
    assert!(!assets::neutral_actor_geometry_uvs_are_supported(
        &[geometry],
        0
    ));
}

fn entities() -> Box<[u8]> {
    encode_entity_blob(
        &CompiledEntityAssets {
            item_use_profiles: Box::new([]),
            seat_layouts: Box::new([]),
            interaction_traits: Box::new([]),
            source_manifest_sha256: [1; 32],
            block_visual_count: 0,
            sources: vec![EntityAssetSource {
                path: "entity/example.entity.json".into(),
                source_bytes: 2,
                source_sha256: Sha256::digest(b"{}").into(),
            }]
            .into(),
            symbols: vec![EntityAssetSymbol {
                mount_equipment: assets::entity::mount::MountEquipment::Unresolved,
                kind: EntityAssetKind::Entity,
                identifier: "minecraft:example".into(),
                source_index: 0,
                dependencies: Box::new([]),
            }]
            .into(),
            geometries: Box::new([]),
            animation_clips: Box::new([]),
            animation_channels: Box::new([]),
            animation_keyframes: Box::new([]),
            molang_symbols: Box::new([]),
            molang_expressions: Box::new([]),
            molang_ops: Box::new([]),
            molang_collections: Box::new([]),
            molang_collection_items: Box::new([]),
            controllers: Box::new([]),
            controller_states: Box::new([]),
            controller_animations: Box::new([]),
            controller_transitions: Box::new([]),
            rig_bindings: Box::new([]),
            rig_geometries: Box::new([]),
            rig_animations: Box::new([]),
            clip_schedules: Box::new([]),
            rig_controllers: Box::new([]),
            item_visuals: Box::new([]),
            item_visual_aliases: Box::new([]),
            render: Default::default(),
        }
        .with_unresolved_item_use()
        .with_unresolved_seats()
        .with_unresolved_interactions(),
    )
    .unwrap()
}

#[test]
fn empty_generic_catalog_is_explicit_and_bound_to_exact_parent_carrier() {
    let entities = entities();
    let bytes = encode_actor_catalog(&entities, &[], &[]).unwrap();
    let runtime = RuntimeActorCatalog::decode(
        &bytes,
        &assets::RuntimeEntityAssets::decode(&entities).unwrap(),
    )
    .unwrap();
    assert!(runtime.bindings().is_empty());
    assert!(runtime.textures().is_empty());
    assert_eq!(
        runtime.entity_identity(),
        <[u8; 32]>::from(Sha256::digest(&entities))
    );
    assert_eq!(bytes, encode_actor_catalog(&entities, &[], &[]).unwrap());
}

#[test]
fn malformed_rehashed_headers_cannot_bypass_carrier_policy_or_limits() {
    let entities = entities();
    let bytes = encode_actor_catalog(&entities, &[], &[]).unwrap();
    let entities = assets::RuntimeEntityAssets::decode(&entities).unwrap();
    let mut old = bytes.clone();
    old[..8].copy_from_slice(b"MCBEACT1");
    old[8..12].copy_from_slice(&1u32.to_le_bytes());
    let end = old.len() - 32;
    let hash = Sha256::digest(&old[..end]);
    old[end..].copy_from_slice(&hash);
    assert!(RuntimeActorCatalog::decode(&old, &entities).is_err());
    for offset in [0, 8, 12, 16, 20, 24, 56, 88, 120] {
        let mut modified = bytes.clone();
        modified[offset] ^= 1;
        let end = modified.len() - 32;
        let digest = Sha256::digest(&modified[..end]);
        modified[end..].copy_from_slice(&digest);
        assert!(
            RuntimeActorCatalog::decode(&modified, &entities).is_err(),
            "offset {offset}"
        );
    }
    for length in [0, 8, 128, bytes.len() - 1] {
        assert!(RuntimeActorCatalog::decode(&bytes[..length], &entities).is_err());
    }
}

#[test]
fn catalog_slim_skin_draws_its_left_leg_unmirrored() {
    use assets::starter_skins::{CLASSIC_SKIN_GEOMETRY, SLIM_SKIN_GEOMETRY};
    let mirrored = |identifier: &str, bone: &str| {
        let mut model = geometry(
            [1.0; 3],
            assets::EntityGeometryUv::Box([assets::EntityGeometryScalar::ZERO; 2]),
        );
        model.identifier = identifier.into();
        model.bones[0].name = bone.into();
        model.bones[0].mirror = Some(true);
        model.bones[0].cubes[0].mirror = true;
        assets::SkinGeometry::from_catalog(&model).unwrap().bones[0].cubes[0].mirror
    };
    assert!(!mirrored(SLIM_SKIN_GEOMETRY, "leftLeg"));
    assert!(mirrored(SLIM_SKIN_GEOMETRY, "rightLeg"));
    assert!(mirrored(CLASSIC_SKIN_GEOMETRY, "leftLeg"));
}

#[test]
fn catalog_skin_preserves_head_bob_flag_and_old_carriers_default_to_bobbing() {
    let mut model = geometry(
        [1.0; 3],
        assets::EntityGeometryUv::Box([assets::EntityGeometryScalar::ZERO; 2]),
    );
    let encoded = serde_json::to_value(&model).unwrap();
    assert!(encoded.get("animation_no_head_bob").is_none());
    let decoded: assets::EntityGeometry = serde_json::from_value(encoded).unwrap();
    assert!(!decoded.animation_no_head_bob);
    model.animation_no_head_bob = true;
    assert!(
        assets::SkinGeometry::from_catalog(&model)
            .unwrap()
            .animation_no_head_bob
    );
}

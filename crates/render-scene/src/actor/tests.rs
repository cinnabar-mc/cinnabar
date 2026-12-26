use render_api::PoseGeneration;
use render_model::{ActorRigRenderInput, RenderBoneTransform};

use super::*;

/// One visible actor drawn with the built-in diagnostic rig and frame-local skin `skin`.
fn submission(runtime_id: u64, skin: u32) -> ActorRigSubmission {
    let pose: Arc<[_]> = Arc::from(
        [RenderBoneTransform {
            rotation: [0.0, 0.0, 0.0, 1.0],
            translation_scale: [0.0, 0.0, 0.0, 1.0],
            axis_scale: render_model::UNIT_AXIS_SCALE,
        }; 6],
    );
    ActorRigSubmission {
        material: Default::default(),
        culling_bounds: Default::default(),
        input: ActorRigRenderInput {
            identity: ActorRenderIdentity {
                session_id: 1,
                dimension: 0,
                runtime_id,
                spawn_revision: std::num::NonZeroU64::MIN,
                ingress_sequence: 1,
                source_tick: None,
                movement_revision: 1,
                pose_generation: PoseGeneration::new(1),
                layer: render_model::ACTOR_LAYER_BODY,
            },
            rig: EntityRigId(u32::MAX),
            previous_bones: Arc::clone(&pose),
            current_bones: pose,
            completed_tick: 1,
            reset_generation: 1,
        },
        world_from_actor: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 64.0],
            [0.0, 0.0, 1.0, 0.0],
        ],
        position_remainder: [0.0; 3],
        texture_layer: skin,
        route: ActorRigRoute::Diagnostic,
        tint: 0,
        uv_anim: render_model::IDENTITY_UV_ANIM,
        light: 0,
        overlay_rgba8: 0,
    }
}

/// `count` distinct standard skins, each filled with its own index plus one.
fn skins(count: u8) -> Vec<SkinRgba8> {
    (1..=count)
        .map(|value| vec![value; render_model::STANDARD_SKIN_BYTES].into())
        .collect()
}

#[test]
fn drawn_actors_sample_their_own_resident_skin() {
    let mut scene = ActorRenderScene::default();
    let frame = scene.update_rigs(1.0, None, [submission(1, 0), submission(2, 1)], &skins(2));
    assert_eq!(frame.rig.instances.len(), 2);
    for (instance, entry) in frame.rig.instances.iter().zip(frame.rig.manifest.iter()) {
        let skin = frame
            .player_skin(instance.texture_layer)
            .expect("drawn skins are resident");
        assert_eq!(u64::from(skin[0]), entry.identity.runtime_id);
    }
}

#[test]
fn scene_reset_clears_the_published_frame() {
    let mut scene = ActorRenderScene::default();
    let frame = scene.update_rigs(1.0, None, [submission(7, 0)], &skins(1));
    assert_eq!(frame.rig.instances.len(), 1);
    scene.reset();
    assert!(scene.frame().rig.instances.is_empty());
    assert!(scene.frame().instance_pages.is_empty());
}

/// New skin models and item meshes share one catalog rebuild instead of one each.
#[test]
fn batched_geometries_rebuild_the_catalog_once() {
    let mut builder = render_model::ActorRigFrameBuilder::new([]).unwrap();
    let cuboid = |slot| {
        super::ActorRigGeometry::synthetic_cuboid(
            render_model::skin_rig_id(slot),
            [0.0; 3],
            [slot as f32 + 1.0, 1.0, 1.0],
            1,
        )
        .unwrap()
    };
    let before = builder.geometry_vertices().len();
    builder
        .insert_geometries((0..8).map(cuboid).collect())
        .unwrap();
    assert!((0..8).all(|slot| builder.contains_geometry(render_model::skin_rig_id(slot))));
    assert_eq!(builder.geometry_vertices().len(), before + 8 * 36);
    let mut duplicate = vec![cuboid(9)];
    duplicate.push(
        super::ActorRigGeometry::synthetic_cuboid(
            super::EntityRigId(u32::MAX),
            [0.0; 3],
            [1.0; 3],
            1,
        )
        .unwrap(),
    );
    assert!(builder.insert_geometries(duplicate).is_err());
    assert!(!builder.contains_geometry(render_model::skin_rig_id(9)));
}

#[test]
fn review_render_geometry_replacement_keeps_configured_artwork() {
    let (pages, _) = render_model::ActorArtworkPages::default().with_equipment_rasters(&[
        render_model::EquipmentRaster {
            width: 1,
            height: 1,
            rgba8: Arc::from([1, 2, 3, 255]),
        },
    ]);
    let mut scene = ActorRenderScene::default();
    scene.configure_artwork(pages);
    let before = Arc::clone(&scene.frame.artwork);
    scene.replace_pack_entities(None).unwrap();
    assert!(Arc::ptr_eq(&before, &scene.frame.artwork));
}

/// Two empty rig frames differ only in their generation and count as the same, at any partial
/// tick; a frame with an actor never does.
#[test]
fn consecutive_empty_rig_frames_are_the_same_empty_frame() {
    let mut scene = ActorRenderScene::default();
    let assignments = std::collections::HashMap::new();
    let first = scene
        .update_rigs_with_artwork(0.25, None, [], &[], &assignments)
        .clone();
    let second = scene
        .update_rigs_with_artwork(0.75, None, [], &[], &assignments)
        .clone();
    assert_ne!(first.rig.frame_generation, second.rig.frame_generation);
    assert!(second.same_empty_frame(&first));
    assert!(first.same_empty_frame(&second));
    let drawn = scene
        .update_rigs(0.5, None, [submission(7, 0)], &skins(1))
        .clone();
    assert!(!drawn.same_empty_frame(&second));
    assert!(!second.same_empty_frame(&drawn));
    // The shared geometry catalog compares by allocation: equal spans in a new allocation are
    // a new catalog, and the check never reads vertex or span contents.
    let mut copied = second.clone();
    copied.rig.geometry_spans = Arc::from(&*second.rig.geometry_spans);
    assert!(!copied.same_empty_frame(&second));
}

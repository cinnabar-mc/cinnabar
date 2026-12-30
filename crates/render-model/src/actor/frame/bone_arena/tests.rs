use super::*;
use crate::UNIT_AXIS_SCALE;
use crate::actor::frame::{
    ActorDrawManifestEntry, ActorGpuInstance, ActorRenderIdentity, ActorRigFrameBuilder,
    ActorRigGeometry, ActorRigRejects, ActorRigRenderFrame, ActorRigRenderInput, ActorRigRoute,
    ActorRigSubmission, EntityRigId,
};
use render_api::PoseGeneration;
use std::sync::Arc;

/// Creates a finite pose with rotation, translation and nonuniform scale.
fn bone(index: usize) -> RenderBoneTransform {
    RenderBoneTransform {
        rotation: [0.0, 0.25, 0.0, 0.75],
        translation_scale: [index as f32 * 0.01, 0.5, -0.25, 1.0],
        axis_scale: [0.75, 1.25, 1.0, 1.0],
    }
}

/// Reproduces the old per-actor temporary matrix collection for comparison.
fn reference_matrices(
    transforms: &[RenderBoneTransform],
    pivots: &[[f32; 3]],
) -> Option<Vec<[[f32; 4]; 3]>> {
    transforms
        .iter()
        .enumerate()
        .map(|(index, transform)| {
            affine_matrix(*transform, pivots.get(index).copied().unwrap_or([0.0; 3]))
        })
        .collect()
}

/// Creates a complete actor submission without any equipment or asset dependency.
fn submission(runtime_id: u64, bones: usize) -> ActorRigSubmission {
    ActorRigSubmission {
        material: Default::default(),
        culling_bounds: Default::default(),
        input: ActorRigRenderInput {
            identity: ActorRenderIdentity {
                session_id: 1,
                dimension: 0,
                runtime_id,
                spawn_revision: std::num::NonZeroU64::MIN,
                ingress_sequence: runtime_id,
                source_tick: Some(1),
                movement_revision: 1,
                pose_generation: PoseGeneration::new(1),
                layer: 0,
            },
            rig: EntityRigId(3),
            previous_bones: (0..bones).map(bone).collect(),
            current_bones: (1..=bones).map(bone).collect(),
            completed_tick: 7,
            reset_generation: 1,
        },
        world_from_actor: [
            [1.0, 0.0, 0.0, runtime_id as f32],
            [0.0, 1.0, 0.0, 64.0],
            [0.0, 0.0, 1.0, 0.0],
        ],
        position_remainder: [0.0; 3],
        texture_layer: 0,
        route: ActorRigRoute::Compiled,
        tint: 0,
        uv_anim: crate::IDENTITY_UV_ANIM,
        light: 0,
        overlay_rgba8: 0,
    }
}

#[test]
fn shared_arenas_survive_placement_changes_and_split_at_the_first_distinct_pair() {
    let geometry =
        ActorRigGeometry::synthetic_cuboid(EntityRigId(3), [0.0; 3], [1.0; 3], 3).unwrap();
    let mut builder = ActorRigFrameBuilder::new([geometry]).unwrap();
    let mut a = submission(1, 3);
    a.input.current_bones = Arc::clone(&a.input.previous_bones);
    let first = builder.build(0.1, None, [a.clone()]);
    assert!(Arc::ptr_eq(&first.previous_bones, &first.current_bones));
    a.world_from_actor[0][3] += 2.0;
    let moved = builder.build(0.2, None, [a.clone()]);
    assert!(Arc::ptr_eq(&first.previous_bones, &moved.current_bones));
    assert_ne!(first.instances, moved.instances);

    let b = submission(2, 3);
    let mut c = submission(3, 3);
    c.input.current_bones = Arc::clone(&c.input.previous_bones);
    let distinct = builder.build(0.3, None, [b]);
    let mixed = builder.build(0.4, None, [a.clone(), submission(2, 3), c]);
    assert_eq!(mixed.previous_bones.len(), 9);
    for (index, draw) in mixed.manifest.iter().enumerate() {
        let expected = if draw.identity.runtime_id == 2 {
            &distinct
        } else {
            &first
        };
        let range = index * 3..index * 3 + 3;
        assert_eq!(
            &mixed.previous_bones[range.clone()],
            expected.previous_bones.as_ref()
        );
        assert_eq!(&mixed.current_bones[range], expected.current_bones.as_ref());
    }
    let shared = builder.build(0.5, None, [a]);
    assert!(Arc::ptr_eq(&shared.previous_bones, &shared.current_bones));
    assert_eq!(shared.current_bones, first.current_bones);
}

#[test]
fn publication_preserves_signed_zero_and_prior_frame_bytes() {
    let mut published = Arc::<[Matrix]>::default();
    let mut matrices = [[[0.0; 4]; 3]; 1];
    PublishedBones::update(&mut published, &matrices);
    let original = Arc::clone(&published);
    matrices[0][1][2] = -0.0;
    PublishedBones::update(&mut published, &matrices);
    let changed = Arc::clone(&published);
    assert_eq!(original[0][1][2].to_bits(), 0.0_f32.to_bits());
    assert_eq!(changed[0][1][2].to_bits(), (-0.0_f32).to_bits());
    let before = test_alloc::thread_allocations();
    PublishedBones::update(&mut published, &matrices);
    assert_eq!(test_alloc::thread_allocations(), before);
    assert!(Arc::ptr_eq(&changed, &published));
}

/// Compares every draw field and the packed bytes, allowing for separate builder lifetimes.
fn assert_matches_cold(
    actual: &ActorRigRenderFrame,
    geometry: &ActorRigGeometry,
    inputs: &[ActorRigSubmission],
) {
    let mut cold = ActorRigFrameBuilder::new([geometry.clone()]).unwrap();
    cold.frame_generation = actual.frame_generation - 1;
    let mut expected = cold.build(0.75, None, inputs.iter().cloned());
    expected.geometry_vertices.epoch = actual.geometry_vertices.epoch;
    assert_eq!(actual, &expected);
    assert_eq!(
        bytemuck::cast_slice::<_, u8>(&actual.instances[..]),
        bytemuck::cast_slice::<_, u8>(&expected.instances[..])
    );
    for (drawn, reference) in [
        (&actual.previous_bones, &expected.previous_bones),
        (&actual.current_bones, &expected.current_bones),
    ] {
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(&drawn[..]),
            bytemuck::cast_slice::<_, u8>(&reference[..])
        );
    }
}

#[test]
fn crowd_motion_reuses_both_arenas_and_one_sample_converts_only_its_new_endpoint() {
    let geometry =
        ActorRigGeometry::synthetic_cuboid(EntityRigId(3), [0.0; 3], [1.0; 3], 12).unwrap();
    let mut builder = ActorRigFrameBuilder::new([geometry.clone()]).unwrap();
    let mut crowd: Vec<_> = (1..=50).map(|id| submission(id, 12)).collect();
    let first = builder.build(0.0, None, crowd.iter().cloned());
    for actor in &mut crowd {
        actor.world_from_actor[2][3] += 1.5;
        actor.material.glint.time_seconds = 0.125;
        actor.light = crate::pack_actor_light(4, 7);
        actor.overlay_rgba8 = 0x44556677;
    }
    let moved = builder.build(0.75, None, crowd.iter().cloned());
    assert_matches_cold(&moved, &geometry, &crowd);
    assert_ne!(first.instances, moved.instances);
    assert!(Arc::ptr_eq(&first.previous_bones, &moved.previous_bones));
    assert!(Arc::ptr_eq(&first.current_bones, &moved.current_bones));
    assert_eq!(builder.matrices.converted_bones, 0);
    assert!(builder.scratch.poses.scratch.is_empty());

    Arc::make_mut(&mut crowd[24].input.current_bones)[7] = bone(123);
    let sampled = builder.build(0.75, None, crowd.iter().cloned());
    assert_matches_cold(&sampled, &geometry, &crowd);
    assert!(Arc::ptr_eq(&moved.previous_bones, &sampled.previous_bones));
    assert!(!Arc::ptr_eq(&moved.current_bones, &sampled.current_bones));
    assert_eq!(builder.matrices.converted_bones, 12);
    assert_eq!(builder.scratch.poses.changed, [false, true]);

    crowd[24].input.previous_bones = Arc::clone(&crowd[24].input.current_bones);
    let advanced = builder.build(0.75, None, crowd.iter().cloned());
    assert_matches_cold(&advanced, &geometry, &crowd);
    assert!(Arc::ptr_eq(&sampled.current_bones, &advanced.current_bones));
    assert_eq!(builder.matrices.converted_bones, 0);
    assert_eq!(builder.scratch.poses.changed, [true, false]);
}

#[test]
fn converging_endpoints_reuse_current_across_an_unrelated_catalog_insert() {
    let geometry =
        ActorRigGeometry::synthetic_cuboid(EntityRigId(3), [0.0; 3], [1.0; 3], 3).unwrap();
    let mut builder = ActorRigFrameBuilder::new([geometry.clone()]).unwrap();
    let mut actor = submission(1, 3);
    let distinct = builder.build(0.5, None, [actor.clone()]);
    actor.input.previous_bones = Arc::clone(&actor.input.current_bones);
    builder
        .insert_geometry(geometry.with_id(EntityRigId(4)))
        .unwrap();
    let shared = builder.build(0.5, None, [actor.clone()]);
    assert!(Arc::ptr_eq(&distinct.current_bones, &shared.previous_bones));
    assert!(Arc::ptr_eq(&distinct.current_bones, &shared.current_bones));
    assert!(builder.scratch.poses.scratch.is_empty());
    assert_eq!(builder.matrices.converted_bones, 0);

    // The manifest comparison recognizes bit-identical poses before conversion.
    actor.input.current_bones = Arc::from(actor.input.current_bones.as_ref());
    let equal = builder.build(0.5, None, [actor]);
    assert!(Arc::ptr_eq(&shared.current_bones, &equal.current_bones));
    assert!(Arc::ptr_eq(&shared.manifest, &equal.manifest));
    assert_eq!(builder.matrices.converted_bones, 0);
}

#[test]
fn a_shared_pose_is_converted_once_then_released_after_departure() {
    let geometry =
        ActorRigGeometry::synthetic_cuboid(EntityRigId(3), [0.0; 3], [1.0; 3], 3).unwrap();
    let mut builder = ActorRigFrameBuilder::new([geometry.clone()]).unwrap();
    let mut actor = submission(1, 3);
    actor.input.current_bones = Arc::clone(&actor.input.previous_bones);
    let source = Arc::downgrade(&actor.input.previous_bones);
    let original = builder.build(0.75, None, [actor]);
    assert_eq!(builder.matrices.converted_bones, 3);
    assert!(Arc::ptr_eq(
        &original.previous_bones,
        &original.current_bones
    ));
    assert!(source.upgrade().is_some());

    let mut replacement = submission(1, 3);
    Arc::make_mut(&mut replacement.input.previous_bones)[1] = bone(999);
    replacement.input.current_bones = Arc::clone(&replacement.input.previous_bones);
    let replaced = builder.build(0.75, None, [replacement.clone()]);
    assert_matches_cold(&replaced, &geometry, &[replacement]);
    assert_ne!(replaced.current_bones, original.current_bones);
    assert_eq!(builder.matrices.converted_bones, 3);

    let empty = builder.build(0.75, None, []);
    assert_matches_cold(&empty, &geometry, &[]);
    assert!(source.upgrade().is_none());
    assert!(builder.scratch.poses.sources.is_empty());
    let again = builder.build(0.75, None, []);
    assert!(Arc::ptr_eq(&empty.previous_bones, &again.previous_bones));
    assert!(builder.matrices.entries.is_empty());
}

/// A still survivor must not keep the poses of everyone who left alive.
#[test]
fn a_still_survivor_releases_departed_poses_and_keeps_its_own() {
    let geometry =
        ActorRigGeometry::synthetic_cuboid(EntityRigId(3), [0.0; 3], [1.0; 3], 3).unwrap();
    let mut builder = ActorRigFrameBuilder::new([geometry]).unwrap();
    let mut crowd: Vec<_> = (1..=8).map(|id| submission(id, 3)).collect();
    let full = builder.build(0.0, None, crowd.iter().cloned());
    assert_eq!(full.instances.len(), 8);
    let departed: Vec<_> = crowd
        .drain(1..)
        .flat_map(|actor| [actor.input.previous_bones, actor.input.current_bones])
        .map(|pose| Arc::downgrade(&pose))
        .collect();
    let shrunk = builder.build(0.0, None, crowd.iter().cloned());
    assert_eq!(shrunk.instances.len(), 1);
    for step in 1..=3 {
        crowd[0].world_from_actor[0][3] += 0.5;
        let still = builder.build(step as f32 * 0.25, None, crowd.iter().cloned());
        assert!(Arc::ptr_eq(&shrunk.manifest, &still.manifest));
        assert!(departed.iter().all(|pose| pose.upgrade().is_none()));
        assert_eq!(builder.matrices.entries.len(), 2);
        assert!(builder.matrices.spare.is_empty());
        assert!(
            !builder.matrices.unswept,
            "a settled manifest is not walked"
        );
    }

    crowd.push(submission(9, 3));
    let joined = builder.build(1.0, None, crowd.iter().cloned());
    assert_eq!(joined.instances.len(), 2);
    assert_eq!(
        builder.matrices.converted_bones, 6,
        "only the arrival's two poses convert"
    );
}

/// A draw with one invalid endpoint must not keep the valid one alive after it leaves.
#[test]
fn a_rejected_draw_pins_neither_endpoint_unless_an_admitted_draw_shares_it() {
    let geometry =
        ActorRigGeometry::synthetic_cuboid(EntityRigId(3), [0.0; 3], [1.0; 3], 3).unwrap();
    let rejected = |id| {
        let mut actor = submission(id, 3);
        Arc::make_mut(&mut actor.input.current_bones)[2].rotation = [0.0; 4];
        actor
    };
    for admitted in [0, 1] {
        let mut builder = ActorRigFrameBuilder::new([geometry.clone()]).unwrap();
        let crowd: Vec<_> = (0..admitted).map(|_| submission(1, 3)).collect();
        let leaving = rejected(2);
        let valid = Arc::downgrade(&leaving.input.previous_bones);
        let first = builder.build(0.0, None, crowd.iter().cloned().chain([leaving]));
        assert_eq!(first.rejects.non_finite_pose, 1);
        assert_eq!(first.instances.len(), admitted);
        for _ in 0..2 {
            let after = builder.build(0.0, None, crowd.iter().cloned());
            assert_eq!(after.instances.len(), admitted);
            assert!(valid.upgrade().is_none(), "{admitted} admitted");
            assert_eq!(builder.matrices.entries.len(), admitted * 2);
        }
    }

    // The admitted draw keeps a shared endpoint whichever of the two comes first.
    for [kept, leaving] in [[1, 2], [2, 1]] {
        let mut builder = ActorRigFrameBuilder::new([geometry.clone()]).unwrap();
        let kept = submission(kept, 3);
        let mut leaving = rejected(leaving);
        leaving.input.previous_bones = Arc::clone(&kept.input.previous_bones);
        let first = builder.build(0.0, None, [kept.clone(), leaving]);
        assert_eq!(first.instances.len(), 1);
        for _ in 0..2 {
            let after = builder.build(0.0, None, [kept.clone()]);
            assert_eq!(after.instances.len(), 1);
            assert_eq!(builder.matrices.entries.len(), 2);
        }
    }
}

#[test]
fn rejected_draws_do_not_dirty_the_admitted_sequence_and_removals_compact_it() {
    let geometry =
        ActorRigGeometry::synthetic_cuboid(EntityRigId(3), [0.0; 3], [1.0; 3], 3).unwrap();
    let mut builder = ActorRigFrameBuilder::new([geometry.clone()]).unwrap();
    let mut actors: Vec<_> = (1..=5).map(|id| submission(id, 3)).collect();
    let first = builder.build(0.75, None, [actors[0].clone(), actors[4].clone()]);
    Arc::make_mut(&mut actors[1].input.current_bones)[2].rotation = [0.0; 4];
    actors[2].input.reset_generation = u64::MAX;
    actors[3].input.rig = EntityRigId(99);
    Arc::make_mut(&mut actors[3].input.previous_bones)[1].rotation[0] = f32::NAN;
    let filtered = builder.build(0.75, None, actors.iter().cloned());
    assert_matches_cold(&filtered, &geometry, &actors);
    assert_eq!(filtered.rejects.non_finite_pose, 2);
    assert_eq!(filtered.rejects.invalid_identity, 1);
    assert!(Arc::ptr_eq(&first.previous_bones, &filtered.previous_bones));
    assert!(Arc::ptr_eq(&first.current_bones, &filtered.current_bones));
    assert!(builder.scratch.poses.scratch.is_empty());
    actors.remove(0);
    let compact = builder.build(0.75, None, actors.iter().cloned());
    assert_matches_cold(&compact, &geometry, &actors);
    assert_eq!(compact.manifest[0].previous_bone_base, 0);
    assert_eq!(compact.current_bones.len(), 3);
}

#[test]
fn actor_pose_accepts_models_above_the_player_skin_bone_limit() {
    let count = assets::MAX_SKIN_GEOMETRY_BONES + 1;
    let geometry = ActorRigGeometry::synthetic_cuboid(EntityRigId(3), [0.0; 3], [1.0; 3], count)
        .expect("an actor model has a separate bone contract from a player skin");
    let mut builder = ActorRigFrameBuilder::new([geometry]).unwrap();
    let frame = builder.build(0.5, None, [submission(1, count)]);
    assert_eq!(frame.instances.len(), 1);
    assert_eq!(frame.previous_bones.len(), count);
    assert_eq!(frame.current_bones.len(), count);
    assert_eq!(frame.rejects, ActorRigRejects::default());
}

#[test]
fn large_actor_models_share_the_bounded_pose_arena() {
    let bones = crate::MAX_RENDER_BONES_PER_ACTOR;
    let capacity = crate::actor::MAX_ACTOR_POSE_BONES / bones;
    assert!(capacity < crate::MAX_RENDERED_PLAYERS);
    let geometry =
        ActorRigGeometry::synthetic_cuboid(EntityRigId(3), [0.0; 3], [1.0; 3], bones).unwrap();
    let mut builder = ActorRigFrameBuilder::new([geometry]).unwrap();
    let mut actors: Vec<_> = (1..=capacity + 1)
        .map(|id| submission(id as u64, bones))
        .collect();
    let frame = builder.build(0.5, None, actors.iter().cloned());
    assert_eq!(frame.instances.len(), capacity);
    assert_eq!(frame.rejects.bone_capacity, 1);
    assert_eq!(frame.rejects.actor_capacity, 0);
    assert!(
        (frame.previous_bones.len() + frame.current_bones.len()) * crate::ACTOR_BONE_MATRIX_BYTES
            <= crate::MAX_ACTOR_BONE_ARENA_BYTES
    );
    Arc::make_mut(&mut actors[capacity].input.current_bones)[0] = bone(123);
    let again = builder.build(0.5, None, actors.iter().cloned());
    assert_eq!(again.rejects, frame.rejects);
    assert_eq!(again.manifest, frame.manifest);
    assert!(Arc::ptr_eq(&frame.previous_bones, &again.previous_bones));
    assert!(Arc::ptr_eq(&frame.current_bones, &again.current_bones));
    assert_eq!(builder.matrices.converted_bones, 0);
    actors.remove(0);
    let shifted = builder.build(0.5, None, actors);
    assert_eq!(shifted.rejects, ActorRigRejects::default());
    assert_eq!(shifted.instances.len(), capacity);
    assert_eq!(builder.matrices.converted_bones, 2 * bones);
    assert_ne!(shifted.current_bones, again.current_bones);
}

#[test]
fn actor_bodies_use_the_shared_instance_arena_above_the_player_skin_budget() {
    let count = crate::MAX_RENDERED_PLAYERS + 1;
    let geometry =
        ActorRigGeometry::synthetic_cuboid(EntityRigId(3), [0.0; 3], [1.0; 3], 1).unwrap();
    let mut builder = ActorRigFrameBuilder::new([geometry]).unwrap();
    let frame = builder.build(0.5, None, (1..=count).map(|id| submission(id as u64, 1)));
    assert_eq!(frame.instances.len(), count);
    assert_eq!(frame.rejects, ActorRigRejects::default());
    assert_eq!(
        frame.manifest.last().unwrap().identity.runtime_id,
        count as u64
    );
}

#[test]
fn shared_instance_arena_still_bounds_body_admission() {
    let count = crate::actor::MAX_ACTOR_RENDER_INSTANCES;
    let geometry =
        ActorRigGeometry::synthetic_cuboid(EntityRigId(3), [0.0; 3], [1.0; 3], 1).unwrap();
    let mut builder = ActorRigFrameBuilder::new([geometry]).unwrap();
    let frame = builder.build(
        0.5,
        None,
        (1..=count + 1).map(|id| submission(id as u64, 1)),
    );
    assert_eq!(frame.instances.len(), count);
    assert_eq!(frame.rejects.actor_capacity, 1);
    assert_eq!(frame.rejects.bone_capacity, 0);
}

#[test]
fn append_preserves_existing_matrices_and_reuses_the_final_arena_allocation() {
    let mut arena = Vec::with_capacity(100);
    arena.push([[5.0; 4]; 3]);
    let capacity = arena.capacity();
    let transforms: Vec<_> = (0..64).map(bone).collect();
    let pivots = [[0.25, 0.5, -0.25]; 64];
    let reference = reference_matrices(&transforms, &pivots).unwrap();
    assert!(append_pose_matrices(&mut arena, &transforms, &pivots));
    assert_eq!(arena.capacity(), capacity);
    assert_eq!(arena[0], [[5.0; 4]; 3]);
    assert_eq!(arena[1..], reference);
}

#[test]
fn draw_light_multiplier_keeps_finite_values_and_defaults_non_finite_inputs() {
    let geometry =
        ActorRigGeometry::synthetic_cuboid(EntityRigId(3), [0.0; 3], [1.0; 3], 1).unwrap();
    let mut builder = ActorRigFrameBuilder::new([geometry]).unwrap();
    assert_eq!(ActorGpuInstance::default().light_color_multiplier, 1.0);
    for value in [-0.25, 0.5, 1.8, f32::NAN, f32::INFINITY] {
        let mut input = submission(1, 1);
        input.material.light_color_multiplier = value;
        let frame = builder.build(0.5, None, [input]);
        assert_eq!(frame.instances.len(), 1);
        assert_eq!(
            frame.instances[0].light_color_multiplier,
            if value.is_finite() { value } else { 1.0 }
        );
    }
}

#[test]
fn invalid_late_bones_roll_back_the_entire_pose_without_touching_the_prefix() {
    for invalid in [
        RenderBoneTransform {
            rotation: [0.0; 4],
            ..bone(0)
        },
        RenderBoneTransform {
            translation_scale: [f32::NAN, 0.0, 0.0, 1.0],
            axis_scale: UNIT_AXIS_SCALE,
            ..bone(0)
        },
    ] {
        let mut arena = vec![[[5.0; 4]; 3]];
        let transforms = [bone(0), bone(1), invalid];
        assert!(reference_matrices(&transforms, &[]).is_none());
        assert!(!append_pose_matrices(&mut arena, &transforms, &[]));
        assert_eq!(arena, vec![[[5.0; 4]; 3]]);
    }
}

/// Finite components whose composed scale overflows cannot publish invalid GPU matrices.
#[test]
fn finite_pose_overflow_rolls_back_the_entire_pose() {
    let invalid = RenderBoneTransform {
        translation_scale: [0.0, 0.0, 0.0, f32::MAX],
        axis_scale: [f32::MAX, 1.0, 1.0, 1.0],
        ..bone(0)
    };
    assert!(invalid.is_finite());
    let prefix = vec![[[5.0; 4]; 3]];
    let mut arena = prefix.clone();
    assert!(!append_pose_matrices(&mut arena, &[bone(0), invalid], &[]));
    assert_eq!(arena, prefix);
}

#[test]
fn complete_frames_match_reference_matrices_and_invalid_actors_leave_no_arena_holes() {
    let geometry =
        ActorRigGeometry::synthetic_cuboid(EntityRigId(3), [0.0; 3], [1.0, 2.0, 1.0], 4).unwrap();
    let pivots = Arc::clone(&geometry.bone_pivots);
    let mut builder = ActorRigFrameBuilder::new([geometry]).unwrap();
    let mut inputs: Vec<_> = (1..=5).map(|id| submission(id, 3)).collect();
    // Invalid quaternions are finite and reach the late matrix validation after an append starts.
    Arc::make_mut(&mut inputs[1].input.current_bones)[2].rotation = [0.0; 4];
    Arc::make_mut(&mut inputs[2].input.previous_bones)[2].rotation = [0.0; 4];
    inputs[3].input.reset_generation = u64::from(u32::MAX) + 1;
    let geometry_index = builder.catalog.indices[&EntityRigId(3)];
    let mut previous_bones = Vec::new();
    let mut current_bones = Vec::new();
    let mut instances = Vec::new();
    let mut manifest = Vec::new();
    let mut rasters = Vec::new();
    for input in [&inputs[0], &inputs[4]] {
        let base = previous_bones.len() as u32;
        previous_bones.extend(reference_matrices(&input.input.previous_bones, &pivots).unwrap());
        current_bones.extend(reference_matrices(&input.input.current_bones, &pivots).unwrap());
        let instance_index = instances.len() as u32;
        instances.push(ActorGpuInstance {
            glint: input.material.glint.parameters(),
            world_from_actor: input.world_from_actor,
            position_remainder: input.position_remainder,
            previous_bone_base: base,
            current_bone_base: base,
            geometry_id: geometry_index,
            texture_layer: input.texture_layer,
            partial_tick: 0.5,
            reset_generation: 1,
            tint: input.tint,
            uv_anim: input.uv_anim,
            light: input.light,
            overlay_rgba8: input.overlay_rgba8,
            multitexture_layers: [u32::MAX; 2],
            material: input.material.gpu_word(),
            dissolve_multiplier: input.material.dissolve_multiplier,
            light_color_multiplier: input.material.light_color_multiplier,
            raster: intern_raster(&mut rasters, input.material.raster()),
            mask_layers: [u32::MAX; 2],
            mask_strength: 0.0,
        });
        manifest.push(ActorDrawManifestEntry {
            identity: input.input.identity,
            rig: input.input.rig,
            completed_tick: input.input.completed_tick,
            reset_generation: 1,
            route: input.route,
            instance_index,
            previous_bone_base: base,
            current_bone_base: base,
            bone_count: 3,
        });
    }
    let expected = ActorRigRenderFrame {
        frame_generation: 1,
        geometry_revision: builder.catalog.revision,
        instances: instances.into(),
        previous_bones: previous_bones.into(),
        current_bones: current_bones.into(),
        geometry_vertices: builder.catalog.vertices.clone(),
        geometry_spans: Arc::clone(&builder.catalog.published_spans),
        manifest: manifest.into(),
        rasters: rasters.into(),
        maximum_vertex_count: builder.catalog.published_spans[geometry_index as usize].vertex_count,
        rejects: ActorRigRejects {
            non_finite_pose: 2,
            invalid_identity: 1,
            ..ActorRigRejects::default()
        },
    };
    assert_eq!(builder.build(0.5, None, inputs), expected);
}

#[test]
fn replacing_geometry_rebinds_a_cached_pose_to_its_new_pivots() {
    let id = EntityRigId(3);
    let geometry = ActorRigGeometry::synthetic_cuboid(id, [0.0; 3], [1.0; 3], 1).unwrap();
    let mut builder = ActorRigFrameBuilder::new([geometry.clone()]).unwrap();
    let input = submission(1, 1);
    let before = builder.build(0.5, None, [input.clone()]);
    let mut replacement = geometry;
    replacement.bone_pivots = Arc::from([[0.25, 1.5, -0.5]]);
    builder.insert_geometry(replacement.clone()).unwrap();
    let after = builder.build(0.5, None, [input.clone()]);
    assert_ne!(before.current_bones, after.current_bones);
    assert_eq!(
        after.current_bones.as_ref(),
        reference_matrices(&input.input.current_bones, &replacement.bone_pivots).unwrap()
    );
    assert_eq!(
        after.previous_bones.as_ref(),
        reference_matrices(&input.input.previous_bones, &replacement.bone_pivots).unwrap()
    );
}

#[test]
fn combined_session_pack_replacement_rebinds_cached_poses_to_new_pivots() {
    for id in [crate::pack_rig_id(0), crate::pack_equipment_rig_id(0)] {
        let geometry = ActorRigGeometry::synthetic_cuboid(id, [0.0; 3], [1.0; 3], 1).unwrap();
        let mut builder = ActorRigFrameBuilder::new([geometry.clone()]).unwrap();
        let mut input = submission(1, 1);
        input.input.rig = id;
        let before = builder.build(0.5, None, [input.clone()]);
        let mut replacement = geometry;
        replacement.bone_pivots = Arc::from([[0.25, 1.5, -0.5]]);
        let (entities, equipment) = if id == crate::pack_rig_id(0) {
            (vec![replacement.clone()], Vec::new())
        } else {
            (Vec::new(), vec![replacement.clone()])
        };
        assert_eq!(
            builder.replace_session_pack_geometries(entities, equipment),
            (Ok(()), Ok(()))
        );
        let after = builder.build(0.5, None, [input.clone()]);
        assert_ne!(before.current_bones, after.current_bones, "rig {id:?}");
        assert_eq!(
            after.current_bones.as_ref(),
            reference_matrices(&input.input.current_bones, &replacement.bone_pivots).unwrap(),
            "rig {id:?}"
        );
        assert_eq!(
            after.previous_bones.as_ref(),
            reference_matrices(&input.input.previous_bones, &replacement.bone_pivots).unwrap(),
            "rig {id:?}"
        );
    }
}

#[test]
fn invalid_reset_generation_preserves_the_previous_maximum_vertex_count_behavior() {
    let geometry =
        ActorRigGeometry::synthetic_cuboid(EntityRigId(3), [0.0; 3], [1.0; 3], 1).unwrap();
    let vertices = geometry.vertices.len() as u32;
    let mut builder = ActorRigFrameBuilder::new([geometry]).unwrap();
    let mut input = submission(1, 3);
    input.input.reset_generation = u64::from(u32::MAX) + 1;
    let frame = builder.build(0.5, None, [input]);
    assert_eq!(frame.maximum_vertex_count, vertices);
    assert_eq!(builder.build(0.5, None, []).maximum_vertex_count, 0);
    assert_eq!(frame.rejects.invalid_identity, 1);
    assert!(frame.instances.is_empty());
    assert!(frame.previous_bones.is_empty());
    assert!(frame.current_bones.is_empty());
}

#[test]
#[ignore = "benchmark"]
fn frame_cost_bench_actor_bone_arena_50x64() {
    let previous: Vec<_> = (0..64).map(bone).collect();
    let current: Vec<_> = (1..=64).map(bone).collect();
    let pivots = [[0.25, 0.5, -0.25]; 64];
    let mut samples = [Vec::new(), Vec::new()];
    let mut frames = [(Vec::new(), Vec::new()), (Vec::new(), Vec::new())];
    // Alternate order across eleven batches so a changing host load affects both paths.
    for batch in 0..11 {
        let order = if batch % 2 == 0 {
            [false, true]
        } else {
            [true, false]
        };
        for optimized in order {
            let started = std::time::Instant::now();
            let mut valid = true;
            for _ in 0..50 {
                let mut previous_arena = Vec::new();
                let mut current_arena = Vec::new();
                for _ in 0..50 {
                    if optimized {
                        valid &= append_pose_matrices(
                            &mut previous_arena,
                            std::hint::black_box(&previous),
                            &pivots,
                        );
                        valid &= append_pose_matrices(
                            &mut current_arena,
                            std::hint::black_box(&current),
                            &pivots,
                        );
                    } else {
                        previous_arena.extend(
                            reference_matrices(std::hint::black_box(&previous), &pivots).unwrap(),
                        );
                        current_arena.extend(
                            reference_matrices(std::hint::black_box(&current), &pivots).unwrap(),
                        );
                    }
                }
                frames[usize::from(optimized)] =
                    std::hint::black_box((previous_arena, current_arena));
            }
            samples[usize::from(optimized)].push(started.elapsed() / 50);
            assert!(valid);
        }
        assert_eq!(frames[0], frames[1]);
    }
    for values in &mut samples {
        values.sort();
    }
    eprintln!(
        "FRAME_COST actor_bone_arena_50x64: median_old={:.3}ms median_new={:.3}ms temporary_pose_allocations=100->0 batches=11",
        samples[0][5].as_secs_f64() * 1e3,
        samples[1][5].as_secs_f64() * 1e3,
    );
}

#[test]
fn review_render_pose_cache_accounts_for_changed_bone_pivots() {
    let pose: Arc<[RenderBoneTransform]> = Arc::from([bone(0)]);
    let mut cache = PoseMatrixCache::default();
    let key = pose_key(&pose, EntityRigId(3));
    assert!(
        cache
            .prepare(&pose, EntityRigId(3), &Arc::from([[0.0; 3]]))
            .is_some()
    );
    let old = cache.entries[&key].matrices.clone();
    let pivots: Arc<[[f32; 3]]> = Arc::from([[1.0, 2.0, 3.0]]);
    let expected = reference_matrices(&pose, &pivots).unwrap();
    assert!(cache.prepare(&pose, EntityRigId(3), &pivots).is_some());
    let actual = &cache.entries[&key].matrices;
    assert_eq!(actual, &expected);
    assert_ne!(actual, &old);
}

#[test]
fn draw_readiness_shares_rejections_without_changing_frame_or_cache_state() {
    let geometry =
        ActorRigGeometry::synthetic_cuboid(EntityRigId(3), [0.0; 3], [1.0; 3], 1).unwrap();
    let mut builder = ActorRigFrameBuilder::new([geometry]).unwrap();
    let good = submission(1, 1);
    assert!(builder.can_draw_submission(&good));
    assert_eq!(builder.frame_generation, 0);
    assert!(builder.matrices.entries.is_empty());
    assert_eq!(builder.build(0.0, None, [good.clone()]).instances.len(), 1);
    for change in 0..5 {
        let generation = builder.frame_generation;
        let cached = builder.matrices.entries.len();
        let mut bad = good.clone();
        match change {
            0 => bad.route = ActorRigRoute::NoDraw,
            1 => bad.input.rig = EntityRigId(u32::MAX),
            2 => bad.input.reset_generation = u64::MAX,
            3 => bad.world_from_actor[0][0] = f32::NAN,
            _ => {
                let mut bone = bone(0);
                bone.rotation = [0.0; 4];
                bad.input.current_bones = Arc::from([bone]);
            }
        }
        let allocated = test_alloc::thread_allocations();
        assert!(!builder.can_draw_submission(&bad));
        assert_eq!(test_alloc::thread_allocations() - allocated, 0);
        assert_eq!(builder.frame_generation, generation);
        assert_eq!(builder.matrices.entries.len(), cached);
        assert!(builder.build(0.0, None, [bad]).instances.is_empty());
    }
    builder.frame_generation = u64::MAX;
    assert!(!builder.can_draw_submission(&good));
    assert!(builder.build(0.0, None, [good]).instances.is_empty());
}

/// Interns a raster state the way the frame builder does, returning its table index.
fn intern_raster(
    rasters: &mut Vec<render_api::render_state::RenderState>,
    raster: render_api::render_state::RenderState,
) -> u32 {
    match rasters.iter().position(|existing| *existing == raster) {
        Some(index) => index as u32,
        None => {
            rasters.push(raster);
            rasters.len() as u32 - 1
        }
    }
}

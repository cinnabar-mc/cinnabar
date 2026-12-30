use super::*;
use render_api::PoseGeneration;
use render_model::{ActorRenderIdentity, ActorRigGeometrySpan};

/// Publishes deterministic dense endpoints with distinct bytes for each actor and bone.
pub(super) fn frame(actors: &[(u64, usize)]) -> ActorRigRenderFrame {
    let mut instances = Vec::new();
    let mut manifest = Vec::new();
    let mut previous = Vec::new();
    for &(id, count) in actors {
        let base = previous.len() as u32;
        instances.push(ActorGpuInstance {
            world_from_actor: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
            ],
            previous_bone_base: base,
            current_bone_base: base,
            partial_tick: 0.25,
            reset_generation: 1,
            ..Default::default()
        });
        manifest.push(ActorDrawManifestEntry {
            identity: ActorRenderIdentity {
                session_id: 1,
                dimension: 0,
                runtime_id: id,
                spawn_revision: std::num::NonZeroU64::MIN,
                ingress_sequence: 1,
                source_tick: Some(1),
                movement_revision: 1,
                pose_generation: PoseGeneration::new(1),
                layer: 0,
            },
            rig: EntityRigId(0),
            completed_tick: 1,
            reset_generation: 1,
            route: ActorRigRoute::Compiled,
            instance_index: (instances.len() - 1) as u32,
            previous_bone_base: base,
            current_bone_base: base,
            bone_count: count as u32,
        });
        previous.extend((0..count).map(|bone| {
            [
                [1.0, 0.0, 0.0, id as f32],
                [0.0, 1.0, 0.0, bone as f32],
                [0.0, 0.0, 1.0, 0.0],
            ]
        }));
    }
    let current = previous
        .iter()
        .map(|matrix| {
            let mut matrix = *matrix;
            matrix[2][3] = 2.0;
            matrix
        })
        .collect::<Vec<_>>();
    ActorRigRenderFrame {
        frame_generation: 1,
        geometry_revision: 1,
        instances: instances.into(),
        manifest: manifest.into(),
        previous_bones: previous.into(),
        current_bones: current.into(),
        geometry_spans: Arc::from([ActorRigGeometrySpan {
            first_vertex: 0,
            vertex_count: 3,
        }]),
        maximum_vertex_count: 3,
        ..Default::default()
    }
}

/// Prepares renderer data from an immutable CPU publication.
pub(super) fn prepare(cache: &mut BoneResidency, frame: &ActorRigRenderFrame) -> BoneFrame {
    cache.prepare(frame, &[]).unwrap()
}

/// Applies exactly the planned GPU writes, then checks every endpoint and projected record.
pub(super) fn apply_and_compare(
    cache: &BoneResidency,
    prepared: &BoneFrame,
    source: &ActorRigRenderFrame,
    gpu: &mut [Vec<u8>; 2],
) {
    cache.writes(prepared, |current, offset, bytes| {
        let buffer = &mut gpu[usize::from(current)];
        let offset = offset as usize;
        if buffer.len() < offset + bytes.len() {
            buffer.resize(offset + bytes.len(), 0);
        }
        buffer[offset..offset + bytes.len()].copy_from_slice(bytes);
    });
    for (index, entry) in source.manifest.iter().enumerate() {
        let projected = &prepared.manifest[index];
        let instance = &prepared.instances[index];
        assert_eq!(projected.previous_bone_base, instance.previous_bone_base);
        assert_eq!(projected.current_bone_base, instance.current_bone_base);
        for (buffer, bones, original, resident) in [
            (
                &gpu[0],
                &source.previous_bones,
                entry.previous_bone_base,
                projected.previous_bone_base,
            ),
            (
                &gpu[1],
                &source.current_bones,
                entry.current_bone_base,
                projected.current_bone_base,
            ),
        ] {
            let length = entry.bone_count as usize;
            let expected = bytemuck::cast_slice::<_, u8>(
                &bones[original as usize..original as usize + length],
            );
            let start = resident as usize * ACTOR_BONE_MATRIX_BYTES;
            assert_eq!(&buffer[start..start + expected.len()], expected);
        }
        let mut restored = *instance;
        restored.previous_bone_base = entry.previous_bone_base;
        restored.current_bone_base = entry.current_bone_base;
        assert_eq!(
            bytemuck::bytes_of(&restored),
            bytemuck::bytes_of(&source.instances[index])
        );
        let mut restored = projected.clone();
        restored.previous_bone_base = entry.previous_bone_base;
        restored.current_bone_base = entry.current_bone_base;
        assert_eq!(&restored, entry);
    }
    assert!(
        (cache.previous.len() + cache.current.len()) * ACTOR_BONE_MATRIX_BYTES
            <= render_model::MAX_ACTOR_BONE_ARENA_BYTES
    );
    assert!(cache.slots.len() <= MAX_ACTOR_RENDER_INSTANCES);
    let mut ranges = cache
        .slots
        .iter()
        .map(|slot| slot.range.clone())
        .collect::<Vec<_>>();
    ranges.sort_by_key(|range| range.start);
    assert!(ranges.windows(2).all(|pair| pair[0].end <= pair[1].start));
}

#[test]
fn production_builder_reuses_endpoints_while_instance_scalars_advance() {
    use render_model::{
        ActorRigFrameBuilder, ActorRigGeometry, ActorRigRenderInput, ActorRigSubmission,
        RenderBoneTransform,
    };
    let geometry =
        ActorRigGeometry::synthetic_cuboid(EntityRigId(0), [0.0; 3], [1.0; 3], 30).unwrap();
    let mut builder = ActorRigFrameBuilder::new([geometry]).unwrap();
    let pose: Arc<[RenderBoneTransform]> = vec![
        RenderBoneTransform {
            rotation: [0.0, 0.0, 0.0, 1.0],
            translation_scale: [0.0, 0.0, 0.0, 1.0],
            axis_scale: render_model::UNIT_AXIS_SCALE,
        };
        30
    ]
    .into();
    let base = frame(&(1..=100).map(|id| (id, 30)).collect::<Vec<_>>());
    let mut submissions = base
        .manifest
        .iter()
        .map(|entry| ActorRigSubmission {
            material: Default::default(),
            culling_bounds: Default::default(),
            input: ActorRigRenderInput {
                identity: entry.identity,
                rig: EntityRigId(0),
                previous_bones: Arc::clone(&pose),
                current_bones: Arc::clone(&pose),
                completed_tick: 1,
                reset_generation: 1,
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
            overlay_rgba8: 0,
            uv_anim: render_model::IDENTITY_UV_ANIM,
            light: 0,
        })
        .collect::<Vec<_>>();
    let first = builder.build(0.0, None, submissions.clone());
    assert_eq!(first.instances.len(), 100);
    let mut cache = BoneResidency::default();
    let mut gpu = [Vec::new(), Vec::new()];
    let uploaded = prepare(&mut cache, &first);
    assert_eq!(
        uploaded.uploaded_bytes(),
        100 * 30 * ACTOR_BONE_MATRIX_BYTES * 2
    );
    assert_eq!((uploaded.previous.len(), uploaded.current.len()), (1, 1));
    apply_and_compare(&cache, &uploaded, &first, &mut gpu);
    for submission in &mut submissions {
        submission.world_from_actor[0][3] = 17.0;
        submission.tint = 0xffaabbcc;
    }
    let second = builder.build(0.75, None, submissions.clone());
    let uploaded = prepare(&mut cache, &second);
    assert_eq!(uploaded.shared, [true, true]);
    assert_eq!(uploaded.uploaded_bytes(), 0);
    assert_eq!(uploaded.instances[0].partial_tick, 0.75);
    assert_eq!(uploaded.instances[0].world_from_actor[0][3], 17.0);
    apply_and_compare(&cache, &uploaded, &second, &mut gpu);
    Arc::make_mut(&mut submissions[0].input.current_bones)[0].translation_scale[0] = 3.0;
    let third = builder.build(1.0, None, submissions);
    assert_eq!(
        third.manifest[0].identity.pose_generation,
        second.manifest[0].identity.pose_generation
    );
    let uploaded = prepare(&mut cache, &third);
    assert_eq!(uploaded.uploaded_bytes(), 30 * ACTOR_BONE_MATRIX_BYTES);
    apply_and_compare(&cache, &uploaded, &third, &mut gpu);
}

#[test]
fn tick_rollover_and_reset_keep_the_shared_clock_separate_from_endpoint_writes() {
    let mut source = frame(&[(1, 2), (2, 3)]);
    let mut cache = BoneResidency::default();
    let mut gpu = [Vec::new(), Vec::new()];
    let first = prepare(&mut cache, &source);
    apply_and_compare(&cache, &first, &source, &mut gpu);
    for tick in [0.5, 1.0, 0.0] {
        for instance in Arc::make_mut(&mut source.instances) {
            instance.partial_tick = tick;
        }
        if tick == 0.0 {
            for entry in Arc::make_mut(&mut source.manifest) {
                entry.completed_tick += 1;
            }
            source.previous_bones = source.current_bones.clone();
            Arc::make_mut(&mut source.current_bones)[0][2][3] += 1.0;
        }
        let next = prepare(&mut cache, &source);
        assert_eq!(next.shared_tick, Some(tick));
        assert_eq!(
            next.uploaded_bytes(),
            if tick == 0.0 {
                7 * ACTOR_BONE_MATRIX_BYTES
            } else {
                0
            }
        );
        apply_and_compare(&cache, &next, &source, &mut gpu);
    }
    Arc::make_mut(&mut source.manifest)[1].reset_generation += 1;
    Arc::make_mut(&mut source.instances)[1].partial_tick = 0.75;
    let mixed = prepare(&mut cache, &source);
    assert_eq!(mixed.shared_tick, None);
    assert_eq!(mixed.uploaded_bytes(), 6 * ACTOR_BONE_MATRIX_BYTES);
    apply_and_compare(&cache, &mixed, &source, &mut gpu);
}

#[test]
fn mixed_crowd_only_rewrites_clock_exceptions_and_the_reset_owners_bones() {
    use super::super::plan::{encode_mixed, instance_writes};
    let mut source = frame(&(1..=80).map(|id| (id, 2)).collect::<Vec<_>>());
    let mut cache = BoneResidency::default();
    let first = prepare(&mut cache, &source);
    let mut resident = first.instances.to_vec();
    let mut old = first.instances;
    let mut previous = None;
    let mut scratch = Vec::new();
    let mut writes = Vec::new();
    for (tick, exceptions, expected) in [
        (0.5, &[0usize, 33][..], vec![0..1, 33..34]),
        (0.625, &[0, 33], vec![]),
        (0.75, &[79], vec![0..1, 33..34, 79..80]),
        (1.0, &[], std::iter::once(79..80).collect()),
    ] {
        for (i, instance) in Arc::make_mut(&mut source.instances).iter_mut().enumerate() {
            instance.partial_tick = if exceptions.contains(&i) { 0.125 } else { tick };
        }
        if tick == 0.5 {
            Arc::make_mut(&mut source.manifest)[0].reset_generation += 1;
            Arc::make_mut(&mut source.instances)[0].reset_generation += 1;
        }
        let next = prepare(&mut cache, &source);
        assert_eq!(next.shared_tick, Some(tick));
        assert_eq!(
            next.uploaded_bytes(),
            if tick == 0.5 {
                4 * ACTOR_BONE_MATRIX_BYTES
            } else {
                0
            }
        );
        instance_writes(
            &mut writes,
            &old,
            &next.instances,
            false,
            previous,
            next.shared_tick,
        );
        assert_eq!(writes, expected);
        let data = if next.mixed {
            encode_mixed(&mut scratch, &next.instances, &writes, tick)
        } else {
            next.instances.as_ref()
        };
        for run in &writes {
            resident[run.clone()].copy_from_slice(&data[run.clone()]);
        }
        for (mut actual, wanted) in resident.iter().copied().zip(next.instances.iter()) {
            if actual.previous_bone_base == u32::MAX {
                actual.previous_bone_base = actual.current_bone_base;
            } else {
                actual.partial_tick = tick;
            }
            assert_eq!(&actual, wanted);
        }
        previous = next.shared_tick;
        old = next.instances;
    }
}

#[test]
fn moving_layers_keep_the_plan_but_replacement_owners_and_dissolve_poses_do_not() {
    use super::super::plan::{Inputs, instance_writes};
    let mut frame = render_scene::ActorRenderFrame {
        rig: frame(&[(11, 2), (12, 2), (13, 2)]),
        instance_pages: Arc::from([1; 3]),
        ..Default::default()
    };
    let mut cache = BoneResidency::default();
    let first = prepare(&mut cache, &frame.rig);
    let plan = Inputs::new(&frame, &first);
    let actor = &mut Arc::make_mut(&mut frame.rig.instances)[1];
    actor.world_from_actor[0][3] = 2.;
    actor.overlay_rgba8 = 0xff0000ff;
    actor.light = 3;
    actor.glint[0] = 1.;
    Arc::make_mut(&mut frame.rig.manifest)[1]
        .identity
        .movement_revision += 1;
    let moved = prepare(&mut cache, &frame.rig);
    let mut writes = Vec::new();
    instance_writes(
        &mut writes,
        &first.instances,
        &moved.instances,
        false,
        None,
        None,
    );
    assert_eq!(writes.as_slice(), std::slice::from_ref(&(1..2)));
    assert!(moved.stable_owners);
    assert!(!Arc::ptr_eq(&first.manifest, &moved.manifest));
    assert!(plan.matches(&frame, &first.instances, &first.manifest, &moved, &writes));

    Arc::make_mut(&mut frame.rig.manifest)[1]
        .identity
        .runtime_id = 14;
    let replaced = prepare(&mut cache, &frame.rig);
    assert!(!replaced.stable_owners);
    assert!(!plan.matches(&frame, &moved.instances, &moved.manifest, &replaced, &[]));

    Arc::make_mut(&mut frame.rig.instances)[1].material =
        assets::EntityRenderMaterial::DissolveDepth as u32;
    let mask = prepare(&mut cache, &frame.rig);
    assert!(mask.stable_owners);
    assert!(!plan.matches(
        &frame,
        &replaced.instances,
        &replaced.manifest,
        &mask,
        &writes
    ));
    let mask_plan = Inputs::new(&frame, &mask);
    Arc::make_mut(&mut frame.rig.manifest)[1]
        .identity
        .pose_generation = PoseGeneration::new(2);
    let changed = prepare(&mut cache, &frame.rig);
    assert!(changed.stable_owners);
    assert!(!mask_plan.matches(&frame, &mask.instances, &mask.manifest, &changed, &[]));
}

#[test]
fn stable_crowd_shares_projections_and_skips_each_unchanged_endpoint() {
    let mut source = frame(&(1..=150).map(|id| (id, 3)).collect::<Vec<_>>());
    let mut cache = BoneResidency::default();
    let mut gpu = [Vec::new(), Vec::new()];
    let first = prepare(&mut cache, &source);
    apply_and_compare(&cache, &first, &source, &mut gpu);
    Arc::make_mut(&mut source.instances)[30].world_from_actor[0][3] = 7.0;
    let moved = prepare(&mut cache, &source);
    assert_eq!(moved.shared, [true, true]);
    assert_eq!(moved.uploaded_bytes(), 0);
    assert!(Arc::ptr_eq(&moved.instances, &source.instances));
    assert!(Arc::ptr_eq(&moved.manifest, &source.manifest));
    apply_and_compare(&cache, &moved, &source, &mut gpu);

    source.current_bones = source.current_bones.to_vec().into();
    let copied = prepare(&mut cache, &source);
    assert_eq!(copied.shared, [true, false]);
    assert_eq!(copied.uploaded_bytes(), 0);
    Arc::make_mut(&mut source.previous_bones)[42][0][2] = -0.0;
    let changed = prepare(&mut cache, &source);
    assert_eq!(changed.shared, [false, true]);
    assert_eq!(changed.previous.as_slice(), std::slice::from_ref(&(42..45)));
    assert!(changed.current.is_empty());
    apply_and_compare(&cache, &changed, &source, &mut gpu);
}

#[test]
fn shared_endpoints_follow_source_offsets_resets_routes_and_reordered_owners() {
    let mut source = frame(&[(1, 2), (2, 2), (3, 2), (4, 2)]);
    let mut cache = BoneResidency::default();
    let mut gpu = [Vec::new(), Vec::new()];
    let first = prepare(&mut cache, &source);
    apply_and_compare(&cache, &first, &source, &mut gpu);

    let entries = Arc::make_mut(&mut source.manifest);
    entries[0].reset_generation += 1;
    entries[2].route = ActorRigRoute::StaticFallback;
    let dirty = prepare(&mut cache, &source);
    assert_eq!(dirty.shared, [true, true]);
    assert!(Arc::ptr_eq(&dirty.instances, &source.instances));
    assert_eq!(dirty.previous.as_slice(), &[0..2, 4..6]);
    assert_eq!(dirty.current.as_slice(), &[0..2, 4..6]);
    apply_and_compare(&cache, &dirty, &source, &mut gpu);

    for (index, base) in [(0, 2), (1, 0)] {
        Arc::make_mut(&mut source.manifest)[index].current_bone_base = base;
        Arc::make_mut(&mut source.instances)[index].current_bone_base = base;
    }
    let remapped = prepare(&mut cache, &source);
    assert!(remapped.previous.is_empty());
    assert_eq!(remapped.current.as_slice(), std::slice::from_ref(&(0..4)));
    apply_and_compare(&cache, &remapped, &source, &mut gpu);
    let entries = Arc::make_mut(&mut source.manifest);
    entries[2].identity.runtime_id = 4;
    entries[3].identity.runtime_id = 3;
    let reordered = prepare(&mut cache, &source);
    assert_eq!(reordered.manifest[2].current_bone_base, 6);
    apply_and_compare(&cache, &reordered, &source, &mut gpu);
    let stable = prepare(&mut cache, &source);
    assert_eq!(stable.shared, [true, true]);
    assert_eq!(stable.uploaded_bytes(), 0);
    apply_and_compare(&cache, &stable, &source, &mut gpu);
}

#[test]
fn exact_bytes_not_generations_control_both_endpoint_writes() {
    let mut source = frame(&[(1, 2)]);
    let mut cache = BoneResidency::default();
    prepare(&mut cache, &source);
    source.frame_generation += 1;
    Arc::make_mut(&mut source.manifest)[0]
        .identity
        .pose_generation = PoseGeneration::new(9);
    source.previous_bones = source.previous_bones.to_vec().into();
    assert_eq!(prepare(&mut cache, &source).uploaded_bytes(), 0);
    Arc::make_mut(&mut source.previous_bones)[0][0][1] = -0.0;
    let change = prepare(&mut cache, &source);
    assert_eq!(change.uploaded_bytes(), 2 * ACTOR_BONE_MATRIX_BYTES);
    assert!(change.current.is_empty());
    Arc::make_mut(&mut source.current_bones)[1][1][3] = 7.0;
    let change = prepare(&mut cache, &source);
    assert_eq!(change.uploaded_bytes(), 2 * ACTOR_BONE_MATRIX_BYTES);
    assert!(change.previous.is_empty());
}

#[test]
fn reordering_and_skipped_publications_preserve_dense_sources_and_stable_slots() {
    let first = frame(&[(1, 3), (2, 5)]);
    let snapshot = first.clone();
    let mut cache = BoneResidency::default();
    let mut gpu = [Vec::new(), Vec::new()];
    let prepared = prepare(&mut cache, &first);
    apply_and_compare(&cache, &prepared, &first, &mut gpu);
    let mut latest = frame(&[(2, 5), (3, 2), (1, 3)]);
    latest.frame_generation = 20; // Intermediate publications were never extracted.
    Arc::make_mut(&mut latest.instances)[0].partial_tick = 0.8;
    let prepared = prepare(&mut cache, &latest);
    assert_eq!(prepared.instances[0].current_bone_base, 3);
    assert_eq!(prepared.instances[2].current_bone_base, 0);
    assert_eq!(prepared.uploaded_bytes(), 2 * 2 * ACTOR_BONE_MATRIX_BYTES);
    apply_and_compare(&cache, &prepared, &latest, &mut gpu);
    assert_eq!(first, snapshot);
    assert_eq!(latest.instances[0].current_bone_base, 0);
    assert_eq!(latest.manifest[2].instance_index, 2);
}

#[test]
fn layers_lifetimes_resets_and_resource_replacement_refresh_bones() {
    let first = frame(&[(1, 2)]);
    let bytes = 2 * 2 * ACTOR_BONE_MATRIX_BYTES;
    let mut cache = BoneResidency::default();
    prepare(&mut cache, &first);
    for change in 0..7 {
        let mut next = first.clone();
        let entry = &mut Arc::make_mut(&mut next.manifest)[0];
        match change {
            0 => entry.identity.session_id += 1,
            1 => entry.identity.dimension += 1,
            2 => {
                entry.identity.spawn_revision =
                    entry.identity.spawn_revision.checked_add(1).unwrap()
            }
            3 => entry.identity.layer += 1,
            4 => entry.rig.0 += 1,
            5 => entry.reset_generation += 1,
            _ => entry.route = ActorRigRoute::StaticFallback,
        }
        assert_eq!(prepare(&mut cache, &next).uploaded_bytes(), bytes);
        prepare(&mut cache, &first);
    }
    cache.clear();
    assert_eq!(prepare(&mut cache, &first).uploaded_bytes(), bytes);
    let mut replacement = BoneResidency::default();
    assert_eq!(prepare(&mut replacement, &first).uploaded_bytes(), bytes);
    let mut layers = frame(&[(1, 2), (1, 2)]);
    Arc::make_mut(&mut layers.manifest)[1].identity.layer = 1;
    let prepared = prepare(&mut cache, &layers);
    assert_ne!(
        prepared.instances[0].current_bone_base,
        prepared.instances[1].current_bone_base
    );
}

/// A new skin model or item mesh changes geometry, not the bones already on the GPU.
#[test]
fn geometry_appends_retain_slots_and_upload_only_newcomers() {
    let mut cache = BoneResidency::default();
    let mut gpu = [Vec::new(), Vec::new()];
    let first = frame(&[(1, 3), (2, 5), (3, 2)]);
    let prepared = prepare(&mut cache, &first);
    apply_and_compare(&cache, &prepared, &first, &mut gpu);
    cache.recycle(prepared.previous, prepared.current);

    let mut appended = first.clone();
    appended.geometry_revision += 1;
    let prepared = prepare(&mut cache, &appended);
    assert_eq!(prepared.uploaded_bytes(), 0);
    apply_and_compare(&cache, &prepared, &appended, &mut gpu);
    cache.recycle(prepared.previous, prepared.current);

    // The newcomer draws first, so every survivor also changes its place in the draw order.
    let mut newcomer = frame(&[(4, 4), (1, 3), (2, 5), (3, 2)]);
    newcomer.geometry_revision += 2;
    let prepared = prepare(&mut cache, &newcomer);
    for dirty in [&prepared.previous, &prepared.current] {
        assert_eq!(dirty.as_slice(), std::slice::from_ref(&(10..14)));
    }
    let bases = prepared
        .instances
        .iter()
        .map(|instance| instance.current_bone_base)
        .collect::<Vec<_>>();
    assert_eq!(bases, [10, 0, 3, 8]);
    apply_and_compare(&cache, &prepared, &newcomer, &mut gpu);
}

/// Upload order follows arena offsets, never draw or lookup order.
#[test]
fn a_moving_crowd_coalesces_endpoints_without_overwriting_quiet_actors() {
    let mut cache = BoneResidency::default();
    let mut source = frame(&(1..=30).map(|id| (id, 3)).collect::<Vec<_>>());
    let mut gpu = [Vec::new(), Vec::new()];
    let first = prepare(&mut cache, &source);
    apply_and_compare(&cache, &first, &source, &mut gpu);
    cache.recycle(first.previous, first.current);
    for (index, bone) in Arc::make_mut(&mut source.current_bones)
        .iter_mut()
        .enumerate()
    {
        if !(30..33).contains(&index) {
            bone[0][3] += 1.0;
        }
    }
    let moving = prepare(&mut cache, &source);
    assert!(moving.previous.is_empty());
    assert_eq!(moving.current.as_slice(), &[0..30, 33..90]);
    apply_and_compare(&cache, &moving, &source, &mut gpu);
    cache.recycle(moving.previous, moving.current);
    assert_eq!(prepare(&mut cache, &source).uploaded_bytes(), 0);
}

#[test]
fn dirty_ranges_are_ordered_and_coalesced_after_reordering() {
    let mut cache = BoneResidency::default();
    let mut gpu = [Vec::new(), Vec::new()];
    let first = frame(&[(1, 2), (2, 3), (3, 4), (4, 1)]);
    let prepared = prepare(&mut cache, &first);
    apply_and_compare(&cache, &prepared, &first, &mut gpu);
    let mut moved = frame(&[(4, 1), (3, 4), (2, 3), (1, 2)]);
    // Dense bases 0, 5 and 8 belong to actors 4, 2 and 1, resident at 9, 2 and 0.
    for bone in [0, 5, 8] {
        Arc::make_mut(&mut moved.current_bones)[bone][0][1] = 9.0;
    }
    let prepared = prepare(&mut cache, &moved);
    assert!(prepared.previous.is_empty());
    assert_eq!(prepared.current.as_slice(), [0..5, 9..10]);
    apply_and_compare(&cache, &prepared, &moved, &mut gpu);
}

#[test]
fn resized_and_reused_slots_upload_even_when_old_bytes_are_identical() {
    let mut cache = BoneResidency::default();
    let mut gpu = [Vec::new(), Vec::new()];
    let first = frame(&[(1, 4), (2, 3)]);
    let prepared = prepare(&mut cache, &first);
    apply_and_compare(&cache, &prepared, &first, &mut gpu);
    let smaller = frame(&[(1, 2), (2, 3)]);
    let prepared = prepare(&mut cache, &smaller);
    assert_eq!(prepared.uploaded_bytes(), 2 * 2 * ACTOR_BONE_MATRIX_BYTES);
    assert_eq!(prepared.instances[1].current_bone_base, 4);
    apply_and_compare(&cache, &prepared, &smaller, &mut gpu);
    let mut replacement = smaller.clone();
    Arc::make_mut(&mut replacement.manifest)[0]
        .identity
        .runtime_id = 99;
    let prepared = prepare(&mut cache, &replacement);
    assert_eq!(prepared.uploaded_bytes(), 2 * 2 * ACTOR_BONE_MATRIX_BYTES);
    apply_and_compare(&cache, &prepared, &replacement, &mut gpu);
}

#[test]
fn fragmentation_compacts_without_losing_admitted_actors_or_increasing_capacity() {
    let size = MAX_RENDER_BONES_PER_ACTOR / 2;
    let mut actors = Vec::new();
    let mut remaining = MAX_ACTOR_POSE_BONES;
    while remaining != 0 {
        let count = remaining.min(size);
        actors.push((actors.len() as u64 + 1, count));
        remaining -= count;
    }
    assert!(actors.len() < MAX_ACTOR_RENDER_INSTANCES);
    let mut cache = BoneResidency::default();
    let mut gpu = [Vec::new(), Vec::new()];
    let full = frame(&actors);
    let prepared = prepare(&mut cache, &full);
    apply_and_compare(&cache, &prepared, &full, &mut gpu);
    let last = actors.last().unwrap().0;
    actors.retain(|(id, _)| id % 2 == 0 || *id == last);
    actors.push((last + 1, size * 2));
    let sparse = frame(&actors);
    let prepared = prepare(&mut cache, &sparse);
    assert!(prepared.compacted);
    assert_eq!(prepared.instances.len(), actors.len());
    assert_eq!(
        prepared.uploaded_bytes(),
        sparse.previous_bones.len() * ACTOR_BONE_MATRIX_BYTES * 2
    );
    apply_and_compare(&cache, &prepared, &sparse, &mut gpu);
    let stable = prepare(&mut cache, &sparse);
    assert_eq!(stable.shared, [true, true]);
    assert_eq!(stable.uploaded_bytes(), 0);
    apply_and_compare(&cache, &stable, &sparse, &mut gpu);
}

#[test]
fn invalid_or_empty_publication_discards_proof_without_partial_draws() {
    let original = frame(&[(1, 2), (2, 3)]);
    let mut cache = BoneResidency::default();
    for bad in 0..6 {
        prepare(&mut cache, &original);
        let mut next = original.clone();
        match bad {
            0 => Arc::make_mut(&mut next.manifest)[1].bone_count = u32::MAX,
            1 => Arc::make_mut(&mut next.manifest)[0].previous_bone_base = u32::MAX,
            2 => Arc::make_mut(&mut next.manifest)[1].identity.runtime_id = 1,
            3 => Arc::make_mut(&mut next.instances)[0].geometry_id = u32::MAX,
            4 => Arc::make_mut(&mut next.manifest)[0].route = ActorRigRoute::NoDraw,
            _ => next = ActorRigRenderFrame::default(),
        }
        assert!(cache.prepare(&next, &[]).is_none());
        assert!(cache.slots.is_empty());
        assert_eq!(
            prepare(&mut cache, &original).uploaded_bytes(),
            5 * 2 * ACTOR_BONE_MATRIX_BYTES
        );
    }
}

#[test]
fn a_held_manifest_keeps_its_encoded_offsets_after_a_replacement() {
    let mut cache = BoneResidency::default();
    prepare(&mut cache, &frame(&[(1, 2), (2, 3)]));
    let source = frame(&[(2, 3), (1, 2)]);
    let prepared = prepare(&mut cache, &source);
    assert_ne!(
        prepared.manifest[0].previous_bone_base,
        source.manifest[0].previous_bone_base
    );
    let held = prepared.manifest.to_vec();
    let replacement = prepare(&mut cache, &frame(&[(2, 7), (1, 2)]));
    assert!(!Arc::ptr_eq(&replacement.manifest, &prepared.manifest));
    assert_eq!(prepared.manifest[0].bone_count, 3);
    assert_eq!(replacement.manifest[0].bone_count, 7);
    assert_eq!(&*prepared.manifest, held);
}

/// Reads a single matrix from fake GPU bytes without imposing alignment on the byte buffer.
fn gpu_matrix(bytes: &[u8], index: usize) -> Matrix {
    let start = index * ACTOR_BONE_MATRIX_BYTES;
    bytemuck::pod_read_unaligned(&bytes[start..start + ACTOR_BONE_MATRIX_BYTES])
}

#[test]
fn interpolated_points_normals_and_motion_history_keep_dense_cpu_contract() {
    use crate::motion_blur::{actor_history::ActorHistory, history::CameraHistory};
    use bevy::math::{Mat4, UVec4, Vec3, Vec4};
    let camera = CameraHistory::new(
        Mat4::IDENTITY,
        Mat4::IDENTITY,
        UVec4::new(0, 0, 640, 320),
        0,
    );
    let mut history = ActorHistory::default();
    let mut reference = ActorHistory::default();
    let mut cache = BoneResidency::default();
    let mut gpu = [Vec::new(), Vec::new()];
    for (step, alpha) in [0.0, 0.25, 1.0].into_iter().enumerate() {
        let mut source = if step == 0 {
            frame(&[(1, 2), (2, 3)])
        } else {
            frame(&[(2, 3), (1, 2)])
        };
        for instance in Arc::make_mut(&mut source.instances) {
            instance.partial_tick = alpha;
        }
        if step == 2 {
            Arc::make_mut(&mut source.manifest)[0].reset_generation += 1;
        }
        let untouched = source.clone();
        let prepared = prepare(&mut cache, &source);
        apply_and_compare(&cache, &prepared, &source, &mut gpu);
        for (index, entry) in source.manifest.iter().enumerate() {
            for bone in 0..entry.bone_count as usize {
                let a = source.previous_bones[entry.previous_bone_base as usize + bone];
                let b = source.current_bones[entry.current_bone_base as usize + bone];
                let ga = gpu_matrix(
                    &gpu[0],
                    prepared.instances[index].previous_bone_base as usize + bone,
                );
                let gb = gpu_matrix(
                    &gpu[1],
                    prepared.instances[index].current_bone_base as usize + bone,
                );
                for w in [0.0, 1.0] {
                    let point = Vec4::new(0.2, -0.5, 1.0, w);
                    let transform = |matrix: Matrix| {
                        Vec3::from_array(matrix.map(|row| Vec4::from_array(row).dot(point)))
                    };
                    let expected = transform(a).lerp(transform(b), alpha);
                    let actual =
                        transform(ga).lerp(transform(gb), prepared.instances[index].partial_tick);
                    assert_eq!(actual, expected);
                }
            }
        }
        assert_eq!(
            history.advance(&source, camera, camera, true),
            reference.advance(&untouched, camera, camera, true)
        );
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(&history.instances),
            bytemuck::cast_slice::<_, u8>(&reference.instances)
        );
        assert_eq!(history.bones, reference.bones);
        assert_eq!(source, untouched);
    }
}

#[test]
fn transform_only_frames_keep_projected_offsets_and_validate_new_instances() {
    let mut cache = BoneResidency::default();
    let mut gpu = [Vec::new(), Vec::new()];
    let mut first = frame(&[(1, 2), (2, 3)]);
    Arc::make_mut(&mut first.manifest)[1].identity.layer = render_model::ACTOR_LAYER_CLOSING_MASK;
    let prepared = prepare(&mut cache, &first);
    apply_and_compare(&cache, &prepared, &first, &mut gpu);
    let mut source = frame(&[(2, 3), (1, 2)]);
    Arc::make_mut(&mut source.manifest)[0].identity.layer = render_model::ACTOR_LAYER_CLOSING_MASK;
    let moved = prepare(&mut cache, &source);
    apply_and_compare(&cache, &moved, &source, &mut gpu);
    source.frame_generation += 5;
    Arc::make_mut(&mut source.instances)[0].partial_tick = 0.875;
    let next = prepare(&mut cache, &source);
    assert!(Arc::ptr_eq(&next.manifest, &moved.manifest));
    assert_eq!(next.uploaded_bytes(), 0);
    assert_eq!(next.instances[0].previous_bone_base, 2);
    apply_and_compare(&cache, &next, &source, &mut gpu);
    // A new depth-only raster routes the closing layer even with the same receipt.
    source.rasters = Arc::from([render_api::render_state::RenderState {
        write_color: false,
        ..Default::default()
    }]);
    Arc::make_mut(&mut source.instances)[0].material = assets::EntityRenderMaterial::Default as u32;
    let edited = prepare(&mut cache, &source);
    assert_ne!(
        edited.instances[0].material & crate::actor::material::CLOSING_MASK,
        0
    );
    assert!(Arc::ptr_eq(&edited.manifest, &next.manifest));
    assert_eq!(edited.instances[0].previous_bone_base, 2);
    let mut broken = source.clone();
    Arc::make_mut(&mut broken.instances)[0].current_bone_base = 1;
    assert!(cache.prepare(&broken, &[]).is_none());
    assert_eq!(
        prepare(&mut cache, &source).uploaded_bytes(),
        10 * ACTOR_BONE_MATRIX_BYTES
    );
}

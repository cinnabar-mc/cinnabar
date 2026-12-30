use super::plan::{MixedFace, MixedStream};
use super::*;
use meshing::liquid::{TRANSPARENT_WATER_DRAW_FLAG, TRANSPARENT_WATER_RECORD_FLAG};

fn face(stream: MixedStream, index: u32, z: f32) -> MixedFace {
    MixedFace {
        stream,
        index,
        centroid: Vec3::new(0.5, 0.5, z),
        stable: [index, 0],
    }
}

#[test]
fn models_and_water_share_native_order_and_compress_contiguous_runs() {
    let faces = vec![
        face(MixedStream::Model, 0, 4.0),
        face(MixedStream::Model, 1, 3.0),
        face(MixedStream::Water, 10, 2.0),
        face(MixedStream::Model, 2, 1.0),
        face(MixedStream::Water, 11, 0.0),
    ];
    let segments = merge_faces(SubChunkKey::new(0, 0, 0, 0), Vec3::ZERO, faces, 4).unwrap();
    assert_eq!(
        segments,
        [
            MixedTerrainSegment {
                stream: MixedStream::Model,
                range: 0..2
            },
            MixedTerrainSegment {
                stream: MixedStream::Water,
                range: 10..11
            },
            MixedTerrainSegment {
                stream: MixedStream::Model,
                range: 2..3
            },
            MixedTerrainSegment {
                stream: MixedStream::Water,
                range: 11..12
            },
        ]
    );
}

#[test]
fn old_uploaded_subsequence_order_uses_actual_indices_not_current_rank() {
    let faces = vec![
        face(MixedStream::Model, 0, 1.0),
        face(MixedStream::Model, 1, 3.0),
        face(MixedStream::Water, 5, 2.0),
    ];
    let segments = merge_faces(SubChunkKey::new(0, 0, 0, 0), Vec3::ZERO, faces, 3).unwrap();
    assert_eq!(
        segments
            .iter()
            .map(|segment| (segment.stream, segment.range.clone()))
            .collect::<Vec<_>>(),
        [
            (MixedStream::Model, 1..2),
            (MixedStream::Water, 5..6),
            (MixedStream::Model, 0..1)
        ]
    );
}

#[test]
fn segment_guard_rejects_pathological_fragmentation_before_submission() {
    let faces = vec![
        face(MixedStream::Model, 0, 3.0),
        face(MixedStream::Water, 0, 2.0),
        face(MixedStream::Model, 1, 1.0),
    ];
    assert!(merge_faces(SubChunkKey::new(0, 0, 0, 0), Vec3::ZERO, faces, 2).is_none());
}

#[test]
fn ordinary_ice_water_overlap_never_hits_the_former_independent_segment_cap() {
    let side = chunk_origin(SubChunkKey::new(0, 1, 0, 0))[0] as u32;
    let count = 2 * side.pow(3);
    let camera = Vec3::new(0.1234567, 0.456789, 0.789123);
    // Half-block anchors survive centroid packing. The off-centre camera gives
    // them distinct distances; sub-packing-step spacing would collapse into ties.
    let mut centroids = (0..count)
        .map(|index| {
            Vec3::new(
                (index % (2 * side)) as f32 / 2.0,
                (index / (2 * side) % side) as f32 + 0.5,
                (index / (2 * side * side)) as f32 + 0.5,
            )
        })
        .collect::<Vec<_>>();
    centroids.sort_by(|left, right| {
        (*right - camera)
            .length_squared()
            .total_cmp(&(*left - camera).length_squared())
    });
    assert!(
        centroids.windows(2).all(|pair| {
            (pair[0] - camera).length_squared() > (pair[1] - camera).length_squared()
        })
    );
    let faces = centroids
        .into_iter()
        .enumerate()
        .map(|(index, centroid)| {
            let index = index as u32;
            let stream = if index.is_multiple_of(2) {
                MixedStream::Model
            } else {
                MixedStream::Water
            };
            MixedFace {
                stream,
                index: index / 2,
                centroid,
                stable: [index / 2, 0],
            }
        })
        .collect::<Vec<_>>();
    let expected = faces
        .iter()
        .map(|face| MixedTerrainSegment {
            stream: face.stream,
            range: face.index..face.index + 1,
        })
        .collect::<Vec<_>>();
    assert!(expected.len() > 4096, "exercise the former segment cap");
    let segments = merge_faces(
        SubChunkKey::new(0, 0, 0, 0),
        camera,
        faces,
        MAX_MIXED_TERRAIN_SEGMENTS_PER_FRAME,
    )
    .expect("all admitted references retain their interleaved order");
    assert_eq!(segments, expected);

    let (plan, mut state) = batch_fixture(segments);
    let mut mixed = frame(&state, &plan);
    let pipeline = CachedRenderPipelineId::new(1);
    let mut budget = TransparentUploadBudget::default();
    let slot = count as usize;
    mixed.prepare_batch(
        &mut state,
        slot,
        BufferId::new(),
        pipeline,
        &mut budget,
        |offset, refs| {
            assert_eq!(offset, transparent_ref_offset(1, slot, 0));
            assert_eq!(refs.len(), slot);
            for (i, pair) in refs.as_chunks::<2>().0.iter().enumerate() {
                assert_eq!(pair[0], [30 + i as u32, 28]);
                assert_eq!(
                    pair[1],
                    [
                        TRANSPARENT_WATER_DRAW_FLAG
                            | TRANSPARENT_WATER_RECORD_FLAG
                            | (100 + count / 2 - 1 - i as u32),
                        0,
                    ]
                );
            }
            true
        },
    );
    assert_eq!(mixed.frame[0].batch, Some((pipeline, count..2 * count)));
    assert_eq!(mixed.stats.draws_saved, expected.len() - 1);
}

/// Uses nonzero model addresses and a water order opposite to record order.
fn batch_fixture(
    segments: Vec<MixedTerrainSegment>,
) -> (Arc<CachedMixedPlan>, TransparentSortState) {
    let key = SubChunkKey::new(0, 0, 0, 0);
    let count = |stream| {
        segments
            .iter()
            .filter(|s| s.stream == stream)
            .map(|s| s.range.len() as u32)
            .sum::<u32>()
    };
    let water_count = count(MixedStream::Water);
    let model_count = count(MixedStream::Model);
    let water = TransparentAllocationIdentity::new(key, 1, 400..400 + water_count * 4, 24..32, 7);
    let asset_identity = ChunkTextureAssetIdentity::new(1, 1);
    let tint_identity = ChunkBiomeTintIdentity::new(2, 2);
    let view =
        ViewSortKey::try_new([0.0; 3], vec![water.clone()], asset_identity, tint_identity).unwrap();
    let mut state =
        TransparentSortState::with_upload_cap(DEFAULT_TRANSPARENT_UPLOAD_REFS_PER_FRAME);
    let generation = state.request(&view);
    let water_refs: Vec<_> = (100..100 + water_count)
        .rev()
        .map(|index| PackedTransparentDrawRef::new(index, 7))
        .collect();
    state
        .complete(TransparentSortResult::new(generation, view, water_refs.clone()).unwrap())
        .unwrap();
    assert!(state.acknowledge_upload());
    let plan = CachedMixedPlan {
        identity: MixedPlanIdentity {
            asset_identity,
            tint_identity,
            model: TransparentModelAllocationIdentity {
                entity: Entity::PLACEHOLDER,
                key,
                generation: 1,
                model_range: 40..44,
                draw_range: 60..60 + 2 * model_count,
            },
            model_revision: 1,
            water,
            class: TransparentFaceMetric::new(Vec3::ZERO).class(key),
        },
        water_refs: water_refs.into(),
        segments,
    };
    (Arc::new(plan), state)
}

/// Queues the cached section against this frame's committed water slot.
fn frame(state: &TransparentSortState, plan: &Arc<CachedMixedPlan>) -> MixedTerrainRuntime {
    let snapshot = state.committed().unwrap();
    let draw = MixedTerrainDraw {
        plan: Arc::clone(plan),
        view_entity: Entity::PLACEHOLDER,
        water_generation: snapshot.generation(),
        water_slot: snapshot.buffer_slot(),
        water_range: 0..plan.water_refs.len() as u32,
        batch: None,
    };
    MixedTerrainRuntime {
        frame: vec![draw],
        ..default()
    }
}

#[test]
fn mixed_upload_is_reused_only_until_staging_reclaims_the_slot() {
    let segments = merge_faces(
        SubChunkKey::new(0, 0, 0, 0),
        Vec3::ZERO,
        ice_and_water(Vec3::ZERO, 0),
        usize::MAX,
    )
    .unwrap();
    let (plan, mut state) = batch_fixture(segments);
    let buffer = BufferId::new();
    let pipeline = CachedRenderPipelineId::new(1);
    let mut budget = TransparentUploadBudget::default();
    let mut first = frame(&state, &plan);
    first.prepare_batch(&mut state, 128, buffer, pipeline, &mut budget, |_, refs| {
        let expected: Vec<_> = plan
            .segments
            .iter()
            .flat_map(|segment| {
                segment.range.clone().map(|i| match segment.stream {
                    MixedStream::Model => [30 + i, 28],
                    MixedStream::Water => [
                        TRANSPARENT_WATER_DRAW_FLAG | TRANSPARENT_WATER_RECORD_FLAG | (131 - i),
                        0,
                    ],
                })
            })
            .collect();
        assert_eq!(refs, expected);
        true
    });
    assert_eq!(first.frame[0].batch, Some((pipeline, 128..224)));
    let remaining = budget.remaining();
    let mut same = frame(&state, &plan);
    same.prepare_batch(&mut state, 128, buffer, pipeline, &mut budget, |_, _| {
        panic!("unchanged upload")
    });
    assert_eq!(same.frame[0].batch, first.frame[0].batch);
    assert_eq!(budget.remaining(), remaining);

    let mut grown = frame(&state, &plan);
    grown.prepare_batch(
        &mut state,
        256,
        BufferId::new(),
        pipeline,
        &mut budget,
        |_, _| true,
    );
    assert_eq!(grown.frame[0].batch, Some((pipeline, 256..352)));
    assert_eq!(remaining - budget.remaining(), 96);

    let mut key = state.committed().unwrap().key.clone();
    key.order_camera =
        TransparentFaceMetric::new(Vec3::X * 32.0).order_camera([plan.identity.water.key]);
    let generation = state.request(&key);
    state.upload_cap = 1;
    let mut refs = plan.water_refs.to_vec();
    refs.reverse();
    state
        .complete(TransparentSortResult::new(generation, key, refs).unwrap())
        .unwrap();
    assert!(!state.acknowledge_upload());
    assert!(state.mixed_upload.is_none());
    let mut staged = frame(&state, &plan);
    staged.prepare_batch(&mut state, 128, buffer, pipeline, &mut budget, |_, _| {
        panic!("overwrote staged order")
    });
    assert!(staged.frame[0].batch.is_none());
    state.upload_cap = plan.water_refs.len();
    assert!(state.acknowledge_upload());
    let changed = Arc::new(CachedMixedPlan {
        identity: plan.identity.clone(),
        water_refs: state.committed().unwrap().refs().into(),
        segments: plan.segments.clone(),
    });
    let mut flipped = frame(&state, &changed);
    flipped.prepare_batch(
        &mut state,
        128,
        buffer,
        pipeline,
        &mut budget,
        |offset, _| {
            assert_eq!(offset, 0);
            true
        },
    );
    assert_eq!(flipped.frame[0].batch, Some((pipeline, 0..96)));
}

#[test]
fn unavailable_mixed_batches_keep_every_original_segment() {
    let segments = merge_faces(
        SubChunkKey::new(0, 0, 0, 0),
        Vec3::ZERO,
        ice_and_water(Vec3::ZERO, 0),
        usize::MAX,
    )
    .unwrap();
    let (plan, mut state) = batch_fixture(segments.clone());
    for (capacity, remaining_refs, attempted) in [(95, 96, false), (96, 95, false), (96, 96, true)]
    {
        let mut mixed = frame(&state, &plan);
        let mut budget = TransparentUploadBudget { remaining_refs };
        let mut uploaded = false;
        mixed.prepare_batch(
            &mut state,
            capacity,
            BufferId::new(),
            CachedRenderPipelineId::new(1),
            &mut budget,
            |_, _| {
                uploaded = true;
                false
            },
        );
        assert_eq!(uploaded, attempted);
        assert!(mixed.frame[0].batch.is_none());
        assert_eq!(mixed.frame[0].plan.segments, segments);
        assert_eq!(mixed.stats.draws_saved, 0);
    }
}

#[test]
fn faces_in_the_same_packed_centroid_use_stable_stream_order() {
    // Water is farther away before packing, but both anchors pack identically.
    let faces = vec![
        face(MixedStream::Water, 4, 1.002),
        face(MixedStream::Model, 7, 1.001),
    ];
    let segments = merge_faces(SubChunkKey::new(0, 0, 0, 0), Vec3::ZERO, faces, 2).unwrap();
    assert_eq!(
        segments,
        [
            MixedTerrainSegment {
                stream: MixedStream::Model,
                range: 7..8,
            },
            MixedTerrainSegment {
                stream: MixedStream::Water,
                range: 4..5,
            },
        ]
    );
}

fn ice_and_water(origin: Vec3, water_offset: u32) -> Vec<MixedFace> {
    let (mut water, mut model) = (water_offset, 0);
    (0..96_u32)
        .map(|index| {
            let local = Vec3::new(
                (index % 8) as f32 + 0.5,
                (index / 8) as f32 * 0.5 + 0.25,
                ((index * 5) % 16) as f32,
            );
            let (stream, index) = if index % 3 == 0 {
                water += 1;
                (MixedStream::Water, water - 1)
            } else {
                model += 1;
                (MixedStream::Model, model - 1)
            };
            MixedFace {
                stream,
                index,
                centroid: origin + local,
                stable: [index, 0],
            }
        })
        .collect()
}

/// A far ice/water plan is reused across camera motion, so it must not depend on it.
#[test]
fn far_mixed_order_is_identical_for_every_camera_in_its_class() {
    let key = SubChunkKey::new(0, 2, 0, -3);
    let origin = Vec3::from_array(chunk_origin(key).map(|value| value as f32));
    let cameras = [
        Vec3::new(1.0, 2.0, 3.0),
        Vec3::new(12.5, 9.0, 0.5),
        Vec3::new(0.1, 15.9, 15.9),
    ];
    let class = TransparentFaceMetric::new(cameras[0]).class(key);
    let expected = merge_faces(key, cameras[0], ice_and_water(origin, 0), usize::MAX).unwrap();
    assert!(expected.len() > 2, "the scene interleaves both streams");
    for camera in cameras {
        assert_eq!(TransparentFaceMetric::new(camera).class(key), class);
        assert_eq!(
            merge_faces(key, camera, ice_and_water(origin, 0), usize::MAX).unwrap(),
            expected
        );
    }
}

/// Group-relative water ranges draw exactly what snapshot-absolute ranges drew.
#[test]
fn group_relative_water_segments_match_absolute_ones() {
    let key = SubChunkKey::new(0, 0, 0, 0);
    let origin = Vec3::ZERO;
    let camera = Vec3::new(4.3, 7.1, 9.8);
    let relative = merge_faces(key, camera, ice_and_water(origin, 0), usize::MAX).unwrap();
    let absolute = merge_faces(key, camera, ice_and_water(origin, 100), usize::MAX).unwrap();
    assert_eq!(relative.len(), absolute.len());
    for (relative, absolute) in relative.iter().zip(&absolute) {
        let shift = if relative.stream == MixedStream::Water {
            100
        } else {
            0
        };
        assert_eq!(relative.stream, absolute.stream);
        assert_eq!(
            relative.range.start + shift..relative.range.end + shift,
            absolute.range
        );
    }
}

/// Precomputed distances must order faces exactly as comparing each pair's distances would,
/// including equal-distance ties broken by stream and then stable identity.
#[test]
fn sorting_with_cached_distances_matches_pairwise_distance_order() {
    use crate::chunk::transparent::face_metric::TransparentFaceMetric;

    let key = SubChunkKey::new(0, 0, 0, 0);
    let mut faces = ice_and_water(Vec3::ZERO, 0);
    faces.extend(ice_and_water(Vec3::ZERO, 200));
    for camera in [Vec3::new(3.2, 1.7, 9.4), Vec3::new(40.0, 70.0, -12.0)] {
        let metric = TransparentFaceMetric::new(camera).for_chunk(key);
        let mut expected = faces.clone();
        expected.sort_by(|left, right| {
            metric
                .distance(right.centroid)
                .total_cmp(&metric.distance(left.centroid))
                .then_with(|| left.stream.cmp(&right.stream))
                .then_with(|| left.stable.cmp(&right.stable))
        });
        let mut sorted = faces.clone();
        super::plan::sort_faces(key, camera, &mut sorted);
        assert_eq!(sorted, expected);
    }
}

/// A changed middle order fits its own budget even when the whole mixed batch would not.
#[test]
fn one_resort_only_uploads_its_own_mixed_faces() {
    let segments = merge_faces(
        SubChunkKey::new(0, 0, 0, 0),
        Vec3::ZERO,
        ice_and_water(Vec3::ZERO, 0),
        usize::MAX,
    )
    .unwrap();
    let (plan, mut state) = batch_fixture(segments);
    let mut replacement = CachedMixedPlan {
        identity: plan.identity.clone(),
        water_refs: plan.water_refs.clone(),
        segments: plan.segments.clone(),
    };
    replacement.water_refs.reverse();
    let changed = Arc::new(replacement);
    let pipeline = CachedRenderPipelineId::new(1);
    let buffer = BufferId::new();
    let width: usize = plan.segments.iter().map(|s| s.range.len()).sum();
    let sections = DEFAULT_TRANSPARENT_UPLOAD_REFS_PER_FRAME / width;
    let slot = width * sections;
    let middle = sections / 2;
    let make_frame = |state: &TransparentSortState, centre: &Arc<CachedMixedPlan>| {
        let mut mixed = MixedTerrainRuntime::default();
        for i in 0..sections {
            let current = if i == middle { centre } else { &plan };
            mixed.frame.append(&mut frame(state, current).frame);
        }
        mixed
    };
    let mut budget = TransparentUploadBudget::default();
    let mut before = make_frame(&state, &plan);
    let mut gpu = Vec::new();
    before.prepare_batch(
        &mut state,
        slot,
        buffer,
        pipeline,
        &mut budget,
        |offset, refs| {
            assert_eq!(offset, transparent_ref_offset(1, slot, 0));
            assert_eq!(refs.len(), slot);
            gpu.extend_from_slice(refs);
            true
        },
    );
    assert_eq!(gpu.len(), slot);
    let mut after = make_frame(&state, &changed);
    budget.remaining_refs = width;
    after.prepare_batch(
        &mut state,
        slot,
        buffer,
        pipeline,
        &mut budget,
        |offset, refs| {
            assert_eq!(offset, transparent_ref_offset(1, slot, middle * width));
            assert_eq!(refs.len(), width);
            gpu[middle * width..(middle + 1) * width].copy_from_slice(refs);
            true
        },
    );
    assert_eq!(budget.remaining(), 0);
    assert!(after.frame.iter().all(|draw| draw.batch.is_some()));
    let mut warm = make_frame(&state, &changed);
    let (_, calls) = test_alloc::count(|| {
        warm.prepare_batch(&mut state, slot, buffer, pipeline, &mut budget, |_, _| {
            panic!("unchanged section uploaded")
        });
        warm.finish_frame();
    });
    assert_eq!(calls, 0);
    assert!(warm.frame.iter().all(|draw| draw.batch.is_some()));
    let mut full = make_frame(&state, &changed);
    let mut fresh = TransparentUploadBudget::default();
    full.prepare_batch(
        &mut state,
        slot,
        BufferId::new(),
        pipeline,
        &mut fresh,
        |_, refs| {
            assert_eq!(refs, gpu);
            true
        },
    );
    assert_eq!(
        fresh.remaining(),
        DEFAULT_TRANSPARENT_UPLOAD_REFS_PER_FRAME - slot
    );
}

/// A length change moves the suffix, and a failed partial write leaves no reusable upload.
#[test]
fn shifted_mixed_ranges_and_partial_failures_require_fresh_uploads() {
    let segments = |count: u32| {
        (0..count)
            .map(|i| MixedTerrainSegment {
                stream: if i.is_multiple_of(2) {
                    MixedStream::Model
                } else {
                    MixedStream::Water
                },
                range: i / 2..i / 2 + 1,
            })
            .collect()
    };
    let (plan, mut state) = batch_fixture(segments(4));
    let (longer, _) = batch_fixture(segments(6));
    let buffer = BufferId::new();
    let pipeline = CachedRenderPipelineId::new(1);
    let mut budget = TransparentUploadBudget::default();
    for (middle, len, start, success) in [
        (&plan, 12, 0, true),
        (&longer, 10, 4, false),
        (&plan, 12, 0, true),
    ] {
        let mut mixed = frame(&state, &plan);
        mixed.frame.append(&mut frame(&state, middle).frame);
        mixed.frame.append(&mut frame(&state, &plan).frame);
        let before = budget.remaining();
        mixed.prepare_batch(
            &mut state,
            64,
            buffer,
            pipeline,
            &mut budget,
            |offset, refs| {
                assert_eq!(offset, transparent_ref_offset(1, 64, start));
                assert_eq!(refs.len(), len);
                success
            },
        );
        assert_eq!(before - budget.remaining(), len);
        assert_eq!(state.mixed_upload.is_some(), success);
        assert!(
            mixed
                .frame
                .iter()
                .all(|draw| draw.batch.is_some() == success)
        );
    }
}

/// A skipped key never shifts another draw onto its plan, even if slot generations repeat.
#[test]
fn previous_plans_match_by_key_and_immutable_source() {
    let make_plan = |x| {
        let (mut plan, state) = batch_fixture(vec![
            MixedTerrainSegment {
                stream: MixedStream::Water,
                range: 0..1,
            },
            MixedTerrainSegment {
                stream: MixedStream::Model,
                range: 0..1,
            },
        ]);
        let identity = &mut Arc::get_mut(&mut plan).unwrap().identity;
        identity.model.key.x = x;
        identity.water.key.x = x;
        (plan, state)
    };
    let (first, state) = make_plan(1);
    let (last, replacement) = make_plan(3);
    let mut mixed = frame(&state, &first);
    mixed.frame.append(&mut frame(&state, &last).frame);
    mixed.water = Some(WaterSource::new(state.committed().unwrap()));
    mixed.finish_frame();
    mixed.begin_frame();
    let previous = &mut mixed.previous;
    let source = previous.water.as_ref().unwrap();
    assert!(source.matches(state.committed().unwrap()));
    assert!(!source.matches(replacement.committed().unwrap()));
    for x in [0, 2, 3, 5] {
        let found = previous.find(SubChunkKey::new(0, x, 0, 0));
        if x == 3 {
            assert!(Arc::ptr_eq(&found.unwrap().plan, &last));
        } else {
            assert!(found.is_none());
        }
    }
    mixed.finish_frame();
    assert_eq!(Arc::strong_count(&last), 1);
}

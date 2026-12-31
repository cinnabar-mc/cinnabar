use super::*;

/// A distant camera-driven bone follows the latest view once per display slot.
#[test]
fn camera_pose_holds_stationary_and_moving_views_until_refresh() {
    let (mut store, actors) = moving_fixture_with("query.frame_alpha", |compiled| {
        camera_symbol_before_tint(compiled);
        compiled.molang_ops[9] = MolangOp::LoadQuery(1);
    });
    store.advance_tick(&actors, None, None, true, false, |_| {
        ActorTickContext::default()
    });
    let snapshots = Snapshots(&actors, 1);
    let draw = |index, z| {
        let mut frame = ActorRenderFrame::new(&store, &snapshots, [0.0, z], [0.0, 0.0, z], 0.5);
        frame.set_animation_lod(AnimationLod {
            refresh: render_model::FrameRate::from_hz(120),
            ..AnimationLod::at_fps(index, 1, 1_500)
        });
        frame.sample_remote_players(&[1]);
        assert_eq!(frame.animation_work().high, 1);
        if index > 1 && index < 5 {
            assert_eq!(frame.animation_work().held, 1);
            assert_eq!(frame.remaining_ops(), MAX_MOLANG_OPS_PER_RENDER_FRAME);
        }
        frame.layers_with_skin(1).unwrap()
    };
    let first = draw(1, 60.0);
    for (index, z) in [(2, 60.0), (3, 61.0), (4, 62.0)] {
        assert!(std::ptr::eq(&*first, &*draw(index, z)));
    }
    let next = draw(5, 63.0);
    assert_ne!(first.render[0].pose, next.render[0].pose);
    let exact =
        cache::uncached(|| remote_layer(&store, &actors, ([0.0, 63.0], [0.0, 0.0, 63.0]), 0.5));
    assert_eq!(next.render[0], exact);
}

/// Across combat slots, moving the camera alone changes only a layer that samples it.
#[test]
fn targeted_swing_reuses_exact_inputs_but_tracks_motion_and_camera_queries() {
    for (query, camera_dependent) in [
        ("query.frame_alpha", false),
        ("query.distance_from_camera", true),
    ] {
        let (mut store, mut actors) = moving_fixture_tinted_by(query);
        store.start_swing(1, ACTOR_SWING_TICKS, ACTOR_SWING_TICKS);
        for _ in 0..3 {
            walk(&mut store, &mut actors, 0.1);
        }
        let actors = Snapshots(&actors, 1);
        let draw = |index, z, alpha| {
            let mut frame = ActorRenderFrame::new(&store, &actors, [0.0; 2], [0.0, 0.0, z], alpha);
            frame.set_animation_lod(AnimationLod::at_fps(index, 1, 1_000));
            frame.reserve_layers(1);
            let request = frame.pace_remote(1);
            let (_, allocations) = test_alloc::count(|| frame.sample_paced(&[request]));
            assert_eq!(frame.animation_work().held, usize::from(index == 3));
            (frame.layers_with_skin(1).unwrap(), allocations)
        };
        let (first, _) = draw(1, -4.0, 0.25);
        pose::work::take();
        evaluation::take_query_work();
        let (moved, allocations) = draw(2, -5.0, 0.25);
        if camera_dependent {
            assert_ne!(first.render[0].color, moved.render[0].color);
        } else {
            assert!(std::ptr::eq(&*first, &*moved));
            assert_eq!(allocations, 0);
            assert_eq!(pose::work::take(), (0, 0));
            assert_eq!(evaluation::take_query_work(), 0);
        }
        if camera_dependent {
            let (held, _) = draw(3, -6.0, 0.25);
            assert!(std::ptr::eq(&*held, &*moved));
            let (turned, _) = draw(6, -6.0, 0.25);
            assert_ne!(turned.render[0].color, moved.render[0].color);
        }
        let (later, _) = draw(10, -5.0, 0.27);
        assert_ne!(later.render[0].pose, moved.render[0].pose);
        for (alpha, sampled) in [(0.25, moved), (0.27, later)] {
            let (exact, _) = cache::uncached(|| draw(10, -5.0, alpha));
            assert_eq!(sampled.render, exact.render);
            assert_eq!(sampled.visibility, exact.visibility);
            assert_eq!(sampled.held_item_scale, exact.held_item_scale);
        }
        assert_eq!(store.frame_fallbacks(), 0);
    }
}

/// A distant live layer wakes on a snapshot edit even if the actor's flags are unchanged.
#[test]
fn live_worn_setup_wakes_on_source_and_holds_the_new_sample() {
    use crate::test_support::{scalar, setup_program};
    use assets::MolangOp::{LoadQuery, Push, StoreVariable};
    use assets::MolangSymbolKind::{Query, Variable};
    let (mut store, actors) = moving_fixture();
    let program = setup_program(
        &[
            (Query, "query.frame_alpha"),
            (Variable, "variable.attack_time"),
        ],
        &[LoadQuery(0), StoreVariable(1), Push(scalar(0.0))],
    );
    let mut pack =
        RuntimeEntityAssets::from_compiled(crate::test_support::compiled_fixture()).unwrap();
    pack.bind_parent_setup("minecraft:elytra", 0, Some(program));
    store.set_pack(Some((Arc::new(pack), vec![])));
    store.insert(1, 0, &actors[&1]);
    let mut items = SlotItems::default();
    items.armor[1] = Some("minecraft:elytra".into());
    store.advance_tick(&actors, None, None, true, false, |_| ActorTickContext {
        slot_items: Some(Arc::new(items.clone())),
        ..Default::default()
    });
    for (index, stamp, expected) in [(1, 1, 0.1), (2, 1, 0.1), (3, 2, 0.3), (4, 2, 0.3)] {
        let snapshots = Snapshots(&actors, stamp);
        let alpha = index as f32 / 10.0;
        let mut frame =
            ActorRenderFrame::new(&store, &snapshots, [0.0; 2], [0.0, 0.0, 90.0], alpha);
        frame.set_animation_lod(AnimationLod::at_fps(index, 1, 1_000));
        frame.sample_remote_players(&[1]);
        assert_eq!(frame.animation_work().low_frequency, 1);
        assert_eq!(frame.animation_work().held, usize::from(alpha != expected));
        assert_eq!(
            frame.layers_with_skin(1).unwrap().render[0].color[0],
            expected
        );
    }
}

/// A shared endpoint avoids a second composition and a second conversion.
/// Signed zero still distinguishes authored channels.
#[test]
fn identical_channels_share_one_composition_across_endpoints() {
    let mut cache = composition::Compositions::default();
    let mut local = [pose::LocalDelta::default()];
    let previous = cache.compose(None, true, 1, &local, |_| Some(())).unwrap();
    let (current, allocations) = test_alloc::count(|| {
        cache
            .compose(None, false, 1, &local, |_| {
                panic!("recomposed identical pose")
            })
            .unwrap()
    });
    assert!(Arc::ptr_eq(&previous, &current));
    assert_eq!(allocations, 0);
    local[0].rotation[0] = -0.0;
    let changed = cache
        .compose(None, false, 1, &local, |output| {
            output[0].rotation[0] = -0.0;
            Some(())
        })
        .unwrap();
    assert_eq!(changed[0].rotation[0].to_bits(), (-0.0_f32).to_bits());
    assert_eq!(previous[0].rotation[0].to_bits(), 0);
}

#[test]
fn motion_blend_keeps_sampled_axes_and_restores_the_unmasked_tail_in_place() {
    let rest = pose::LocalDelta::default();
    let moving = pose::LocalDelta {
        rotation: [10.0; 3],
        translation: [20.0; 3],
        scale: [3.0; 3],
        rotation_relative_to_entity: true,
        ..rest
    };
    let history = MotionPoses {
        previous: vec![rest; 2],
        current: vec![rest; 2],
        mask: vec![[motion_sampling::ROTATION, 0, 0]],
        previous_mask: vec![[0, motion_sampling::TRANSLATION, 0]],
    };
    let mut previous = pose::PoseBuffer::lease(2);
    previous.fill(moving);
    let address = previous.as_ptr();
    let mut current = [moving; 2];
    let mask = [[
        0,
        0,
        motion_sampling::SCALE | motion_sampling::ROTATION_FRAME,
    ]];
    let (previous, allocations) =
        test_alloc::count(|| history.sample(&mut current, previous, Some(&mask)));
    assert_eq!(allocations, 0);
    assert_eq!(address, previous.as_ptr());
    let expected = pose::LocalDelta {
        rotation: [10.0, 0.0, 0.0],
        translation: [0.0, 20.0, 0.0],
        scale: [1.0, 1.0, 3.0],
        ..moving
    };
    assert_eq!(&*previous, &[expected, rest]);
    assert_eq!(current, [expected, moving]);
}

/// A stride-driven clip clock replays both selections while its sole keyframe
/// stays constant. After warmup, even changing frame tints need no allocation.
#[test]
fn changing_clip_clocks_reuse_both_endpoint_buffers() {
    let (mut store, mut actors) = moving_fixture_with("query.frame_alpha", |compiled| {
        compiled.animation_clips[0].anim_time_update = Some(1);
        compiled.animation_keyframes[0].expressions = [None; 3];
    });
    actors.get_mut(&1).unwrap().on_ground = Some(true);
    for _ in 0..8 {
        walk(&mut store, &mut actors, 0.15);
    }
    let mut storage = Vec::new();
    for index in 1..=12 {
        let alpha = index as f32 / 16.0;
        pose::work::take();
        let (layers, allocations) = test_alloc::count(|| {
            ActorRenderFrame::new(&store, &actors, [0.0; 2], [0.0; 3], alpha)
                .into_layers_reusing(1, true, false, &mut storage)
                .unwrap()
        });
        assert_eq!(layers.render[0].color, [alpha; 4]);
        if index > 4 {
            assert_eq!(pose::work::take(), (2, 0));
            assert_eq!(allocations, 0, "frame {index}");
        }
        storage = layers.render.into_owned();
    }
    assert_eq!(store.frame_fallbacks(), 0);
}

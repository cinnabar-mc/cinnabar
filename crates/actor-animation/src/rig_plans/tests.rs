use std::sync::atomic::Ordering;

use assets::*;

use super::*;

/// Builds two candidates for the same mesh whose animation bindings differ.
fn candidates() -> Arc<RuntimeEntityAssets> {
    let mut compiled = crate::test_support::counting_random_compiled("minecraft:test");
    let mut ops = compiled.molang_ops.into_vec();
    let mut expressions = compiled.molang_expressions.into_vec();
    let condition = expressions.len() as u32;
    expressions.push(CompiledMolangExpression {
        first_op: ops.len() as u32,
        op_count: 2,
        max_stack: 1,
    });
    ops.extend([MolangOp::LoadVariable(7), MolangOp::Truthy]);
    compiled.molang_ops = ops.into();
    compiled.molang_expressions = expressions.into();
    compiled.rig_geometries = vec![
        compiled.rig_geometries[0],
        EntityRigGeometryBinding {
            condition: Some(condition),
            first_animation: compiled.rig_animations.len() as u32,
            animation_count: 0,
            ..compiled.rig_geometries[0]
        },
    ]
    .into();
    compiled.rig_bindings[0].geometry_count = 2;
    Arc::new(RuntimeEntityAssets::from_compiled(compiled.with_unresolved_admissions()).unwrap())
}

/// Adds one real authored controller so mutable clocks can differ under identical topology.
fn controller_catalog() -> Arc<RuntimeEntityAssets> {
    Arc::new(RuntimeEntityAssets::from_compiled(controller_compiled()).unwrap())
}

/// The item attachable with a one-state controller that plays its only clip.
pub(crate) fn controller_compiled() -> CompiledEntityAssets {
    with_controller(crate::test_support::compiled_fixture())
}

/// Adds a one-state controller that plays the fixture's only clip.
pub(crate) fn with_controller(mut compiled: CompiledEntityAssets) -> CompiledEntityAssets {
    // Symbols are ordered by kind, and controllers follow animations.
    let controller = compiled.animation_clips[0].symbol + 1;
    let mut sources = compiled.sources.into_vec();
    sources.insert(
        0,
        EntityAssetSource {
            path: "animation_controllers/test.json".into(),
            source_bytes: 1,
            source_sha256: [1; 32],
        },
    );
    compiled.sources = sources.into();
    let mut symbols = compiled.symbols.into_vec();
    for symbol in &mut symbols {
        symbol.source_index += 1;
    }
    symbols.insert(
        controller as usize,
        EntityAssetSymbol {
            mount_equipment: assets::entity::mount::MountEquipment::Unresolved,
            kind: EntityAssetKind::AnimationController,
            identifier: "controller.animation.test".into(),
            source_index: 0,
            dependencies: Box::new([]),
        },
    );
    compiled.symbols = symbols.into();
    compiled.geometries[0].source_index += 1;
    compiled.animation_clips[0].source += 1;
    let entity = &mut compiled.rig_bindings[0].entity_symbol;
    *entity += u32::from(*entity >= controller);
    *compiled.rig_bindings[0].render_controller.as_mut().unwrap() += 1;
    for candidate in &mut compiled.render.candidates {
        candidate.source += 1;
    }
    compiled.controllers = vec![EntityAnimationController {
        symbol: controller,
        first_state: 0,
        state_count: 1,
        initial_state: 0,
    }]
    .into();
    compiled.controller_states = vec![EntityControllerState {
        name: 0,
        first_animation: 0,
        animation_count: 1,
        ..Default::default()
    }]
    .into();
    compiled.controller_animations = vec![EntityControllerAnimation {
        target: EntityControllerAnimationTarget::Clip(0),
        weight: None,
        alias: None,
    }]
    .into();
    compiled.rig_controllers = vec![EntityRigControllerBinding {
        name: 0,
        controller: 0,
        weight: None,
        order: 0,
    }]
    .into();
    compiled.rig_geometries[0].controller_count = 1;
    compiled
}

#[test]
fn repeated_inserts_build_once_and_keep_actor_variables_roots_and_poses_private() {
    for count in [1, 50, 100] {
        let assets = crate::test_support::counting_random_assets();
        let mut store = ActorAnimationStore::with_assets(Arc::clone(&assets));
        for id in 1..=count {
            store.insert(
                1,
                0,
                &TestActor {
                    runtime_id: id,
                    ..Default::default()
                },
            );
        }
        assert_eq!(store.rigs.len(), count as usize);
        assert_eq!(store.layout.plans.rig_builds.load(Ordering::Relaxed), 1);
        let template = store.layout.rig_plan(&assets, 0, 0).unwrap();
        let lifetime = store.runtime_to_lifetime[&1];
        let slot = store.layout.named_slot(&assets, "variable.counter");
        let first = store.rigs.get_mut(&lifetime).unwrap();
        first.variables.set(slot, 99.0);
        first.current[0].translation_scale[0] = 99.0;
        crate::attachable::bind_bones(
            &mut first.bones,
            &first.bone_names,
            0,
            &crate::attachable::binding::BoundBones::slot_only(Default::default()),
            crate::attachment::OwnerSkeleton::body(&[], &[], &["rightitem".into()]),
        );
        store.insert(
            1,
            0,
            &TestActor {
                runtime_id: count + 1,
                ..Default::default()
            },
        );
        let fresh = store.rigs.values().last().unwrap();
        assert_eq!(fresh.current.as_slice(), template.rest.as_ref());
        assert_ne!(fresh.variables.get(slot), Some(99.0));
        assert!(matches!(
            fresh.bones[0].attachable_root,
            AttachableRootFrame::Actor
        ));
        assert!(matches!(
            template.bones[0].attachable_root,
            AttachableRootFrame::Actor
        ));
        assert_eq!(store.layout.plans.rig_builds.load(Ordering::Relaxed), 1);
        let mut uncached = VariableLayout::new(&assets);
        uncached.plans = RigPlans::default();
        let reference = resolve_binding(&assets, &uncached, &TestActor::default(), 0, 0).unwrap();
        assert_eq!(reference.current, fresh.current);
        assert_eq!(reference.bone_names, fresh.bone_names);
        assert_eq!(
            reference.presentation_expressions,
            fresh.presentation_expressions
        );
    }
}

#[test]
fn selected_candidate_and_preview_restore_do_not_mutate_shared_templates() {
    let assets = candidates();
    let layout = VariableLayout::new(&assets);
    let actor = TestActor::default();
    let mut state = resolve_binding(&assets, &layout, &actor, 0, 0).unwrap();
    let original = layout.rig_plan(&assets, 0, 0).unwrap();
    let selected = layout.rig_plan(&assets, 0, 1).unwrap();
    assert!(
        !Arc::ptr_eq(&original, &selected),
        "candidate topology matters even for the same mesh"
    );
    state
        .variables
        .set(layout.named_slot(&assets, "variable.counter"), 1.0);
    state.history.push_back(ActorTickInput::default());
    let mut world_left = MAX_MOLANG_OPS_PER_ACTOR_TICK;
    let mut budget = EvalBudget {
        actor_left: MAX_MOLANG_OPS_PER_ACTOR_TICK,
        world_left: &mut world_left,
        work_left: MAX_RUNTIME_POSE_WORK_PER_ACTOR_TICK,
        used: 0,
        stack: OperandStack::lease(),
        static_draw: None,
    };
    let checkpoint = geometry::reselect_geometry_preview(
        &assets,
        &layout,
        &mut state,
        &actor,
        &ActorTickContext::default(),
        &mut budget,
    )
    .expect("changed candidate has a checkpoint");
    assert_eq!(state.geometry_binding, 1);
    let rest_pivots = |state: &ActorRigState| Arc::clone(&state.layer_models.rest_pivots);
    assert!(Arc::ptr_eq(&rest_pivots(&state), &selected.rest_pivots));
    assert_eq!(
        budget.used, 2,
        "condition evaluation still runs on a cache hit"
    );
    crate::attachable::bind_bones(
        &mut state.bones,
        &state.bone_names,
        0,
        &crate::attachable::binding::BoundBones::slot_only(Default::default()),
        crate::attachment::OwnerSkeleton::body(&[], &[], &["rightitem".into()]),
    );
    assert!(matches!(
        state.bones[0].attachable_root,
        AttachableRootFrame::MatchingOwnerName
    ));
    checkpoint.restore(&mut state);
    assert_eq!(state.geometry_binding, 0);
    assert_eq!(state.current.as_slice(), original.rest.as_ref());
    assert!(Arc::ptr_eq(&rest_pivots(&state), &original.rest_pivots));
    assert!(matches!(
        state.bones[0].attachable_root,
        AttachableRootFrame::Actor
    ));
    assert!(matches!(
        selected.bones[0].attachable_root,
        AttachableRootFrame::Actor
    ));
    assert_eq!(layout.plans.rig_builds.load(Ordering::Relaxed), 2);
}

#[test]
fn motion_keys_include_all_controller_and_remembered_clip_ids_but_not_runtime_state() {
    let assets = controller_catalog();
    let layout = VariableLayout::new(&assets);
    let rig = layout.rig_plan(&assets, 0, 0).unwrap();
    let first = layout.motion_plan(&assets, 0, 0, &rig.controllers, &[]);
    let mut runtime = rig.controllers.to_vec();
    runtime[0].active = true;
    runtime[0].entered_tick = 99;
    runtime[0].blend_from = Some((0, 10, 0.5));
    let again = layout.motion_plan(&assets, 0, 0, &runtime, &[]);
    assert!(Arc::ptr_eq(&first, &again));
    let extra = layout.motion_plan(&assets, 0, 0, &runtime, &[0]);
    assert!(!Arc::ptr_eq(&first, &extra));
    assert_eq!(
        extra,
        MotionSampling::new(&assets, &layout, 0, 0, &runtime, &[0])
    );
    let duplicate = layout.motion_plan(&assets, 0, 0, &runtime, &[0, 0]);
    assert!(!Arc::ptr_eq(&extra, &duplicate));
    let no_controller = layout.motion_plan(&assets, 0, 0, &[], &[0]);
    assert!(!Arc::ptr_eq(&extra, &no_controller));
    assert_eq!(layout.plans.motion_builds.load(Ordering::Relaxed), 4);
    assert_eq!(runtime[0].entered_tick, 99);
    assert!(!rig.controllers[0].active);
    assert_eq!(rig.controllers[0].entered_tick, 0);
}

#[test]
fn exact_catalog_layout_and_replacement_guards_reject_stale_reuse() {
    let mut assets = crate::test_support::counting_random_assets();
    let layout = VariableLayout::new(&assets);
    let original = layout.rig_plan(&assets, 0, 0).unwrap();
    let foreign = Arc::new(assets.as_ref().clone());
    let first = layout.rig_plan(&foreign, 0, 0).unwrap();
    let second = layout.rig_plan(&foreign, 0, 0).unwrap();
    assert!(!Arc::ptr_eq(&first, &second));
    assert_eq!(first.rest, original.rest);
    let other_layout = VariableLayout::new(&assets);
    assert!(!Arc::ptr_eq(
        &original,
        &other_layout.rig_plan(&assets, 0, 0).unwrap()
    ));
    let _ = Arc::make_mut(&mut assets);
    assert!(
        !layout.plans.matches(&assets),
        "Weak ownership detects detached catalog identity"
    );
    let detached = layout.rig_plan(&assets, 0, 0).unwrap();
    assert!(!Arc::ptr_eq(&original, &detached));
    let mut store = ActorAnimationStore::with_assets(Arc::clone(&assets));
    store.insert(1, 0, &TestActor::default());
    let mut replacement = crate::test_support::counting_random_compiled("minecraft:test");
    replacement.geometries[0].bones[0].pivot = Some([crate::test_support::scalar(12.0); 3]);
    let pack = Arc::new(
        RuntimeEntityAssets::from_compiled(replacement.with_unresolved_admissions()).unwrap(),
    );
    store.set_pack(Some((Arc::clone(&pack), vec![0])));
    store.insert(1, 0, &TestActor::default());
    assert!(store.rigs.values().next().unwrap().pack);
    assert_eq!(
        store.rigs.values().next().unwrap().bones[0].pivot,
        geometry::resolve_bones(&pack, 0).unwrap().0[0].pivot
    );
    store.clear();
    assert!(store.layout.plans.cache.lock().unwrap().entries.is_empty());
    assert!(
        store
            .pack
            .as_ref()
            .unwrap()
            .layout
            .plans
            .cache
            .lock()
            .unwrap()
            .entries
            .is_empty()
    );
}

#[test]
fn aggregate_slot_and_payload_limits_cover_keys_and_use_lossless_fallback() {
    let assets = crate::test_support::counting_random_assets();
    let layout = VariableLayout::new(&assets);
    let _ = layout.rig_plan(&assets, 0, 0).unwrap();
    let first = layout.motion_plan(&assets, 0, 0, &[], &[]);
    assert_eq!(layout.plans.cache.lock().unwrap().entries.len(), 2);
    for count in 1..MAX_ENTRIES + 2 {
        let _ = layout.motion_plan(&assets, 0, 0, &[], &vec![0; count]);
        let cache = layout.plans.cache.lock().unwrap();
        assert!(cache.entries.len() <= MAX_ENTRIES);
        assert!(cache.bytes <= MAX_BYTES);
    }
    assert_eq!(
        Arc::strong_count(&first),
        1,
        "eviction releases cache ownership"
    );
    layout.plans.clear();
    let value_bytes = arc_bytes::<MotionSampling>(first.retained_bytes().unwrap()).unwrap();
    layout.plans.cache.lock().unwrap().limit = FIXED_BYTES + value_bytes;
    let cached = layout.motion_plan(&assets, 0, 0, &[], &[]);
    let fallback = layout.motion_plan(&assets, 0, 0, &[], &[0]);
    let fallback_again = layout.motion_plan(&assets, 0, 0, &[], &[0]);
    assert_eq!(cached, fallback, "only the retained key differs");
    assert!(
        !Arc::ptr_eq(&fallback, &fallback_again),
        "clip keys count toward the cap"
    );
    assert_eq!(
        fallback,
        MotionSampling::new(&assets, &layout, 0, 0, &[], &[0])
    );
    assert!(Arc::ptr_eq(
        &cached,
        &layout.motion_plan(&assets, 0, 0, &[], &[])
    ));
    let mut cache = layout.plans.cache.lock().unwrap();
    let retained = cache.bytes;
    cache.insert(arc_bytes::<RigPlan>(usize::MAX), || {
        panic!("overflow never allocates an entry")
    });
    assert_eq!(cache.bytes, retained);
    drop(cache);
    layout.plans.clear();
    layout.plans.cache.lock().unwrap().limit = FIXED_BYTES;
    let one = layout.rig_plan(&assets, 0, 0).unwrap();
    let two = layout.rig_plan(&assets, 0, 0).unwrap();
    assert!(!Arc::ptr_eq(&one, &two));
    assert_eq!(one.rest, two.rest);
    assert!(layout.plans.cache.lock().unwrap().entries.is_empty());
}

#[test]
fn simultaneous_same_key_requests_publish_one_shared_constructor_plan() {
    let assets = crate::test_support::counting_random_assets();
    let layout = VariableLayout::new(&assets);
    let plans = std::thread::scope(|scope| {
        let jobs: Vec<_> = (0..4)
            .map(|_| scope.spawn(|| layout.rig_plan(&assets, 0, 0).unwrap()))
            .collect();
        jobs.into_iter()
            .map(|job| job.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert!(plans.iter().all(|plan| Arc::ptr_eq(plan, &plans[0])));
    assert_eq!(layout.plans.rig_builds.load(Ordering::Relaxed), 1);
}

mod bindings;
mod sparse;

/// A new world reuses immutable templates while discarding every mutable actor and pack.
#[test]
fn restart_reuses_base_catalog_plans_with_fresh_actor_state() {
    let assets = crate::test_support::counting_random_assets();
    let mut store = ActorAnimationStore::with_assets(Arc::clone(&assets));
    store.insert(1, 0, &TestActor::default());
    let template = store.layout.rig_plan(&assets, 0, 0).unwrap();
    store.rigs.values_mut().next().unwrap().current[0].translation_scale[0] = 99.0;
    store.stats.unrigged_spawns = 3;
    store.set_pack(Some((Arc::clone(&assets), vec![0])));

    let mut restarted = store.restart();
    assert!(restarted.rigs.is_empty());
    assert!(restarted.pack.is_none());
    assert_eq!(restarted.stats(), ActorAnimationStats::default());
    restarted.insert(2, 1, &TestActor::default());
    assert_ne!(
        restarted.rigs.values().next().unwrap().current[0].translation_scale[0],
        99.0
    );
    assert_eq!(restarted.layout.plans.rig_builds.load(Ordering::Relaxed), 1);
    assert!(Arc::ptr_eq(
        &template,
        &restarted.layout.rig_plan(&assets, 0, 0).unwrap()
    ));
}

#[test]
fn empty_geometry_does_not_poison_a_visible_layer_union() {
    for empty in [0, 1] {
        let mut compiled = crate::render_frame::tests::add_layer_geometry(
            crate::test_support::counting_random_compiled("minecraft:test"),
        );
        let authored = EntityGeometryBounds {
            center: [crate::test_support::scalar(0.0); 3],
            half_extents: [crate::test_support::scalar(2.0); 3],
        };
        compiled.geometries[1 - empty].visible_bounds = Some(authored);
        compiled.geometries[empty].visible_bounds = None;
        for bone in &mut compiled.geometries[empty].bones {
            bone.cubes = Box::new([]);
            bone.poly_mesh = None;
            bone.texture_meshes = Box::new([]);
        }
        let assets =
            RuntimeEntityAssets::from_compiled(compiled.with_unresolved_admissions()).unwrap();
        assert_eq!(
            geometry_bounds(&assets, 0, &[(1, None)]).map(|union| union.bounds),
            Some(authored.as_bounds())
        );
    }
}

/// A two-pixel cube at the authored model position.
fn cube_at(origin: [f32; 3]) -> EntityGeometryCube {
    let zero = crate::test_support::scalar(0.0);
    EntityGeometryCube {
        origin: origin.map(crate::test_support::scalar),
        size: [crate::test_support::scalar(2.0); 3],
        pivot: [zero; 3],
        rotation: [zero; 3],
        uv: EntityGeometryUv::Box([zero; 2]),
        inflate: zero,
        mirror: false,
    }
}

#[test]
fn off_axis_rest_bounds_hold_every_vertex_through_yaw_and_death_tilt() {
    let mut compiled = crate::test_support::counting_random_compiled("minecraft:test");
    let bone = &mut compiled.geometries[0].bones[0];
    let cube = cube_at([32.0, 16.0, 32.0]);
    bone.pivot = Some(cube.origin);
    bone.cubes = Box::new([cube]);
    let assets = RuntimeEntityAssets::from_compiled(compiled.with_unresolved_admissions()).unwrap();
    let mesh = render_model::entity_geometry(&assets, 0, render_model::EntityRigId(0)).unwrap();
    let (low, high) = static_geometry_bounds(&assets, 0)
        .unwrap()
        .at([0.0; 3], 1.0);
    assert!(!mesh.vertices.is_empty());
    for yaw in (0..360).step_by(45) {
        for tilt in [0.0_f32, 45.0, 90.0] {
            let rotation = glam::Quat::from_rotation_y((yaw as f32).to_radians())
                * glam::Quat::from_rotation_z(tilt.to_radians());
            for vertex in mesh.vertices.iter() {
                let point = rotation * glam::Vec3::from_array(vertex.position);
                assert!(
                    (0..3).all(|axis| (low[axis]..=high[axis]).contains(&point[axis])),
                    "{point:?} outside {low:?}..{high:?} at yaw {yaw}, tilt {tilt}"
                );
            }
        }
    }
}

/// A missing box can be measured from a rigid mesh, but cannot constrain an authored animation.
#[test]
fn only_rigid_layers_use_rest_mesh_bounds() {
    let mut compiled = crate::render_frame::tests::add_layer_geometry(
        crate::test_support::counting_random_compiled("minecraft:test"),
    );
    compiled.geometries[1].bones[0].cubes = Box::new([cube_at([32.0, 0.0, 0.0])]);
    let mut base = compiled.render.layers[0];
    base.geometry_count = 0;
    compiled.render.layers[0].first_slot = 1;
    compiled.render.layers = vec![base, compiled.render.layers[0]].into();
    compiled.render.slots = vec![
        compiled.render.slots[0],
        EntityRenderSlot {
            first_candidate: 1,
            ..compiled.render.slots[0]
        },
    ]
    .into();
    compiled.render.candidates = compiled.render.candidates.repeat(2).into();
    let animated =
        RuntimeEntityAssets::from_compiled(compiled.clone().with_unresolved_admissions()).unwrap();
    assert!(geometry_bounds(&animated, 0, &[(1, None)]).is_none());
    compiled.rig_geometries[0].animation_count = 0;
    compiled.rig_animations = Box::new([]);
    let rigid = RuntimeEntityAssets::from_compiled(compiled.with_unresolved_admissions()).unwrap();
    let union = geometry_bounds(&rigid, 0, &[(1, None)]).unwrap();
    assert!(union.rest_only);
    assert!(union.bounds.half_extents[0] >= 34.0 / 16.0);
}

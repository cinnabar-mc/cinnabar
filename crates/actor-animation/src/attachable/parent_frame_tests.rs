use super::*;

fn skeleton(specs: &[(&str, Option<usize>, bool)]) -> render::LayerSkeleton {
    let mut bones: Vec<_> = specs
        .iter()
        .map(|(_, parent, binding)| RuntimeBone {
            parent: *parent,
            has_binding_expression: *binding,
            ..Default::default()
        })
        .collect();
    let names: Vec<Box<str>> = specs.iter().map(|(name, _, _)| Box::from(*name)).collect();
    bind_bones(
        &mut bones,
        &names,
        0,
        &BoundBones::slot_only(AttachableAnimationInput::default()),
        crate::attachment::OwnerSkeleton::body(&[], &[], &["rightitem".into(), "head".into()]),
    );
    render::LayerSkeleton {
        composition: Arc::new(pose::Composition::new(&bones).unwrap()),
        bones,
        names,
        channels: Default::default(),
    }
}

#[test]
fn only_inactive_controllers_hide_an_empty_attachable() {
    use crate::ControllerActivity::*;
    let mut snapshot = AttachableRigSnapshot {
        geometry: 0,
        pose: &[],
        bone_names: &[],
        render: &[],
        visibility: Default::default(),
        scale: 1.0,
        axis_scale: [1.0; 3],
        bones: &[],
        layer_skeletons: &BTreeMap::new(),
        bound: &BoundBones::slot_only(AttachableAnimationInput::default()),
    };
    for activity in [NotEvaluated, NoControllers, Active, ActiveNoDraw, Inactive] {
        snapshot.visibility.controllers = activity;
        assert_eq!(snapshot.hides_model(&[]), activity == Inactive);
    }
}

#[test]
fn selected_geometry_descendants_inherit_their_own_root_parent_frame() {
    let primary = skeleton(&[
        ("unbound", None, false),
        ("child", Some(0), false),
        ("rightitem", None, false),
        ("held_child", Some(2), false),
        ("shield", None, true),
        ("shield_child", Some(4), false),
    ]);
    let layers = BTreeMap::from([(
        1,
        Some(Arc::new(skeleton(&[
            ("head", None, false),
            ("ornament", Some(0), false),
        ]))),
    )]);
    let snapshot = AttachableRigSnapshot {
        geometry: 0,
        pose: &[],
        bone_names: &primary.names,
        render: &[],
        visibility: Default::default(),
        scale: 1.0,
        axis_scale: [1.0; 3],
        bones: &primary.bones,
        layer_skeletons: &layers,
        bound: &BoundBones::slot_only(AttachableAnimationInput::default()),
    };
    for index in 0..2 {
        assert_eq!(
            snapshot.bone_parent(0, index),
            Some(AttachableBoneParent::Actor)
        );
        assert_eq!(
            snapshot.bone_parent(1, index),
            Some(AttachableBoneParent::OwnerNamed("head")),
        );
    }
    for index in 2..4 {
        assert_eq!(
            snapshot.bone_parent(0, index),
            Some(AttachableBoneParent::OwnerNamed("rightitem")),
        );
    }
    for index in 4..6 {
        assert_eq!(
            snapshot.bone_parent(0, index),
            Some(AttachableBoneParent::BindingExpression),
        );
    }
    assert_eq!(snapshot.bone_parent(0, 6), None);
    assert_eq!(snapshot.bone_parent(2, 0), None);
}

/// A worn bone copies the body bone it is named after, whichever geometry draws; an extra bone
/// and one bound to an owner bone keep their own place.
#[test]
fn worn_bones_copy_the_body_bone_they_are_named_after() {
    let primary = skeleton(&[
        ("head", None, false),
        ("crest", Some(0), false),
        ("rightitem", None, true),
    ]);
    let layers = BTreeMap::from([(1, Some(Arc::new(skeleton(&[("Head", None, false)]))))]);
    let snapshot = AttachableRigSnapshot {
        geometry: 0,
        pose: &[],
        bone_names: &primary.names,
        render: &[],
        visibility: Default::default(),
        scale: 1.0,
        axis_scale: [1.0; 3],
        bones: &primary.bones,
        layer_skeletons: &layers,
        bound: &BoundBones::slot_only(AttachableAnimationInput::default()),
    };
    let names = ["rightitem", "head"].map(Box::<str>::from);
    let owner = crate::attachment::OwnerSkeleton::body(&[], &[], &names);
    let copied = [(0, 0), (0, 1), (0, 2), (1, 0), (2, 0)]
        .map(|(geometry, bone)| snapshot.body_bone(geometry, bone, owner));
    assert_eq!(copied, [Some(1), None, None, Some(1), None]);
}

/// `root > rightArm > rightItem > book`, the layout Blockbench exports for held models.
#[test]
fn nested_bones_leave_their_parents_for_the_owner_bones_they_match() {
    let mut skeleton = skeleton(&[
        ("root", None, false),
        ("arm", Some(0), false),
        ("rightitem", Some(1), false),
        ("book", Some(2), false),
        ("page", Some(3), true),
    ]);
    let pivots = [
        [0.0; 3],
        [5.0, 22.0, 0.0],
        [6.0, 15.0, 1.0],
        [7.0, 18.0, 3.0],
        [9.0, 19.0, 3.0],
    ];
    for (bone, pivot) in skeleton.bones.iter_mut().zip(pivots) {
        bone.pivot = pivot;
        bone.rotation = [0.0, 0.0, 90.0];
    }
    let snapshot = AttachableRigSnapshot {
        geometry: 0,
        pose: &[],
        bone_names: &skeleton.names,
        render: &[],
        visibility: Default::default(),
        scale: 1.0,
        axis_scale: [1.0; 3],
        bones: &skeleton.bones,
        layer_skeletons: &BTreeMap::new(),
        bound: &BoundBones::slot_only(AttachableAnimationInput::default()),
    };
    let parents = (0..5).map(|index| snapshot.bone_parent(0, index).unwrap());
    assert_eq!(
        parents.collect::<Vec<_>>(),
        [
            AttachableBoneParent::Actor,
            AttachableBoneParent::Actor,
            AttachableBoneParent::OwnerNamed("rightitem"),
            AttachableBoneParent::OwnerNamed("rightitem"),
            AttachableBoneParent::BindingExpression,
        ],
    );

    let local = [pose::LocalDelta::default(); 5];
    let composed = pose::compose_pose(&skeleton.bones, &local).unwrap();
    skeleton.composition = Arc::new(pose::Composition::new(&skeleton.bones).unwrap());
    let (planned, allocations) = test_alloc::measure(|| skeleton.compose(&local).unwrap());
    assert_eq!(composed, planned);
    assert_eq!(allocations.calls, 1);
    let offset = |index: usize| {
        let [x, y, z, _] = composed[index].translation_scale;
        [x, y, z]
    };
    assert_eq!(offset(2), [0.0; 3], "a name match sits on the owner bone");
    assert_eq!(composed[2].rotation, [0.0, 0.0, 0.0, 1.0]);
    assert_eq!(
        offset(3),
        [1.0, 3.0, 2.0],
        "its child keeps only their own offset"
    );
    assert_eq!(
        offset(4),
        [2.0, 1.0, 0.0],
        "a binding expression keeps the bone's authored offset from its parent"
    );
}

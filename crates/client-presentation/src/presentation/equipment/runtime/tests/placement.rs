//! A moving owner replaces only the placements that follow it.
use super::*;
use placement_cache::{Inputs, Placed, PlacementCache};

const OWNER_BONES: usize = 64;

#[test]
fn moving_equipment_out_keeps_storage_and_does_not_replay_a_prior_draw() {
    let (mut runtime, body, item) = block_fixture();
    let expected = third_person(&mut runtime, &body, &item);
    let storage = runtime.layers.as_ptr();
    let moved = runtime.drain_layers().next().unwrap();
    assert_eq!(moved.submission, expected.submission);
    assert_eq!(moved.location, expected.location);
    assert!(runtime.drain_layers().next().is_none());
    let again = third_person(&mut runtime, &body, &item);
    assert_eq!(storage, runtime.layers.as_ptr());
    assert_eq!(again.submission, expected.submission);
}

/// Places one attachment bone per frame of a moving owner, returning each frame's poses, the
/// bones composed, the last frame's allocations and the number of interpolation scans.
fn placed_on_a_moving_owner(
    place: fn(RenderBoneTransform) -> Placed,
) -> ([RenderPose; 2], usize, usize, usize) {
    let (runtime, mut body, _) = block_fixture();
    let names = (0..OWNER_BONES).map(|index| Box::<str>::from(format!("bone_{index}")));
    let bones = Arc::new(body_bones(names.collect()));
    let hidden = Arc::from([]);
    let mut cache = PlacementCache::default();
    let mut composed = 0;
    let mut scans = 0;
    let mut last = 0;
    let poses = [0.25, 0.75].map(|alpha| {
        Arc::make_mut(&mut body.input.current_bones)[0].translation_scale[0] += 1.0;
        let (placed, allocations) = test_alloc::count(|| {
            cache.sample(
                &body,
                (true, 0),
                1,
                Inputs {
                    assets: &runtime.assets,
                    bones: &bones,
                    owner_names: &bones.names,
                    owner_revision: Default::default(),
                    owner_layers: &[],
                    geometry: (0, 0),
                    local: &[STILL],
                    hidden: &hidden,
                    scale: [1.0; 3],
                    alpha: || {
                        scans += 1;
                        Some(alpha)
                    },
                    paired: false,
                },
                |_, _| {
                    composed += 1;
                    Some(place(body.input.current_bones[0]))
                },
            )
        });
        last = allocations;
        let [pose, _] = placed.unwrap();
        pose
    });
    (poses, composed, last, scans)
}

#[test]
fn a_placement_no_bone_of_which_follows_the_owner_survives_its_motion() {
    let ([first, second], composed, allocations, scans) = placed_on_a_moving_owner(Placed::Fixed);
    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!((composed, allocations, scans), (1, 0, 0));
}

/// Copying the owner's bone names for each new pose cost more than placing it.
#[test]
fn a_following_placement_recomposes_without_copying_the_owners_skeleton() {
    let ([first, second], composed, allocations, scans) =
        placed_on_a_moving_owner(Placed::Following);
    assert_ne!(first, second);
    assert_eq!((composed, scans), (2, 2));
    assert!(
        allocations < OWNER_BONES / 8,
        "{allocations} allocations for one placed bone"
    );
}

/// Held body endpoints skip both the grip transform and armor remap until a dependency changes.
#[test]
fn held_body_reuses_equipment_and_rebinds_changed_inputs() {
    let (mut runtime, mut body, _) = block_fixture();
    let map: ArmorBoneMap = folded_armor::ArmorBones::authored([Some(0)]).into();
    let mut display = render_model::equipment::held_block_display_for_hand(false);
    let mut sample = |body: &ActorRigSubmission, display| {
        runtime.begin_frame();
        let held = runtime
            .poses
            .held_poses(body, LAYER_MAIN_HAND, 0, display)
            .unwrap();
        let armor = runtime
            .poses
            .armor_poses(body, LAYER_HELMET, Arc::clone(&map), None);
        (held, armor)
    };
    let (held, armor) = sample(&body, display);
    let (same_held, same_armor) = sample(&body, display);
    assert!(Arc::ptr_eq(&held[1], &same_held[1]));
    assert!(Arc::ptr_eq(&armor[1], &same_armor[1]));
    display.translation.x += 1.0;
    assert_ne!(sample(&body, display).0[1], held[1]);
    Arc::make_mut(&mut body.input.current_bones)[0].translation_scale[0] += 1.0;
    assert_ne!(sample(&body, display).1[1], armor[1]);
}

#[test]
fn moving_grips_share_equal_endpoints_and_follow_only_the_selected_hand() {
    let (mut runtime, mut body, _) = block_fixture();
    let display = render_model::equipment::held_block_display_for_hand(false);
    let hand = body.input.current_bones[0];
    body.input.previous_bones = Arc::from([hand, hand]);
    body.input.current_bones = Arc::from([hand, hand]);
    let first = runtime
        .poses
        .held_poses(&body, LAYER_MAIN_HAND, 0, display)
        .unwrap();
    assert!(Arc::ptr_eq(&first[0], &first[1]));

    // Without a memo hit, a redundant grip composition would allocate a new pose.
    runtime.poses.memo.entries.clear();
    Arc::make_mut(&mut body.input.current_bones)[1].translation_scale[0] += 1.0;
    let (same, allocations) = test_alloc::count(|| {
        runtime
            .poses
            .held_poses(&body, LAYER_MAIN_HAND, 0, display)
            .unwrap()
    });
    assert_eq!(allocations, 0);
    assert!(Arc::ptr_eq(&first[1], &same[1]));

    for index in [1, 0] {
        Arc::make_mut(&mut body.input.current_bones)[index].translation_scale[1] += 0.5;
        let poses = runtime
            .poses
            .held_poses(&body, LAYER_MAIN_HAND, index, display)
            .unwrap();
        assert!(!Arc::ptr_eq(&poses[0], &poses[1]));
        for (pose, bones) in poses
            .iter()
            .zip([&body.input.previous_bones, &body.input.current_bones])
        {
            let expected = render_model::equipment::attach_to_bone(bones[index], display).unwrap();
            assert_eq!(pose.as_ref(), &[expected]);
        }
    }
    body.input.previous_bones = Arc::from([]);
    assert!(
        runtime
            .poses
            .held_poses(&body, LAYER_MAIN_HAND, 0, display)
            .is_none()
    );
}

#[test]
fn moving_armor_shares_one_new_pose_per_matching_pair() {
    let (mut runtime, mut body, _) = block_fixture();
    let map: ArmorBoneMap = folded_armor::ArmorBones::authored([Some(0), None]).into();
    for offset in [1.0, 2.0] {
        Arc::make_mut(&mut body.input.current_bones)[0].translation_scale[0] = offset;
        body.input.previous_bones = Arc::clone(&body.input.current_bones);
        let poses = runtime
            .poses
            .armor_poses(&body, LAYER_HELMET, Arc::clone(&map), None);
        assert!(Arc::ptr_eq(&poses[0], &poses[1]));
        assert_eq!(
            poses[0].as_ref(),
            &[body.input.current_bones[0], hidden_bone()]
        );
    }
}

/// Folds follow joints the authored bones do not, on shared and on separate endpoints.
#[test]
fn folded_armor_follows_a_joint_that_moves_alone() {
    let (mut runtime, mut body, _) = block_fixture();
    let names = ["rightArm", "rightArm.cinnabar_elbow"].map(Box::<str>::from);
    let armor = ArmorGeometry {
        rig: EntityRigId(0),
        index: 0,
        names: names.to_vec(),
        pivots: vec![[0.3, 1.375, 0.0], [0.3, 1.0625, 0.0]],
        binding_expressions: vec![false; 2],
        folded: vec![actor_animation::custom_emotes::worn::FoldedBone {
            source: 0,
            limb: "rightarm",
            joint: "rightarm.cinnabar_elbow".into(),
            offset: -0.3125,
            copied: Box::default(),
        }],
    };
    let folded: ArmorBoneMap = armor.on_body(&names).into();
    let authored: ArmorBoneMap = folded_armor::ArmorBones::authored([Some(0)]).into();
    let limb = body.input.current_bones[0];
    body.input.current_bones = Arc::from([limb, limb]);
    body.input.previous_bones = Arc::clone(&body.input.current_bones);
    let mut pose = |body: &ActorRigSubmission, map: &ArmorBoneMap| {
        runtime
            .poses
            .armor_poses(body, LAYER_HELMET, Arc::clone(map), None)
    };
    let expected =
        |bones: &[RenderBoneTransform]| [bones[0], folded.folds[0].pose(bones, &bones[..1])];

    assert_eq!(pose(&body, &authored)[0].as_ref(), &[limb]);
    let still = pose(&body, &folded);
    assert!(Arc::ptr_eq(&still[0], &still[1]));
    assert_eq!(still[0].as_ref(), &expected(&body.input.current_bones));

    Arc::make_mut(&mut body.input.current_bones)[1].translation_scale[0] += 0.5;
    let bent = pose(&body, &folded);
    assert_eq!(bent[0].as_ref(), &expected(&body.input.previous_bones));
    assert_eq!(bent[1].as_ref(), &expected(&body.input.current_bones));
    assert_ne!(bent[0][1], bent[1][1], "only the fold moves");
    assert!(Arc::ptr_eq(&bent[1], &pose(&body, &folded)[1]));
    assert_eq!(pose(&body, &authored)[1].as_ref(), &[limb]);
}

#[test]
fn a_new_grip_keeps_the_sign_of_zero_across_frames() {
    let (mut runtime, body, _) = block_fixture();
    let mut pose = [body.input.current_bones[0]];
    let mut share = |pose: &[RenderBoneTransform]| {
        runtime
            .poses
            .memo
            .share(&body, LAYER_MAIN_HAND, [pose, pose])
    };
    pose[0].translation_scale[0] = 0.0;
    let first = share(&pose);
    pose[0].translation_scale[0] = -0.0;
    let second = share(&pose);
    assert_eq!(first[0][0].translation_scale[0].to_bits(), 0);
    assert_eq!(
        second[0][0].translation_scale[0].to_bits(),
        (-0.0_f32).to_bits()
    );
    assert!(Arc::ptr_eq(&second[0], &second[1]));
}

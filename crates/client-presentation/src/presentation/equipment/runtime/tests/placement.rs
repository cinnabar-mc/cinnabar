//! A moving owner replaces only the placements that follow it.
use super::*;
use placement_cache::{Inputs, Placed, PlacementCache};

const OWNER_BONES: usize = 64;

/// Places one attachment bone per frame of a moving owner, returning each frame's poses, the
/// bones composed and the last frame's allocations.
fn placed_on_a_moving_owner(
    place: fn(RenderBoneTransform) -> Placed,
) -> ([RenderPose; 2], usize, usize) {
    let (runtime, mut body, _) = block_fixture();
    let names = (0..OWNER_BONES).map(|index| Box::<str>::from(format!("bone_{index}")));
    let bones = Arc::new(body_bones(names.collect()));
    let hidden = Arc::from([]);
    let mut cache = PlacementCache::default();
    let mut composed = 0;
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
                    alpha: Some(alpha),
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
    (poses, composed, last)
}

#[test]
fn a_placement_no_bone_of_which_follows_the_owner_survives_its_motion() {
    let ([first, second], composed, allocations) = placed_on_a_moving_owner(Placed::Fixed);
    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!((composed, allocations), (1, 0));
}

/// Copying the owner's bone names for each new pose cost more than placing it.
#[test]
fn a_following_placement_recomposes_without_copying_the_owners_skeleton() {
    let ([first, second], composed, allocations) = placed_on_a_moving_owner(Placed::Following);
    assert_ne!(first, second);
    assert_eq!(composed, 2);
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

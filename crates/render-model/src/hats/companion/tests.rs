use super::*;

/// Supplies four synthetic clips independently of production catalog artwork.
fn rig() -> Rig {
    let definition: Definition = serde_json::from_value(serde_json::json!({
        "idle":"idle", "sit":"sit", "trot":"trot", "gallop":"gallop", "trot_stride":1.6, "gallop_stride":2.6
    })).unwrap();
    let clips = ["idle", "sit", "trot", "gallop"].into_iter().map(|name| {
        (name.to_owned(), serde_json::from_value(serde_json::json!({"loop":true,"animation_length":1.0,"bones":{"root":{"rotation":{"0":[0,0,0],"1":[0,0,0]}}}})).unwrap())
    }).collect();
    Rig::build(definition, clips, &["root"]).unwrap()
}

#[test]
fn follower_accelerates_towards_real_owner_then_sits_without_sliding() {
    let mut follower = Follower::default();
    let rig = rig();
    let start = follower
        .advance(
            &rig,
            Vec3::ZERO,
            0.0,
            0.05,
            |_, _, _| Some(0.0),
            |_, _, delta| delta,
            |_, _| true,
        )
        .unwrap();
    let owner = Vec3::new(0.0, 0.0, 4.0);
    let next = follower
        .advance(
            &rig,
            owner,
            0.0,
            0.05,
            |_, _, _| Some(0.0),
            |_, _, delta| delta,
            |_, _| true,
        )
        .unwrap();
    assert!(
        next.feet.distance(start.feet) < 0.1,
        "owner movement must not rigidly drag the follower"
    );
    assert!(matches!(next.pose.gait, Gait::Trot));
    let mut settled = next;
    for _ in 0..200 {
        settled = follower
            .advance(
                &rig,
                owner,
                0.0,
                0.05,
                |_, _, _| Some(0.0),
                |_, _, delta| delta,
                |_, _| true,
            )
            .unwrap();
    }
    assert!(settled.feet.distance(owner) < 2.5);
    assert_eq!(settled.pose.gait, Gait::Sit);
    let still = follower
        .advance(
            &rig,
            owner,
            0.0,
            0.05,
            |_, _, _| Some(0.0),
            |_, _, delta| delta,
            |_, _| true,
        )
        .unwrap();
    assert!(still.feet.distance(settled.feet) < 0.001);
}

#[test]
fn follower_hops_one_block_and_returns_to_support() {
    let mut follower = Follower::default();
    let rig = rig();
    let terrain = |feet: Vec3, rise: f32, drop: f32| {
        let height = if feet.z > 0.0 { 1.0 } else { 0.0 };
        (height <= feet.y + rise + 0.001 && height >= feet.y - drop - 0.001).then_some(height)
    };
    follower
        .advance(
            &rig,
            Vec3::ZERO,
            0.0,
            0.05,
            terrain,
            |_, _, delta| delta,
            |_, _| true,
        )
        .unwrap();
    let mut highest = 0.0_f32;
    let mut last = None;
    for _ in 0..100 {
        let frame = follower
            .advance(
                &rig,
                Vec3::new(0.0, 1.0, 4.0),
                0.0,
                0.05,
                terrain,
                |_, _, delta| delta,
                |_, _| true,
            )
            .unwrap();
        highest = highest.max(frame.feet.y);
        last = Some(frame);
    }
    let last = last.unwrap();
    assert!(highest > 1.0, "a full block must produce a real hop");
    assert!(last.feet.z > 1.0);
    assert!((last.feet.y - 1.0).abs() < 0.001);
}

#[test]
fn unavailable_terrain_never_becomes_a_floor_and_teleports_reset_motion() {
    let mut follower = Follower::default();
    let rig = rig();
    assert!(
        follower
            .advance(
                &rig,
                Vec3::ZERO,
                0.0,
                0.05,
                |_, _, _| None,
                |_, _, _| Vec3::ZERO,
                |_, _| true
            )
            .is_none()
    );
    let first = follower
        .advance(
            &rig,
            Vec3::ZERO,
            0.0,
            0.05,
            |_, _, _| Some(0.0),
            |_, _, delta| delta,
            |_, _| true,
        )
        .unwrap();
    let frozen = follower
        .advance(
            &rig,
            Vec3::new(0.0, 0.0, 4.0),
            0.0,
            0.05,
            |_, _, _| None,
            |_, _, _| Vec3::ZERO,
            |_, _| true,
        )
        .unwrap();
    assert_eq!(first.feet, frozen.feet);
    let owner = Vec3::new(100.0, 20.0, 100.0);
    let reset = follower
        .advance(
            &rig,
            owner,
            0.0,
            0.05,
            |_, _, _| Some(20.0),
            |_, _, delta| delta,
            |_, _| true,
        )
        .unwrap();
    assert!(reset.feet.distance(owner) < 2.0);
    assert_eq!(reset.feet.y, 20.0);
}

#[test]
fn controller_admission_and_pose_selection_use_asset_clips() {
    use sha2::Digest;
    let mut descriptor = crate::hats::fixture::crown().descriptor().clone();
    descriptor.id = "fixture:ground_companion".into();
    descriptor.slot = "pet".into();
    let animations: serde_json::Map<_,_> = ["idle", "sit", "trot", "gallop"].into_iter().enumerate().map(|(index,name)| {
        let angle = index as f32 * 20.0;
        (name.into(),serde_json::json!({"loop":true,"animation_length":1.0,"bones":{"head":{"rotation":{"0":[angle,0,0],"1":[angle,0,0]}}}}))
    }).collect();
    let mut definition = serde_json::json!({"animations":animations,"companion":{"idle":"idle","sit":"sit","trot":"trot","gallop":"gallop","trot_stride":1.6,"gallop_stride":2.6}});
    let animation = serde_json::to_vec(&definition).unwrap();
    descriptor.assets.animation = Some(cosmetics::Asset {
        url: "/fixture/animation".into(),
        sha256: format!("{:x}", sha2::Sha256::digest(&animation)),
        bytes: animation.len(),
    });
    let item = crate::hats::admit(
        descriptor.clone(),
        include_bytes!("../crown.geo.json"),
        include_bytes!("../crown.png"),
        &animation,
    )
    .unwrap();
    let model = crate::hats::rig(item);
    assert!(model.companion().is_some());
    let sections = model.companion().unwrap().clearance();
    assert!(!sections.is_empty());
    for gait in [Gait::Idle, Gait::Sit, Gait::Trot, Gait::Gallop] {
        for step in 0..101 {
            let pose = model.companion_pose(Pose {
                gait,
                seconds: step as f32 / 101.0,
            });
            for vertex in model.geometry.vertices.iter() {
                let index = vertex.bone_index as usize;
                let bone = pose[index];
                let p = Vec3::from_slice(&bone.translation_scale[..3])
                    + Quat::from_array(bone.rotation)
                        * (Vec3::from_array(vertex.position)
                            - Vec3::from_array(model.geometry.bone_pivots[index]));
                assert!(
                    sections
                        .iter()
                        .any(|s| (p.x - s.centre[0]).hypot(p.z - s.centre[1]) <= s.radius
                            && p.y >= s.bottom
                            && p.y <= s.top),
                    "animated vertex outside collision clearance"
                );
            }
        }
    }
    assert_ne!(
        model.companion_pose(Pose {
            gait: Gait::Idle,
            seconds: 0.0
        }),
        model.companion_pose(Pose {
            gait: Gait::Trot,
            seconds: 0.0
        })
    );
    definition["companion"]["gallop"] = "missing".into();
    let animation = serde_json::to_vec(&definition).unwrap();
    descriptor.assets.animation = Some(cosmetics::Asset {
        url: "/fixture/animation".into(),
        sha256: format!("{:x}", sha2::Sha256::digest(&animation)),
        bytes: animation.len(),
    });
    assert!(
        crate::hats::admit(
            descriptor,
            include_bytes!("../crown.geo.json"),
            include_bytes!("../crown.png"),
            &animation
        )
        .is_none()
    );
}

#[test]
fn ordinary_blockage_never_teleports_the_companion() {
    let rig = rig();
    let mut follower = Follower::default();
    let mut step = |owner| {
        follower
            .advance(
                &rig,
                owner,
                0.0,
                0.05,
                |_, _, _| Some(0.0),
                |_, _, _| Vec3::ZERO,
                |_, _| true,
            )
            .unwrap()
    };
    let first = step(Vec3::ZERO);
    for _ in 0..200 {
        let frame = step(Vec3::new(0.0, 0.0, 4.0));
        assert_eq!(
            frame.feet, first.feet,
            "blocked following must wait or route around, never snap to the owner"
        );
    }
}

#[test]
fn a_blocked_slot_without_a_clear_landing_does_not_cause_repeated_hops() {
    let rig = rig();
    let mut follower = Follower::default();
    let mut step = |owner| {
        follower
            .advance(
                &rig,
                owner,
                0.0,
                0.05,
                |_, _, _| Some(0.0),
                |feet, _, delta| {
                    if feet.y < 0.8 && delta.y == 0.0 {
                        Vec3::ZERO
                    } else {
                        delta
                    }
                },
                |feet, _| feet.z < -1.0,
            )
            .unwrap()
    };
    let first = step(Vec3::ZERO);
    let mut previous = first.feet;
    for _ in 0..200 {
        let frame = step(Vec3::new(0.0, 0.0, 4.0));
        assert!(
            frame.feet.distance(previous) < 0.65,
            "ordinary navigation must be continuous"
        );
        assert!(
            frame.feet.y.abs() < 0.001,
            "a failed landing must not create a hop loop"
        );
        previous = frame.feet;
    }
}

// Above about 158 frames a second the last steps towards the goal are too short to take, and
// trying them in every direction made a settled follower cost more than a walking one.
#[test]
fn a_settled_follower_probes_one_direction_at_high_frame_rates() {
    let rig = rig();
    for rate in [60.0, 200.0, 240.0] {
        let mut follower = Follower::default();
        let (clips, clears) = (std::cell::Cell::new(0), std::cell::Cell::new(0));
        let mut step = |owner| {
            follower
                .advance(
                    &rig,
                    owner,
                    0.0,
                    1.0 / rate,
                    |_, _, _| Some(0.0),
                    |_, _, delta| {
                        clips.set(clips.get() + 1);
                        delta
                    },
                    |_, _| {
                        clears.set(clears.get() + 1);
                        true
                    },
                )
                .unwrap()
        };
        step(Vec3::ZERO);
        let owner = Vec3::new(0.0, 0.0, 4.0);
        let mut settled = step(owner);
        for _ in 0..(rate as usize * 10) {
            settled = step(owner);
        }
        assert!(settled.feet.distance(owner) < 2.5, "{rate} Hz");
        clips.set(0);
        clears.set(0);
        for _ in 0..100 {
            assert_eq!(step(owner).feet, settled.feet, "{rate} Hz");
        }
        // One steering and one falling sweep; the goal, body, heading and result are checked.
        assert!(clips.get() <= 200, "{} sweeps at {rate} Hz", clips.get());
        assert!(clears.get() <= 400, "{} checks at {rate} Hz", clears.get());
    }
}

/// A named ground profile along z, as `(from, to, top)` strips; anywhere else is bottomless.
type Profile = (&'static str, &'static [(f32, f32, f32)]);

/// Terrain built from one profile, uniform along x.
struct Strips(&'static [(f32, f32, f32)]);

impl Strips {
    /// Half-width of the support footprint.
    const SUPPORT: f32 = 0.23;
    /// Half-length of a body whose paws overhang the support and fit no one-block recess.
    const BODY: f32 = 0.6;

    /// Highest top under a footprint reaching `half` either side of `z`.
    fn top(&self, z: f32, half: f32) -> f32 {
        self.0
            .iter()
            .filter(|(from, to, _)| *from < z + half - 0.0001 && *to > z - half + 0.0001)
            .map(|strip| strip.2)
            .fold(f32::NEG_INFINITY, f32::max)
    }

    fn terrain(&self, feet: Vec3, rise: f32, drop: f32) -> Option<f32> {
        let top = self.top(feet.z, Self::SUPPORT);
        (top <= feet.y + rise + 0.001 && top >= feet.y - drop - 0.001).then_some(top)
    }

    fn clear(&self, feet: Vec3) -> bool {
        self.top(feet.z, Self::BODY) <= feet.y + 0.0001
    }

    /// Moves vertically onto the ground, then along z unless that enters a strip.
    fn clip(&self, feet: Vec3, delta: Vec3) -> Vec3 {
        let mut moved = delta;
        moved.y = moved
            .y
            .max((self.top(feet.z, Self::BODY) - feet.y).min(0.0));
        if !self.clear(feet + moved) {
            moved.z = 0.0;
        }
        moved
    }

    /// Follows an owner from z 0 to z 4 and returns every position; the pet starts at z -1.5.
    fn follow(&self, rate: f32) -> Vec<Vec3> {
        let rig = rig();
        let mut follower = Follower::default();
        let mut step = |owner| {
            let frame = follower
                .advance(
                    &rig,
                    owner,
                    0.0,
                    1.0 / rate,
                    |feet, rise, drop| self.terrain(feet, rise, drop),
                    |feet, _, delta| self.clip(feet, delta),
                    |feet, _| self.clear(feet),
                )
                .unwrap();
            assert!(self.clear(frame.feet), "embedded at {:?}", frame.feet);
            frame.feet
        };
        step(Vec3::Y);
        (0..(rate as usize * 8))
            .map(|_| step(Vec3::new(0.0, 1.0, 4.0)))
            .collect()
    }
}

/// Highest and lowest feet along a route.
fn heights(route: &[Vec3]) -> (f32, f32) {
    route
        .iter()
        .fold((f32::NEG_INFINITY, f32::INFINITY), |(high, low), feet| {
            (high.max(feet.y), low.min(feet.y))
        })
}

// The body fits in none of these, and the far side is level with the near side.
#[test]
fn a_narrow_floor_recess_is_hopped_level() {
    const PROFILES: &[Profile] = &[
        (
            "sunken stair or slab row",
            &[(-9.0, 0.0, 1.0), (0.0, 1.0, 0.5), (1.0, 9.0, 1.0)],
        ),
        (
            "low half of a flush stair row",
            &[(-9.0, 0.5, 1.0), (0.5, 1.0, 0.5), (1.0, 9.0, 1.0)],
        ),
        (
            "sunken stair row with both halves lower",
            &[
                (-9.0, 0.0, 1.0),
                (0.0, 0.5, 0.5),
                (0.5, 1.0, 0.0),
                (1.0, 9.0, 1.0),
            ],
        ),
        (
            "facing stair rows",
            &[(-9.0, 0.5, 1.0), (0.5, 1.5, 0.5), (1.5, 9.0, 1.0)],
        ),
        (
            "sunken row beside a grass path",
            &[(-9.0, 0.0, 1.0), (0.0, 1.0, 0.5), (1.0, 9.0, 0.9375)],
        ),
    ];
    for &(name, strips) in PROFILES {
        for rate in [20.0, 60.0, 200.0] {
            let route = Strips(strips).follow(rate);
            let last = *route.last().unwrap();
            let (high, low) = heights(&route);
            assert!(last.z > 2.0, "{name} at {rate} Hz stopped at {last:?}");
            assert!(high > 1.02, "{name} at {rate} Hz was not hopped");
            assert!(low > 0.93, "{name} at {rate} Hz was entered");
        }
    }
}

#[test]
fn grass_path_lips_are_walked_without_a_hop() {
    const PROFILES: &[Profile] = &[
        (
            "one-wide path",
            &[(-9.0, 0.0, 1.0), (0.0, 1.0, 0.9375), (1.0, 9.0, 1.0)],
        ),
        (
            "wide path",
            &[(-9.0, -0.5, 1.0), (-0.5, 1.5, 0.9375), (1.5, 9.0, 1.0)],
        ),
        ("path onto a block", &[(-9.0, 0.0, 0.9375), (0.0, 9.0, 1.0)]),
        ("block onto a path", &[(-9.0, 0.0, 1.0), (0.0, 9.0, 0.9375)]),
    ];
    for &(name, strips) in PROFILES {
        for rate in [20.0, 60.0, 200.0] {
            let route = Strips(strips).follow(rate);
            let last = *route.last().unwrap();
            let (high, _) = heights(&route);
            let floor = strips.last().unwrap().2;
            assert!(last.z > 2.0, "{name} at {rate} Hz stopped at {last:?}");
            assert!((last.y - floor).abs() < 0.001, "{name} settled at {last:?}");
            assert!(high < 1.01, "{name} at {rate} Hz was hopped to {high}");
        }
    }
}

#[test]
fn flat_ground_is_walked_without_hops() {
    for rate in [20.0, 60.0, 200.0] {
        let route = Strips(&[(-9.0, 9.0, 1.0)]).follow(rate);
        assert!(route.last().unwrap().z > 2.0);
        assert_eq!(heights(&route), (1.0, 1.0), "{rate} Hz");
    }
}

#[test]
fn chasms_walls_and_blocked_recesses_are_not_hopped() {
    const PROFILES: &[Profile] = &[
        ("wide chasm", &[(-9.0, 0.0, 1.0), (1.9, 9.0, 1.0)]),
        ("bottomless crack", &[(-9.0, 0.0, 1.0), (1.0, 9.0, 1.0)]),
        (
            "bottomless crack behind a stair",
            &[(-9.0, 0.0, 1.0), (0.0, 0.5, 0.5), (1.5, 9.0, 1.0)],
        ),
        (
            "bottomless crack before a slab",
            &[(-9.0, 0.0, 1.0), (1.0, 9.0, 1.5)],
        ),
        (
            "wall on level ground",
            &[(-9.0, 0.0, 1.0), (0.0, 0.5, 3.0), (0.5, 9.0, 1.0)],
        ),
        (
            "wall behind a recess",
            &[
                (-9.0, 0.0, 1.0),
                (0.0, 1.0, 0.5),
                (1.0, 1.5, 3.0),
                (1.5, 9.0, 1.0),
            ],
        ),
    ];
    for &(name, strips) in PROFILES {
        let route = Strips(strips).follow(60.0);
        let last = *route.last().unwrap();
        assert!(last.z < Strips::SUPPORT + 0.001, "{name} crossed: {last:?}");
        assert_eq!(heights(&route), (1.0, 1.0), "{name} caused a hop");
    }
}

// Lying along a one-block channel the body fits, but its first turn already touches the rim.
#[test]
fn a_channel_too_narrow_to_turn_in_is_hopped_out_of() {
    let ground = Strips(&[(-9.0, 0.0, 1.0), (0.0, 1.0, 0.5), (1.0, 9.0, 1.0)]);
    let along = std::f32::consts::FRAC_PI_2;
    let clear = |feet: Vec3, yaw: f32| {
        let half = if (yaw - along).abs() < 0.01 { 0.3 } else { 0.6 };
        ground.top(feet.z, half) <= feet.y + 0.0001
    };
    let rig = rig();
    let mut follower = Follower::default();
    let mut step = |owner| {
        follower
            .advance(
                &rig,
                owner,
                along,
                0.05,
                |feet, rise, drop| ground.terrain(feet, rise, drop),
                |feet, yaw, mut delta| {
                    let half = if (yaw - along).abs() < 0.01 { 0.3 } else { 0.6 };
                    delta.y = delta.y.max((ground.top(feet.z, half) - feet.y).min(0.0));
                    if !clear(feet + delta, yaw) {
                        delta.z = 0.0;
                    }
                    delta
                },
                clear,
            )
            .unwrap()
            .feet
    };
    let first = step(Vec3::new(0.0, 0.5, -0.55));
    assert!((first.z - 0.5).abs() < 0.001 && first.y == 0.5, "{first:?}");
    let mut last = first;
    for _ in 0..160 {
        last = step(Vec3::new(0.0, 1.0, 3.0));
    }
    assert!(last.z > 3.5 && last.y == 1.0, "still at {last:?}");
}

// Lifting over a lip must not double the sweeps of a pet waiting at a wall.
#[test]
fn a_pet_held_by_a_wall_rarely_retries_the_lift() {
    let ground = Strips(&[(-9.0, 0.0, 1.0), (0.0, 0.5, 3.0), (0.5, 9.0, 1.0)]);
    let rig = rig();
    let mut follower = Follower::default();
    let clips = std::cell::Cell::new(0);
    let mut step = |owner| {
        follower
            .advance(
                &rig,
                owner,
                0.0,
                1.0 / 60.0,
                |feet, rise, drop| ground.terrain(feet, rise, drop),
                |feet, _, delta| {
                    clips.set(clips.get() + 1);
                    ground.clip(feet, delta)
                },
                |feet, _| ground.clear(feet),
            )
            .unwrap()
            .feet
    };
    step(Vec3::Y);
    let owner = Vec3::new(0.0, 1.0, 4.0);
    for _ in 0..240 {
        step(owner);
    }
    let held = step(owner);
    clips.set(0);
    for _ in 0..60 {
        assert_eq!(step(owner), held);
    }
    // Five steering sweeps and one falling sweep a frame, plus a lift a few times a second.
    assert!(clips.get() <= 400, "{} sweeps", clips.get());
}

// Beside a wall the sideways part of a step stays blocked, which must not hide the lift's gain.
#[test]
fn a_lip_beside_a_wall_is_stepped_over_and_the_wall_alone_is_not() {
    let feet = Vec3::new(0.0, 0.9375, 0.0);
    let requested = Vec3::new(0.05, 0.0, 0.05);
    for (lip, forward) in [(1.0, 0.05), (2.0, 0.0)] {
        let (start, moved) = navigation::stride(
            feet,
            0.0,
            requested,
            Some(feet.y),
            &mut |feet, _, delta| Vec3::new(0.0, 0.0, if feet.y >= lip { delta.z } else { 0.0 }),
            &mut |_, _| true,
        )
        .unwrap();
        assert_eq!(moved, Vec3::new(0.0, 0.0, forward), "lip at {lip}");
        assert_eq!(start.y > feet.y, forward > 0.0, "lip at {lip}");
    }
}

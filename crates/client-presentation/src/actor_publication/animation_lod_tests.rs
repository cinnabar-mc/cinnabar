//! Pacing poses must leave root placement, picks and hit boxes exactly as they were.
use super::*;

const PLAYERS: u64 = 40;

/// Each drawn body's root placement and the actor state picks and reach read, floats by bits.
pub(super) fn observed(
    stream: &WorldStream,
    sampled: &bodies::SampledBodies<'_>,
    alpha: f32,
) -> Vec<String> {
    let authority = stream.authority();
    let bits = |position: [f32; 3]| position.map(f32::to_bits);
    sampled
        .remotes
        .iter()
        .map(|body| {
            let runtime_id = body.submission.input.identity.runtime_id;
            let actor = authority.actor(runtime_id).unwrap();
            let (previous, current, steps) = authority.pick_motion(actor);
            format!(
                "{runtime_id} {:?} {:?} {:?} {steps} {:?} {:?} {:?}",
                body.submission
                    .world_from_actor
                    .map(|row| row.map(f32::to_bits)),
                bits(previous),
                bits(current),
                authority.pick_hit_boxes(actor),
                actor_animation::AnimatedActor::bounding_box(actor)
                    .map(|(low, high)| (bits(low), bits(high))),
                actor
                    .interpolated_position(alpha)
                    .map(|feet| bits(feet.into_inner())),
            )
        })
        .collect()
}

/// Walks a crowd away from the camera for four ticks at 600 FPS, returning every frame's
/// observations and the expression work spent on poses.
fn walk(paced: bool) -> (Vec<Vec<String>>, usize) {
    let (assets, artwork) = catalog(Some("query.frame_alpha < 0.75"), true, "Geometry.default");
    // Beside the view ray, so no player counts as targeted.
    let feet = |id: u64, tick: u32| [3.0 + tick as f32 * 0.1, 0.0, -5.0 - id as f32 * 1.2];
    let mut stream = crowd_world(&assets, PLAYERS, |id| skin(id, false), |id| feet(id, 0));
    stream.set_actor_camera_position(Vec3::Y.to_array());
    stream.set_actor_camera_rotation([0.0, 180.0]);
    let mut sequence = PLAYERS + 2;
    let mut caches = Caches::default();
    let mut frames = Vec::new();
    let mut spent = 0;
    const FPS: u32 = 600;
    const STEPS: u32 = FPS / simulation_clock::TICKS_PER_SECOND;
    for frame in 0..4 * STEPS {
        let (tick, step) = (frame / STEPS, frame % STEPS);
        if step == 0 && tick > 0 {
            for id in 1..=PLAYERS {
                let movement = protocol::ActorMoveEvent {
                    dimension: 0,
                    runtime_id: id,
                    position: feet(id, tick).map(Some),
                    position_origin: protocol::ActorPositionOrigin::Feet,
                    pitch: None,
                    yaw: Some(tick as f32 * 20.0),
                    head_yaw: None,
                    on_ground: Some(true),
                    teleported: false,
                    force_local_move: false,
                    player_mode: None,
                    source_tick: None,
                    interpolation: protocol::ActorInterpolation {
                        ticks: 1,
                        force_completion: false,
                    },
                };
                stream
                    .submit(sequence, WorldEvent::Actor(ActorEvent::Move(movement)))
                    .unwrap();
                sequence += 1;
            }
            stream.advance_actor_interpolation_ticks(1);
        }
        let alpha = (step as f32 + 0.5) / STEPS as f32;
        caches.animation_lod = paced.then_some(actor_animation::AnimationLod::at_fps(
            u64::from(frame),
            PLAYERS as usize,
            FPS,
        ));
        let (sampled, _) = caches.sample(&stream, &artwork, alpha);
        assert_eq!(sampled.remotes.len(), PLAYERS as usize, "frame {frame}");
        spent += actor_animation::MAX_MOLANG_OPS_PER_RENDER_FRAME
            - sampled.render_frame.as_ref().unwrap().remaining_ops();
        frames.push(observed(&stream, &sampled, alpha));
    }
    (frames, spent)
}

#[test]
fn paced_poses_leave_roots_picks_and_hit_boxes_byte_identical() {
    let (paced, paced_ops) = walk(true);
    let (exact, exact_ops) = walk(false);
    assert_eq!(paced, exact);
    assert!(
        paced_ops * 4 < exact_ops * 3,
        "pacing must hold poses here: {paced_ops} of {exact_ops} ops"
    );
    for (first, last) in paced[0].iter().zip(paced.last().unwrap()) {
        assert_ne!(first, last, "held bodies keep moving");
    }
}

/// A tier fills nearest first, whether a player is posed at once or in the batch.
#[test]
fn a_farther_covered_player_never_lowers_a_nearer_players_tier() {
    /// Players the high tier holds before the next drops to medium.
    const HIGH: u64 = actor_animation::AnimationLod::HIGH_CAPACITY as u64;
    const FAR: u64 = HIGH + 1;
    let (assets, artwork) = catalog(Some("query.frame_alpha < 0.75"), true, "Geometry.default");
    // Beside the view ray and 8 to 31 blocks away, where only the tier's size decides.
    let mut stream = crowd_world(
        &assets,
        FAR,
        |id| skin(id, false),
        |id| [3.0, 0.0, -7.6 - id as f32 * 0.35],
    );
    stream.set_actor_camera_position(Vec3::Y.to_array());
    stream.set_actor_camera_rotation([0.0, 180.0]);
    let mut caches = Caches {
        coverage: vec![FAR],
        ..Default::default()
    };
    let mut held = Vec::new();
    for index in 0..8_u64 {
        // Each frame draws the layer the last one hid, so a held pose shows.
        let alpha = if index % 2 == 0 { 0.5 } else { 0.9 };
        caches.animation_lod = Some(actor_animation::AnimationLod::at_fps(
            index,
            FAR as usize,
            120,
        ));
        let (mut sampled, _) = caches.sample(&stream, &artwork, alpha);
        let frame = sampled.render_frame.as_mut().unwrap();
        let work = frame.animation_work();
        assert_eq!(
            (work.high, work.medium),
            (HIGH as usize, 1),
            "frame {index}"
        );
        held.extend((1..=FAR).filter(|&id| frame.layers(id).unwrap().is_empty() != (alpha > 0.75)));
    }
    assert!(!held.is_empty(), "the medium tier skips frames");
    assert!(held.iter().all(|&id| id == FAR), "held {held:?}");
}

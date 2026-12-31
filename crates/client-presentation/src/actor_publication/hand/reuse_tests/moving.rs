use super::*;
use crate::actor_publication::publish_actor_render_frame;
use render_scene::ActorRenderFrame;

/// Draws through the production readiness, admission and scene publication systems.
fn draw(frames: &mut Frames, millis: u64) -> ActorRenderFrame {
    frames.frame(millis, None);
    frames
        .world
        .run_system_cached(publish_actor_render_frame)
        .unwrap();
    frames.world.resource::<ActorRenderFrame>().clone()
}

/// Two standing players one block apart, observed from a fixed camera.
fn crowd() -> (Frames, bevy::prelude::Entity) {
    let mut frames = Frames::with_fixture(fixture_with_clock(None, true));
    super::super::remote_body_tests::spawn_standing_remotes(&mut frames.stream);
    frames.stream.advance_actor_interpolation_ticks(12);
    frames.world.init_resource::<ActorRenderFrame>();
    let camera = frames
        .world
        .query_filtered::<bevy::prelude::Entity, bevy::prelude::With<crate::camera::FlyCamera>>()
        .single(&frames.world)
        .unwrap();
    frames
        .world
        .get_mut::<Transform>(camera)
        .unwrap()
        .translation = bevy::math::Vec3::new(2.5, 65.0, 6.0);
    draw(&mut frames, 0);
    draw(&mut frames, 0);
    (frames, camera)
}

#[test]
fn a_rejected_player_wakes_the_batch_on_reentry() {
    let (mut frames, camera) = crowd();
    // Locate the boundary using the actual fixture's authored bounds.
    let mut x = 2.5;
    for _ in 0..100 {
        x += 0.25;
        frames
            .world
            .get_mut::<Transform>(camera)
            .unwrap()
            .translation
            .x = x;
        if draw(&mut frames, 0).rig.instances.len() == 1 {
            break;
        }
    }
    assert_eq!(draw(&mut frames, 0).rig.instances.len(), 1);
    frames
        .world
        .get_mut::<Transform>(camera)
        .unwrap()
        .translation
        .x += 0.01;
    assert!(draw(&mut frames, 0).retained_clock.is_some());
    frames
        .world
        .get_mut::<Transform>(camera)
        .unwrap()
        .translation
        .x = 2.5;
    let restored = draw(&mut frames, 0);
    assert!(restored.retained_clock.is_none());
    assert_eq!(restored.rig.instances.len(), 2);
}

#[test]
fn moving_draws_match_the_uploaded_basis_and_tick_displacement() {
    let (mut frames, _) = crowd();
    let sequence = frames.stream.committed_sequence() + 1;
    frames
        .stream
        .submit(
            sequence,
            protocol::WorldEvent::Actor(protocol::ActorEvent::Move(protocol::ActorMoveEvent {
                dimension: 0,
                runtime_id: 2,
                position: [Some(2.75), None, None],
                position_origin: protocol::ActorPositionOrigin::NetworkOffset,
                pitch: None,
                yaw: Some(45.0),
                head_yaw: Some(45.0),
                on_ground: Some(true),
                teleported: false,
                force_local_move: false,
                player_mode: None,
                source_tick: None,
                interpolation: protocol::ActorInterpolation {
                    ticks: 3,
                    force_completion: false,
                },
            })),
        )
        .unwrap();
    frames.stream.advance_actor_interpolation_ticks(1);
    let start = draw(&mut frames, 1);
    let held = draw(&mut frames, 1);
    let index = start
        .rig
        .manifest
        .iter()
        .position(|m| m.identity.runtime_id == 2)
        .unwrap();
    let base = start.rig.instances[index];
    let next = held.rig.instances[index];
    let [x, y, z, yaw, anchor] = base.placement_motion;
    assert_ne!(x, 0.0);
    let elapsed = held.retained_clock.unwrap() - anchor;
    let (sin, cos) = (yaw * elapsed).sin_cos();
    let rows = base.world_from_actor;
    let actor = frames.stream.authority().actor(2).unwrap();
    let feet = actor
        .interpolated_position(next.partial_tick)
        .unwrap()
        .into_inner();
    for (axis, delta) in [x, y, z].into_iter().enumerate() {
        assert_eq!(next.world_from_actor[axis][3], feet[axis]);
        assert!((rows[axis][3] + delta * elapsed - feet[axis]).abs() < 1e-5);
        assert!(
            (cos * rows[0][axis] - sin * rows[2][axis] - next.world_from_actor[0][axis]).abs()
                < 1e-5
        );
        assert!(
            (sin * rows[0][axis] + cos * rows[2][axis] - next.world_from_actor[2][axis]).abs()
                < 1e-5
        );
    }
}

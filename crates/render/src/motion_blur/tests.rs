use super::{CameraMotionBlur, graph::*, history::*};
use bevy::prelude::*;

pub(super) fn settings() -> CameraMotionBlur {
    CameraMotionBlur {
        exposure_seconds: 0.01,
        samples: 7,
        reset_epoch: 0,
        delta_seconds: 0.02,
    }
}
fn history(position: Vec3, yaw: f32, epoch: u64) -> CameraHistory {
    let pose = Mat4::from_rotation_translation(Quat::from_rotation_y(yaw), position);
    CameraHistory::new(
        glam::camera::rh::proj::directx::perspective_infinite_reverse(1.2, 2.0, 0.1),
        pose,
        UVec4::new(0, 0, 640, 320),
        epoch,
    )
}

#[test]
fn camera_reanchors_and_invalid_frames_have_zero_strength() {
    let mut previous = history(Vec3::ZERO, 0.0, 0);
    assert_eq!(previous.advance(previous, settings()).strength.x, 0.0);
    assert!(
        previous
            .advance(history(Vec3::X, 0.1, 0), settings())
            .strength
            .x
            > 0.0
    );
    assert_eq!(
        previous
            .advance(history(Vec3::X, 0.2, 1), settings())
            .strength
            .x,
        0.0
    );
    assert!(
        previous
            .advance(history(Vec3::X, 0.3, 1), settings())
            .strength
            .x
            > 0.0
    );
    assert_eq!(
        previous
            .advance(history(Vec3::X * 100.0, 0.3, 1), settings())
            .strength
            .x,
        0.0
    );
    assert_eq!(
        previous
            .advance(history(Vec3::ZERO, 2.0, 1), settings())
            .strength
            .x,
        0.0
    );
    for dt in [0.0, -1.0, f32::NAN, f32::INFINITY, 0.3] {
        let mut previous = history(Vec3::ZERO, 0.0, 0);
        assert_eq!(
            previous
                .advance(
                    history(Vec3::ZERO, 0.1, 0),
                    CameraMotionBlur {
                        delta_seconds: dt,
                        ..settings()
                    }
                )
                .strength
                .x,
            0.0
        );
    }
}

#[test]
fn exposure_uses_real_elapsed_time_and_history_allocates_nothing() {
    let projected_velocity = |dt| {
        let mut previous = history(Vec3::ZERO, 0.0, 0);
        let uniform = previous.advance(
            history(Vec3::X * dt, 0.0, 0),
            CameraMotionBlur {
                delta_seconds: dt,
                ..settings()
            },
        );
        let previous_pixel = uniform
            .previous_clip_from_clip
            .project_point3(Vec3::new(0.0, 0.0, 0.05));
        previous_pixel.x * uniform.strength.x
    };
    assert!((projected_velocity(1.0 / 60.0) - projected_velocity(1.0 / 240.0)).abs() < 0.00001);
    let mut previous = history(Vec3::ZERO, 0.0, 0);
    let current = history(Vec3::X, 0.1, 0);
    let start = test_alloc::thread_allocations();
    std::hint::black_box(previous.advance(current, settings()));
    assert_eq!(test_alloc::thread_allocations(), start);
}

#[test]
fn motion_blur_reprojection_is_independent_of_the_world_origin() {
    let reproject = |origin: Vec3, translation: Vec3| {
        let mut previous = history(origin, 0.1, 0);
        previous
            .advance(history(origin + translation, 0.101, 0), settings())
            .previous_clip_from_clip
            .project_point3(Vec3::new(0.0, 0.0, 0.1))
    };
    for translation in [Vec3::ZERO, Vec3::new(0.125, 0.25, -0.125)] {
        let expected = reproject(Vec3::ZERO, translation);
        for offset in [1_000.0, 10_000.0, 100_000.0, 1_000_000.0, -1_000_000.0] {
            let actual = reproject(Vec3::new(offset, 64.0, offset), translation);
            assert!(
                actual.abs_diff_eq(expected, 0.000001),
                "{offset}: {actual:?} != {expected:?}"
            );
        }
    }
}

/// Far from the origin a slow camera's 32-bit position stands still while its projection moves the
/// eye. It blurs as it does beside the origin, and zooming alone still does not blur.
#[test]
fn an_eye_moving_within_one_rounded_position_blurs_as_it_does_beside_the_origin() {
    let camera = |fov: f32, position: Vec3, remainder: Vec3| {
        let lens = glam::camera::rh::proj::directx::perspective_infinite_reverse(fov, 2.0, 0.1);
        CameraHistory::new(
            lens * Mat4::from_translation(-remainder),
            Mat4::from_translation(position),
            UVec4::new(0, 0, 640, 320),
            0,
        )
    };
    let step = Vec3::new(0.001, 0.0, -0.002);
    let near =
        camera(1.2, Vec3::ZERO, Vec3::ZERO).advance(camera(1.2, step, Vec3::ZERO), settings());
    assert!(near.strength.x > 0.0);
    let far = Vec3::new(150_000.0, 64.0, -150_000.0);
    let remainder = Vec3::new(0.003, 0.0, -0.002);
    let mut previous = camera(1.2, far, remainder);
    let moved = previous.advance(camera(1.2, far, remainder + step), settings());
    assert_eq!(moved.strength, near.strength);
    let pixel = |exposure: ExposureUniform| {
        exposure
            .previous_clip_from_clip
            .project_point3(Vec3::new(0.1, -0.2, 0.05))
    };
    assert!(pixel(moved).abs_diff_eq(pixel(near), 1.0e-6));
    for fov in [1.2, 1.1] {
        let standing = previous.advance(camera(fov, far, remainder + step), settings());
        assert_eq!(standing.strength.x, 0.0, "field of view {fov}");
    }
}

#[test]
fn camera_followed_actor_has_zero_translation_exposure_while_world_geometry_moves() {
    let clip_from_view =
        glam::camera::rh::proj::directx::perspective_infinite_reverse(1.2, 2.0, 0.1);
    let actor_local_point = Vec3::new(0.25, 1.0, -4.0);
    for dt in [1.0 / 60.0, 1.0 / 240.0] {
        let translation = Vec3::new(12.0, 8.0, -6.0) * dt;
        let mut previous = history(Vec3::ZERO, 0.0, 0);
        let current = history(translation, 0.0, 0);
        let mut actors = super::actor_history::ActorHistory::default();
        let actor_position = Vec3::new(0.0, 0.0, -4.0);
        actors.advance(
            &super::actor_history::tests::frame(actor_position, [0.0, 0.0, 1.0]),
            previous,
            previous,
            false,
        );
        actors.advance(
            &super::actor_history::tests::frame(actor_position + translation, [0.0, 0.0, 1.0]),
            previous,
            current,
            true,
        );
        let uniform = previous.advance(
            current,
            CameraMotionBlur {
                delta_seconds: dt,
                ..settings()
            },
        );
        // The actor and camera translate together, leaving the actor's pixel unchanged.
        let current_actor_clip = clip_from_view.project_point3(actor_local_point);
        let actual_previous_actor_clip = super::actor_history::tests::previous_point(
            &actors,
            0,
            actor_local_point - actor_position,
        );
        // A stationary world point does move relative to the translated camera.
        let current_world_clip = clip_from_view.project_point3(actor_local_point - translation);
        let previous_world_clip = uniform
            .previous_clip_from_clip
            .project_point3(current_world_clip);
        assert!(previous_world_clip.abs_diff_eq(current_actor_clip, 0.00001));
        assert!(!previous_world_clip.abs_diff_eq(current_world_clip, 0.00001));
        assert!(
            actual_previous_actor_clip.abs_diff_eq(current_actor_clip, 0.00001),
            "camera-followed actor received world translation exposure at dt={dt}: {actual_previous_actor_clip:?} != {current_actor_clip:?}"
        );
    }
}

#[test]
fn disabled_or_unprepared_exposure_encodes_nothing_across_toggles() {
    let mut world = crate::render_test_support::empty_render_world();
    crate::ui_render::install_overlay_graph(&mut world);
    for enabled in [false, true, true, false, false] {
        configure_graph(&mut world, enabled);
        let before = test_alloc::thread_allocations();
        configure_graph(&mut world, enabled);
        assert_eq!(before, test_alloc::thread_allocations());
        crate::render_test_support::assert_empty_render(&mut world);
    }
}

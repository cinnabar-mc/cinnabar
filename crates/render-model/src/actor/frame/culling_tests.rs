use super::{actor_bounds_are_visible, intersects_clip};
use crate::{ActorCullView, MAX_ACTOR_RENDER_DISTANCE_BLOCKS};
use assets::SkinGeometryBounds;
use glam::{Vec3, Vec4};

#[test]
fn visible_boxes_stop_projecting_as_soon_as_no_plane_can_reject_them() {
    let inside = Vec4::new(0.0, 0.0, 0.5, 1.0);
    let mut projected = 0;
    assert!(intersects_clip(
        [inside; 8].into_iter().inspect(|_| projected += 1)
    ));
    assert_eq!(projected, 1);

    // The box spans the view even though every corner is beyond a side plane.
    let mut crossing = [inside; 8];
    for (i, corner) in crossing.iter_mut().enumerate() {
        corner.x = if i & 1 == 0 { -2.0 } else { 2.0 };
    }
    projected = 0;
    assert!(intersects_clip(
        crossing.into_iter().inspect(|_| projected += 1)
    ));
    assert_eq!(projected, 2);
}

/// Compare against the full seven scalar plane tests, including their exact edge rules.
fn reference_visibility(corners: &[Vec4; 8]) -> bool {
    !corners.iter().all(|p| p.x < -p.w)
        && !corners.iter().all(|p| p.x > p.w)
        && !corners.iter().all(|p| p.y < -p.w)
        && !corners.iter().all(|p| p.y > p.w)
        && !corners.iter().all(|p| p.z < 0.0)
        && !corners.iter().all(|p| p.z > p.w)
        && !corners.iter().all(|p| p.w <= 0.0)
}

#[test]
fn clip_rejection_matches_all_corners_across_edges_and_scales() {
    for value in [-1.0, 0.0, 1.0, f32::NAN] {
        for axis in 0..4 {
            for edge in [value.next_down(), value, value.next_up()] {
                let mut point = Vec4::W;
                point[axis] = edge;
                let corners = [point; 8];
                assert_eq!(
                    intersects_clip(corners.into_iter()),
                    reference_visibility(&corners)
                );
            }
        }
    }
    let view = view(Vec3::Y, Vec3::new(0.6, 0.0, -0.8));
    let bounds = SkinGeometryBounds::default();
    for scale in [0.5, 1.0, 4.0] {
        for x in -12..=12 {
            for z in [-8.0, -1.0, 0.0, 4.0] {
                let feet = [x as f32, 0.0, z];
                let (low, high) = bounds.at(feet, scale);
                let corners = std::array::from_fn(|i| {
                    let point = std::array::from_fn(|axis| {
                        if i & (1 << axis) == 0 {
                            low[axis]
                        } else {
                            high[axis]
                        }
                    });
                    view.clip_from_world * Vec3::from_array(point).extend(1.0)
                });
                let contains_camera = (0..3).all(|i| {
                    low[i] <= view.camera_position[i] && view.camera_position[i] <= high[i]
                });
                assert_eq!(
                    actor_bounds_are_visible(feet, scale, bounds, Some(view)),
                    contains_camera || reference_visibility(&corners),
                    "feet={feet:?} scale={scale}"
                );
            }
        }
    }
}

/// Builds the game's reverse-Z perspective at a representative 60-degree FOV.
fn view(camera: Vec3, forward: Vec3) -> ActorCullView {
    let up = if forward.y.abs() > 0.99 {
        Vec3::Z
    } else {
        Vec3::Y
    };
    ActorCullView {
        clip_from_world: glam::camera::rh::proj::directx::perspective_infinite_reverse(
            60_f32.to_radians(),
            16.0 / 9.0,
            render_api::CAMERA_NEAR_PLANE_BLOCKS,
        ) * glam::camera::rh::view::look_to_mat4(camera, forward, up),
        camera_position: camera,
        max_distance: MAX_ACTOR_RENDER_DISTANCE_BLOCKS,
    }
}

#[test]
fn a_player_box_containing_the_camera_stays_visible_in_every_direction() {
    let bounds = SkinGeometryBounds {
        center: [0.0, 0.9, 0.0],
        half_extents: [0.3, 0.9, 0.3],
    };
    for camera in [
        Vec3::new(0.0, 1.62, 0.0),
        Vec3::new(0.29, 1.62, 0.29),
        Vec3::new(-0.29, 1.62, -0.29),
        Vec3::new(0.0, 1.79, 0.0),
        Vec3::new(0.0, 0.01, 0.0),
    ] {
        for forward in [
            Vec3::X,
            Vec3::NEG_X,
            Vec3::Y,
            Vec3::NEG_Y,
            Vec3::Z,
            Vec3::NEG_Z,
        ] {
            assert!(
                actor_bounds_are_visible([0.0; 3], 1.0, bounds, Some(view(camera, forward))),
                "camera={camera:?} forward={forward:?}"
            );
        }
    }
}

#[test]
fn camera_containment_uses_the_positioned_and_scaled_authored_box() {
    let feet = [12.0, 64.0, -8.0];
    let bounds = SkinGeometryBounds {
        center: [1.0, 0.5, -1.0],
        half_extents: [0.2, 0.3, 0.2],
    };
    let (_, high) = bounds.at(feet, 3.0);
    let camera = Vec3::from_array(high) - Vec3::splat(0.01);
    for forward in [Vec3::X, Vec3::Y, Vec3::Z] {
        assert!(actor_bounds_are_visible(
            feet,
            3.0,
            bounds,
            Some(view(camera, forward))
        ));
    }
}

#[test]
fn camera_containment_preserves_frustum_near_plane_and_distance_rejection() {
    let camera = Vec3::new(0.0, 1.0, 0.0);
    let view = view(camera, Vec3::NEG_Z);
    for feet in [
        [0.0, 0.0, 4.0],
        [20.0, 0.0, -4.0],
        [-20.0, 0.0, -4.0],
        [0.0, 20.0, -4.0],
        [0.0, -20.0, -4.0],
        [0.0, 0.0, -MAX_ACTOR_RENDER_DISTANCE_BLOCKS - 1.0],
    ] {
        assert!(
            !actor_bounds_are_visible(feet, 1.0, Default::default(), Some(view)),
            "{feet:?}"
        );
    }
    assert!(actor_bounds_are_visible(
        [0.0, 0.0, -4.0],
        1.0,
        Default::default(),
        Some(view)
    ));
    let tiny = SkinGeometryBounds {
        center: [0.0; 3],
        half_extents: [0.001; 3],
    };
    let before_near =
        (camera + Vec3::NEG_Z * render_api::CAMERA_NEAR_PLANE_BLOCKS * 0.5).to_array();
    assert!(!actor_bounds_are_visible(
        before_near,
        1.0,
        tiny,
        Some(view)
    ));
    let containing = SkinGeometryBounds {
        center: [0.0; 3],
        half_extents: [2.0; 3],
    };
    assert!(!actor_bounds_are_visible(
        [1.0, 0.0, 0.0],
        1.0,
        containing,
        Some(ActorCullView {
            max_distance: 0.5,
            ..view
        })
    ));
}

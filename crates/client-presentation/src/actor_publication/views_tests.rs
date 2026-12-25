use bevy::prelude::{PerspectiveProjection, Projection, Transform, Vec3};

#[test]
fn a_camera_inside_authored_bounds_keeps_the_actor_animating_and_drawing() {
    let bounds = assets::SkinGeometryBounds {
        center: [0.0, 0.9, 0.0],
        half_extents: [0.3, 0.9, 0.3],
    };
    let projection = Projection::Perspective(PerspectiveProjection {
        fov: crate::camera::projection_fov_radians(
            ui::UserSettings::default().video.horizontal_fov_degrees,
        ),
        aspect_ratio: 16.0 / 9.0,
        near: render_api::CAMERA_NEAR_PLANE_BLOCKS,
        ..Default::default()
    });
    for position in [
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
            let up = if forward.y.abs() > 0.99 {
                Vec3::Z
            } else {
                Vec3::Y
            };
            let camera = Transform::from_translation(position).looking_to(forward, up);
            let animation = super::animation_view(&camera, &projection).unwrap();
            let cull = render_model::ActorCullView {
                clip_from_world: projection.get_clip_from_view() * camera.to_matrix().inverse(),
                camera_position: position,
                max_distance: render_model::MAX_ACTOR_RENDER_DISTANCE_BLOCKS,
            };
            assert!(render_model::actor_bounds_are_visible(
                [0.0; 3],
                1.0,
                bounds,
                Some(cull)
            ));
            assert!(animation.admits([0.0; 3], 1.0, true, bounds));
        }
    }
}

/// A close item's initial orientation follows the temporary view and stays captured after release.
#[test]
fn close_item_capture_uses_presented_heading_and_keeps_it_after_release() {
    use bevy::math::Quat;
    let view = crate::local_player::LocalViewPose::default();
    let aim = view.rotation();
    let mut settings = crate::camera::CameraSettingsAuthority::default();
    let capture = |settings: &crate::camera::CameraSettingsAuthority| {
        render_model::DroppedItemSpawnPose::new(
            [0.1, 0., 0.],
            Some(super::dropped_item_camera(
                [0.; 3],
                view.camera_rotation(settings),
            )),
        )
    };
    let forward = capture(&settings);
    settings.set_view_yaw_offset(Some(90.));
    let turned = capture(&settings);
    let expected = Quat::from_rotation_y(forward.yaw(0.) + std::f32::consts::FRAC_PI_2);
    assert!(Quat::from_rotation_y(turned.yaw(0.)).abs_diff_eq(expected, 1e-5));
    settings.set_view_yaw_offset(None);
    assert_eq!(capture(&settings), forward);
    assert!(Quat::from_rotation_y(turned.yaw(0.)).abs_diff_eq(expected, 1e-5));
    assert_eq!(view.rotation(), aim);
}

/// An unchanged camera reuses its animation view, and a moved or reshaped camera rebuilds it.
#[test]
fn animation_view_memo_follows_the_camera() {
    let mut memo = super::AnimationViewMemo::default();
    let projection = Projection::Perspective(bevy::prelude::PerspectiveProjection::default());
    let mut transform = bevy::prelude::Transform::from_xyz(1.0, 65.0, 2.0);
    let fresh = |transform: &bevy::prelude::Transform, projection: &Projection| {
        format!("{:?}", super::animation_view(transform, projection))
    };
    for _ in 0..2 {
        assert_eq!(
            format!("{:?}", memo.view(&transform, &projection)),
            fresh(&transform, &projection)
        );
    }
    transform.rotate_y(0.5);
    assert_eq!(
        format!("{:?}", memo.view(&transform, &projection)),
        fresh(&transform, &projection)
    );
    let mut wide = bevy::prelude::PerspectiveProjection::default();
    wide.fov *= 1.5;
    let wide = Projection::Perspective(wide);
    assert_ne!(fresh(&transform, &wide), fresh(&transform, &projection));
    assert_eq!(
        format!("{:?}", memo.view(&transform, &wide)),
        fresh(&transform, &wide)
    );
}

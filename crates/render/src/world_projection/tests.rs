use super::*;
use bevy::{
    math::{DMat4, DVec3},
    prelude::*,
    render::{MainWorld, view::RetainedViewEntity},
};

const HEIGHT_PIXELS: f64 = 2160.0;

fn projection() -> Mat4 {
    glam::camera::rh::proj::directx::perspective_infinite_reverse(
        70f32.to_radians(),
        16.0 / 9.0,
        render_api::CAMERA_NEAR_PLANE_BLOCKS,
    )
}

/// Extracts one camera at `exact` and prepares its view as a frame does.
fn drawn_view(exact: DVec3, rotation: Quat, camera: impl Bundle) -> ExtractedView {
    let transform =
        GlobalTransform::from(Transform::from_translation(exact.as_vec3()).with_rotation(rotation));
    let mut render = World::new();
    let entity = render
        .spawn(ExtractedView {
            retained_view_entity: RetainedViewEntity::new(Entity::PLACEHOLDER.into(), None, 0),
            clip_from_view: projection(),
            world_from_view: transform,
            clip_from_world: None,
            target_format: render_scene::SCENE_COLOR_FORMAT,
            viewport: UVec4::new(0, 0, 3840, 2160),
            color_grading: default(),
            invert_culling: false,
        })
        .id();
    let mut main = MainWorld::default();
    main.spawn((
        Camera3d::default(),
        transform,
        camera,
        RenderEntity::from(entity),
    ));
    render.insert_resource(main);
    let mut frame = Schedule::default();
    frame.add_systems((extract_remainders, offset_eyes).chain());
    frame.run(&mut render);
    render.entity_mut(entity).take::<ExtractedView>().unwrap()
}

/// Where the shared shader function puts a world point, in pixels from the picture's centre.
fn drawn_pixels(view: &ExtractedView, point: Vec3) -> DVec3 {
    let clip_from_world = view.clip_from_view * view.world_from_view.to_matrix().inverse();
    let offset = point - view.world_from_view.translation();
    let clip = clip_from_world * offset.extend(0.0) + view.clip_from_view.w_axis;
    pixels(clip.as_dvec4())
}

fn pixels(clip: bevy::math::DVec4) -> DVec3 {
    DVec3::new(clip.x * 16.0 / 9.0, clip.y, 0.0) / clip.w * HEIGHT_PIXELS / 2.0
}

/// A camera walking in steps finer than its 32-bit transform holds still moves smoothly: every
/// frame shows the ground where a camera at the exact position sees it.
#[test]
fn a_walking_camera_far_from_the_origin_draws_from_its_exact_position() {
    for far in [100_000.0, 150_000.0] {
        let rotation = Quat::from_euler(EulerRot::YXZ, 0.7, -0.6, 0.0);
        let ground = Vec3::new(far as f32 + 3.0, 60.0, -far as f32 - 3.0);
        let mut rounded_error: f64 = 0.0;
        for frame in 0..90 {
            let walked = f64::from(frame) * 4.317 / 90.0;
            let exact = DVec3::new(far + walked * 0.6, 64.62, -far + walked * 0.8);
            let truth = projection().as_dmat4()
                * DMat4::from_quat(rotation.as_dquat().inverse())
                * (ground.as_dvec3() - exact).extend(1.0);
            let error = |remainder| {
                let view = drawn_view(exact, rotation, remainder);
                assert_eq!(view.world_from_view.translation(), exact.as_vec3());
                drawn_pixels(&view, ground).distance(pixels(truth))
            };
            let drawn = error(CameraPositionRemainder::new(exact, exact.as_vec3()));
            assert!(drawn < 0.01, "frame {frame} at {far}: {drawn} px off");
            rounded_error = rounded_error.max(error(CameraPositionRemainder::default()));
        }
        assert!(
            rounded_error > 1.0,
            "the rounded transform alone must be visibly off, {rounded_error} px"
        );
    }
}

/// The pack reprojects its history with the rounded position it is given.
#[test]
fn a_shader_pack_camera_keeps_the_rounded_eye() {
    let exact = DVec3::new(150_000.005, 64.62, -150_000.005);
    let remainder = CameraPositionRemainder::new(exact, exact.as_vec3());
    let native = drawn_view(exact, Quat::IDENTITY, remainder);
    let pack = drawn_view(exact, Quat::IDENTITY, (remainder, ShaderPackRendering));
    assert_ne!(native.clip_from_view, projection());
    assert_eq!(pack.clip_from_view, projection());
}

#[test]
fn repeated_replay_projects_from_the_new_eye_without_accumulating_offsets() {
    use bevy::render::pipelined_rendering::FastRenderFrame;
    let mut world = World::new();
    let mut view = drawn_view(
        DVec3::ZERO,
        Quat::IDENTITY,
        CameraPositionRemainder::default(),
    );
    view.clip_from_view = projection();
    let entity = world
        .spawn((
            view,
            EyeRemainder(Vec3::Y * 0.001, Some(256.), false),
            Frustum::default(),
        ))
        .id();
    let mut schedule = Schedule::default();
    schedule.add_systems(offset_eyes);
    schedule.run(&mut world);
    let patch = crate::fast_replay::tests::patch();
    world.insert_resource(patch);
    world.insert_resource(FastRenderFrame(true));
    let mut expected = drawn_view(
        patch.camera_translation.as_dvec3() + patch.camera_remainder.as_dvec3(),
        patch.camera_rotation,
        CameraPositionRemainder::new(
            patch.camera_translation.as_dvec3() + patch.camera_remainder.as_dvec3(),
            patch.camera_translation,
        ),
    );
    expected.clip_from_world =
        Some(expected.clip_from_view * expected.world_from_view.to_matrix().inverse());
    for _ in 0..3 {
        schedule.run(&mut world);
        let actual = world.get::<ExtractedView>(entity).unwrap();
        assert_eq!(actual.world_from_view, expected.world_from_view);
        assert_eq!(actual.clip_from_view, expected.clip_from_view);
        assert_eq!(actual.clip_from_world, expected.clip_from_world);
        let far = world.get::<Frustum>(entity).unwrap().half_spaces[ViewFrustum::FAR_PLANE_IDX];
        assert!((far.normal_d().dot(patch.camera_translation.extend(1.0)) - 256.).abs() < 0.05);
    }
}

use super::*;

/// The dialogue's text sits to the viewer's right, so its turn must bring the face that way.
#[test]
fn a_positive_yaw_turns_the_face_to_the_viewers_right() {
    let view = view(&Placement {
        feet: [0.0; 2],
        block: [1.0; 3],
        rotate: [0.0, 30.0, 0.0],
    });
    let face = view.transform_vector3(Vec3::NEG_Z);
    let expected = Vec3::new(0.5, 0.0, 0.75_f32.sqrt());
    assert!((face - expected).length() < 1.0e-5, "{face} vs {expected}");
    assert!((view.transform_vector3(Vec3::Y) - Vec3::Y).length() < 1.0e-5);
}

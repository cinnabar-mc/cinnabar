use super::*;

#[test]
fn quads_in_the_emitter_planes_keep_their_texture_upright() {
    let view = tests::view();
    let emitter = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    for (facing, right, up) in [
        (Facing::EmitterTransformXy, [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
        (
            Facing::EmitterTransformXz,
            [1.0, 0.0, 0.0],
            [0.0, 0.0, -1.0],
        ),
        (
            Facing::EmitterTransformYz,
            [0.0, 0.0, -1.0],
            [0.0, 1.0, 0.0],
        ),
    ] {
        assert_eq!(
            basis_for(facing, &view, &emitter, [0.0, 0.0, -5.0], None),
            (right, up),
            "{facing:?}"
        );
    }
}

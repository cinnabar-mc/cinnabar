use super::*;

/// The turned emitter shares no axis with the world, so world-fixed axes fail it.
#[test]
fn quads_in_the_emitter_planes_keep_their_texture_upright() {
    let view = tests::view();
    let level = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    let turned = [[0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]];
    for (emitter, facing, right, up) in [
        (
            level,
            Facing::EmitterTransformXy,
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
        ),
        (
            level,
            Facing::EmitterTransformXz,
            [1.0, 0.0, 0.0],
            [0.0, 0.0, -1.0],
        ),
        (
            level,
            Facing::EmitterTransformYz,
            [0.0, 0.0, -1.0],
            [0.0, 1.0, 0.0],
        ),
        (
            turned,
            Facing::EmitterTransformXy,
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
        ),
        (
            turned,
            Facing::EmitterTransformXz,
            [0.0, 1.0, 0.0],
            [-1.0, 0.0, 0.0],
        ),
        (
            turned,
            Facing::EmitterTransformYz,
            [-1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
        ),
    ] {
        assert_eq!(
            basis_for(facing, &view, &emitter, [0.0, 0.0, -5.0], None),
            (right, up),
            "{facing:?} from {emitter:?}"
        );
    }
}

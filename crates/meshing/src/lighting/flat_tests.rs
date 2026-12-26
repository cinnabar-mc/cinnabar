use super::*;

/// Reports distinct own and outward light and counts all work needed for a flat face.
struct FlatInputs {
    samples: Cell<usize>,
}

impl LightingInputs for FlatInputs {
    fn smooth_lighting(&self) -> bool {
        false
    }

    fn occludes(&self, _: [i32; 3]) -> bool {
        panic!("flat lighting must not gather AO neighbours")
    }

    fn sample(&self, coordinate: [i32; 3]) -> MeshLightSample {
        self.samples.set(self.samples.get() + 1);
        let level = if coordinate == [0; 3] { 3 } else { 12 };
        MeshLightSample::try_new(level, 7).unwrap()
    }
}

#[test]
fn flat_lighting_samples_once_without_ao_and_preserves_emission() {
    for face in Face::ALL {
        let (normal, _, _) = face_basis(face);
        let axis = normal.iter().position(|&value| value != 0).unwrap();
        for boundary in [false, true] {
            let mut positions = [[128; 3]; 4];
            if boundary {
                for position in &mut positions {
                    position[axis] = if normal[axis] < 0 { 0 } else { 256 };
                }
            }
            for emitting in [false, true] {
                let inputs = FlatInputs {
                    samples: Cell::new(0),
                };
                let actual = bake_quad_with(
                    &inputs,
                    [0; 3],
                    face,
                    positions,
                    QuadLightingPath::Template,
                    emitting,
                );
                let expected =
                    pack_sample(if boundary { 12 } else { 3 }, 7, 0) | (u16::from(emitting) << 11);
                assert_eq!(
                    actual.samples(),
                    [expected; 4],
                    "{face:?}, boundary={boundary}"
                );
                assert_eq!(inputs.samples.get(), 1);
            }
        }
    }
}

#[test]
fn flat_positive_faces_beyond_unit_bounds_keep_the_own_cell_light() {
    for face in [Face::PositiveX, Face::PositiveY, Face::PositiveZ] {
        let (normal, _, _) = face_basis(face);
        let axis = normal.iter().position(|&value| value != 0).unwrap();
        let mut positions = [[128; 3]; 4];
        for position in &mut positions {
            position[axis] = 288;
        }
        let inputs = FlatInputs {
            samples: Cell::new(0),
        };
        let actual = bake_quad_with(
            &inputs,
            [0; 3],
            face,
            positions,
            QuadLightingPath::Template,
            false,
        );
        assert_eq!(actual.samples(), [pack_sample(3, 7, 0); 4]);
        assert_eq!(inputs.samples.get(), 1);
    }
}

#[test]
fn emitting_cube_faces_keep_their_light_against_the_ground() {
    struct Ground;

    impl LightingInputs for Ground {
        fn occludes(&self, [_, y, _]: [i32; 3]) -> bool {
            y < 0
        }

        fn sample(&self, _: [i32; 3]) -> MeshLightSample {
            MeshLightSample::try_new(4, 9).unwrap()
        }
    }

    let face = Face::PositiveZ;
    let positions = cube_face_positions(face);
    let ordinary = bake_quad(&Ground, [0; 3], face, positions, false);
    let emitting = bake_quad(&Ground, [0; 3], face, positions, true);
    for ((position, shaded), lit) in positions
        .into_iter()
        .zip(ordinary.samples())
        .zip(emitting.samples())
    {
        let ao = if position[1] == 0 { 2 } else { 0 };
        assert_eq!(shaded, pack_sample(4, 9, ao));
        assert_eq!(lit, pack_sample(4, 9, 0) | (1 << 11));
    }
}

#[test]
fn emitting_cube_keeps_corner_light_around_a_dark_outward_cell() {
    struct LampBehindGlass;

    impl LightingInputs for LampBehindGlass {
        fn occludes(&self, coordinate: [i32; 3]) -> bool {
            coordinate == [0; 3] || coordinate[1] < 0
        }

        fn sample(&self, coordinate: [i32; 3]) -> MeshLightSample {
            let (block, sky) = match coordinate {
                [0, 0, 0] => (15, 0),
                [-1, 0, 1] => (13, 2),
                [1, 0, 1] => (12, 3),
                [0, 1, 1] => (11, 4),
                _ => (0, 0),
            };
            MeshLightSample::try_new(block, sky).unwrap()
        }
    }

    let face = Face::PositiveZ;
    let baked = bake_quad(
        &LampBehindGlass,
        [0; 3],
        face,
        cube_face_positions(face),
        true,
    );
    assert_eq!(
        baked.samples(),
        [(13, 2), (12, 3), (12, 4), (13, 4)]
            .map(|(block, sky)| pack_sample(block, sky, 0) | (1 << 11))
    );
}

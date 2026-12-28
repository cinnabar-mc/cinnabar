use super::*;
use assets::{EntityGeometryFaceUvs, EntityGeometryScalar};

fn scalar(value: f32) -> EntityGeometryScalar {
    EntityGeometryScalar::new(value).unwrap()
}

fn authored_face(uv_size: Option<[f32; 2]>) -> EntityGeometryFaceUv {
    EntityGeometryFaceUv {
        uv_rotation: Default::default(),
        uv: [scalar(0.0); 2],
        uv_size: uv_size.map(|size| size.map(scalar)),
    }
}

fn empty_faces() -> EntityGeometryFaceUvs {
    EntityGeometryFaceUvs {
        north: None,
        south: None,
        east: None,
        west: None,
        up: None,
        down: None,
    }
}

#[test]
fn a_cube_without_faces_adds_no_vertices() {
    let cube = EntityGeometryCube {
        origin: [scalar(0.0); 3],
        size: [8.0, 8.0, 8.0].map(scalar),
        pivot: [scalar(0.0); 3],
        rotation: [scalar(0.0); 3],
        uv: EntityGeometryUv::Faces(empty_faces()),
        inflate: scalar(0.0),
        mirror: false,
    };
    let mut vertices = Vec::new();
    append_entity_cube_vertices(&mut vertices, &cube, 0, (8, 8), false, 0.0).unwrap();
    assert!(vertices.is_empty());
}

#[test]
fn missing_per_face_uv_sizes_use_the_native_face_dimensions_without_rounding() {
    let face = Some(authored_face(None));
    let uv = EntityGeometryUv::Faces(EntityGeometryFaceUvs {
        north: face.clone(),
        south: face.clone(),
        east: face.clone(),
        west: face.clone(),
        up: face.clone(),
        down: face,
    });
    let cube = EntityGeometryCube {
        origin: [scalar(0.0); 3],
        size: [2.5, 3.75, 4.25].map(scalar),
        pivot: [scalar(0.0); 3],
        rotation: [scalar(0.0); 3],
        uv,
        inflate: scalar(0.0),
        mirror: false,
    };
    let quads = entity_face_uvs(&cube, (32, 64)).unwrap();
    for (quad, dimensions) in quads.into_iter().zip([
        [2.5, 3.75],
        [2.5, 3.75],
        [4.25, 3.75],
        [4.25, 3.75],
        [2.5, 4.25],
        [2.5, 4.25],
    ]) {
        assert_eq!(
            quad.unwrap()[2],
            [dimensions[0] / 32.0, dimensions[1] / 64.0]
        );
    }
}

#[test]
fn explicit_signed_uv_size_overrides_the_native_face_dimensions() {
    let quad = face_uv_quad(
        Some(&authored_face(Some([-6.0, 7.0]))),
        [2.0, 3.0],
        &|origin, dimensions| [origin, dimensions, origin, dimensions],
    )
    .unwrap();
    assert_eq!(quad[1], [-6.0, 7.0]);
}

#[test]
fn overflowing_face_uvs_clip_corners_before_surface_interpolation() {
    let cube = EntityGeometryCube {
        origin: [scalar(0.0); 3],
        size: [20.0, 7.0, 0.0].map(scalar),
        pivot: [scalar(0.0); 3],
        rotation: [scalar(0.0); 3],
        uv: EntityGeometryUv::Faces(EntityGeometryFaceUvs {
            north: Some(authored_face(Some([32.0, 8.0]))),
            ..empty_faces()
        }),
        inflate: scalar(0.0),
        mirror: false,
    };
    let mut vertices = Vec::new();
    append_entity_cube_vertices(&mut vertices, &cube, 0, (20, 8), false, 0.0).unwrap();
    assert_eq!(vertices.len(), 6);
    assert!(vertices.iter().all(|vertex| vertex.back_uv == vertex.uv));
    let face = entity_face_uvs(&cube, (20, 8)).unwrap()[0].unwrap();
    assert_eq!(face, [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]);

    // The top row stays inside the image until its far corner. Clamping the
    // interpolated value instead reaches the transparent edge too early.
    let sample_u = |amount: f32| face[0][0] + amount * (face[1][0] - face[0][0]);
    let top_row = [false, true, true, true, true, true, true, false];
    let covered = |u: f32| top_row[((u * top_row.len() as f32) as usize).min(top_row.len() - 1)];
    assert!(covered(sample_u(0.25)));
    assert!(covered(sample_u(0.75)));
    assert!(!covered(sample_u(1.0)));
}

#[test]
fn clipped_face_uvs_preserve_signed_flips_on_both_sides() {
    let cube = EntityGeometryCube {
        origin: [scalar(0.0); 3],
        size: [4.0, 4.0, 0.0].map(scalar),
        pivot: [scalar(0.0); 3],
        rotation: [scalar(0.0); 3],
        uv: EntityGeometryUv::Faces(EntityGeometryFaceUvs {
            north: Some(EntityGeometryFaceUv {
                uv_rotation: Default::default(),
                uv: [20.0, -4.0].map(scalar),
                uv_size: Some([-24.0, 24.0].map(scalar)),
            }),
            ..empty_faces()
        }),
        inflate: scalar(0.0),
        mirror: false,
    };
    assert_eq!(
        entity_face_uvs(&cube, (16, 16)).unwrap()[0].unwrap(),
        [[1.0, 0.0], [0.0, 0.0], [0.0, 1.0], [1.0, 1.0]]
    );
    let mut vertices = Vec::new();
    append_entity_cube_vertices(&mut vertices, &cube, 0, (16, 16), false, 0.0).unwrap();
    assert!(vertices.iter().all(|vertex| {
        vertex.back_uv == vertex.uv
            && vertex
                .uv
                .into_iter()
                .all(|value| (0.0..=1.0).contains(&value))
    }));
}

#[test]
fn box_uvs_clip_corners_without_changing_face_geometry() {
    let mut cube = EntityGeometryCube {
        origin: [scalar(0.0); 3],
        size: [4.0, 4.0, 4.0].map(scalar),
        pivot: [scalar(0.0); 3],
        rotation: [scalar(0.0); 3],
        uv: EntityGeometryUv::Box([0.0, 0.0].map(scalar)),
        inflate: scalar(0.0),
        mirror: false,
    };
    let mut ordinary = Vec::new();
    append_entity_cube_vertices(&mut ordinary, &cube, 0, (16, 16), false, 0.0).unwrap();
    cube.uv = EntityGeometryUv::Box([12.0, -8.0].map(scalar));
    let mut clipped = Vec::new();
    append_entity_cube_vertices(&mut clipped, &cube, 0, (16, 16), false, 0.0).unwrap();
    assert_eq!(ordinary.len(), clipped.len());
    for (ordinary, clipped) in ordinary.iter().zip(&clipped) {
        assert_eq!(ordinary.position, clipped.position);
        assert_eq!(ordinary.normal, clipped.normal);
        assert_eq!(clipped.back_uv, clipped.uv);
        assert!(
            clipped
                .uv
                .into_iter()
                .all(|value| (0.0..=1.0).contains(&value))
        );
    }
    assert!(clipped.iter().any(|vertex| vertex.uv[0] == 1.0));
    assert!(clipped.iter().any(|vertex| vertex.uv[1] == 0.0));
}

#[test]
fn box_uv_planes_keep_matching_v_coordinates_on_their_opposing_faces() {
    for (cube_mirror, bone_mirror) in [(false, false), (true, false), (false, true)] {
        let cube = EntityGeometryCube {
            origin: [scalar(0.0); 3],
            size: [2.0, 0.0, 3.0].map(scalar),
            pivot: [scalar(0.0); 3],
            rotation: [scalar(0.0); 3],
            uv: EntityGeometryUv::Box([2.0, 7.0].map(scalar)),
            inflate: scalar(0.0),
            mirror: cube_mirror,
        };
        let mut vertices = Vec::new();
        append_entity_cube_vertices(&mut vertices, &cube, 0, (16, 16), bone_mirror, 0.0).unwrap();
        assert_eq!(vertices.len(), 12);
        let (down, up) = vertices.split_at(6);
        for vertex in up {
            let opposing = down
                .iter()
                .find(|opposing| opposing.position == vertex.position)
                .expect("both authored faces cover the same physical plane");
            assert_eq!(vertex.uv[1], opposing.uv[1]);
            assert_eq!(opposing.uv[0] - vertex.uv[0], cube.size[0].get() / 16.0);
            assert_eq!(opposing.normal, vertex.normal.map(|axis| -axis));
        }
    }
}

#[test]
fn vanilla_arrow_planes_sample_the_whole_shaft_and_end_cap() {
    // Pinned arrow.geo.json: two crossed 16×5 shaft quads and one 5×5 south cap.
    for (size, faces, maximum) in [
        (
            [0.0, 5.0, 16.0],
            EntityGeometryFaceUvs {
                east: Some(authored_face(None)),
                ..empty_faces()
            },
            [16.0, 5.0],
        ),
        (
            [5.0, 5.0, 0.0],
            EntityGeometryFaceUvs {
                south: Some(EntityGeometryFaceUv {
                    uv_rotation: Default::default(),
                    uv: [scalar(0.0), scalar(5.0)],
                    uv_size: None,
                }),
                ..empty_faces()
            },
            [5.0, 10.0],
        ),
    ] {
        let cube = EntityGeometryCube {
            origin: [scalar(0.0); 3],
            size: size.map(scalar),
            pivot: [scalar(0.0); 3],
            rotation: [scalar(0.0); 3],
            uv: EntityGeometryUv::Faces(faces),
            inflate: scalar(0.0),
            mirror: false,
        };
        let mut vertices = Vec::new();
        append_entity_cube_vertices(&mut vertices, &cube, 0, (32, 32), false, 0.0).unwrap();
        assert_eq!(vertices.len(), 6);
        assert!(vertices.iter().all(|vertex| vertex.back_uv == vertex.uv));
        let actual = vertices.iter().fold([0.0_f32; 2], |maximum, vertex| {
            [
                maximum[0].max(vertex.uv[0] * 32.0),
                maximum[1].max(vertex.uv[1] * 32.0),
            ]
        });
        assert_eq!(actual, maximum);
    }
}

#[test]
fn native_nocull_samples_the_authored_face_uv_from_both_sides() {
    let cube = EntityGeometryCube {
        origin: [scalar(0.0); 3],
        size: [0.0, 5.0, 16.0].map(scalar),
        pivot: [scalar(0.0); 3],
        rotation: [scalar(0.0); 3],
        uv: EntityGeometryUv::Faces(EntityGeometryFaceUvs {
            east: Some(authored_face(None)),
            ..empty_faces()
        }),
        inflate: scalar(0.0),
        mirror: false,
    };
    let mut vertices = Vec::new();
    append_entity_cube_vertices(&mut vertices, &cube, 0, (32, 32), false, 0.0).unwrap();
    assert_eq!(
        vertices.len(),
        6,
        "only the authored arrow shaft face exists"
    );
    assert!(vertices.iter().all(|vertex| vertex.back_uv == vertex.uv));
    assert_eq!(vertices[0].normal, [1.0, 0.0, 0.0]);
}

// A material that skips the depth test shows whichever overlapping face draws last. Vanilla
// draws a cube's down face, then its up face, then its east and west faces: a thin tracer cube
// seen from above reads as its up face, and one seen from the side as that side face.
#[test]
fn a_cube_draws_down_then_up_then_its_side_faces() {
    let cube = EntityGeometryCube {
        origin: [scalar(0.0); 3],
        size: [1.0, 1.0, 16.0].map(scalar),
        pivot: [scalar(0.0); 3],
        rotation: [scalar(0.0); 3],
        uv: EntityGeometryUv::Faces(EntityGeometryFaceUvs {
            north: Some(authored_face(Some([0.0, 0.0]))),
            south: Some(authored_face(Some([0.0, 0.0]))),
            east: Some(authored_face(Some([0.0, 0.0]))),
            west: Some(authored_face(Some([0.0, 0.0]))),
            up: Some(authored_face(Some([0.0, 0.0]))),
            down: Some(authored_face(Some([0.0, 0.0]))),
        }),
        inflate: scalar(0.0),
        mirror: false,
    };
    let mut vertices = Vec::new();
    append_entity_cube_vertices(&mut vertices, &cube, 0, (64, 64), false, 0.0).unwrap();
    let normals: Vec<[f32; 3]> = vertices.chunks(6).map(|face| face[0].normal).collect();
    let position = |axis: usize, sign: f32| {
        normals
            .iter()
            .position(|normal| normal[axis] * sign > 0.5)
            .unwrap_or_else(|| panic!("no face along axis {axis} sign {sign}: {normals:?}"))
    };
    let (down, up) = (position(1, -1.0), position(1, 1.0));
    assert!(down < up, "{normals:?}");
    assert!(
        up < position(0, 1.0) && up < position(0, -1.0),
        "{normals:?}"
    );
}

// A strict depth test keeps the first of a flat cube's coincident faces, so without culling a
// horizontal plane shows its down face from above too, as vanilla's does.
#[test]
fn a_flat_horizontal_cube_draws_its_down_face_first() {
    let side = |left: f32| {
        Some(EntityGeometryFaceUv {
            uv_rotation: Default::default(),
            uv: [left, 0.0].map(scalar),
            uv_size: Some([4.0, 4.0].map(scalar)),
        })
    };
    for uv in [
        EntityGeometryUv::Box([0.0, 0.0].map(scalar)),
        EntityGeometryUv::Faces(EntityGeometryFaceUvs {
            up: side(4.0),
            down: side(8.0),
            ..empty_faces()
        }),
    ] {
        let cube = EntityGeometryCube {
            origin: [scalar(0.0); 3],
            size: [4.0, 0.0, 4.0].map(scalar),
            pivot: [scalar(0.0); 3],
            rotation: [scalar(0.0); 3],
            uv,
            inflate: scalar(0.0),
            mirror: false,
        };
        let mut vertices = Vec::new();
        append_entity_cube_vertices(&mut vertices, &cube, 0, (64, 64), false, 0.0).unwrap();
        let faces: Vec<_> = vertices
            .chunks(6)
            .map(|face| {
                let left = face.iter().map(|vertex| vertex.uv[0] * 64.0);
                (face[0].normal, left.fold(f32::INFINITY, f32::min))
            })
            .collect();
        assert_eq!(faces, [([0.0, -1.0, 0.0], 8.0), ([0.0, 1.0, 0.0], 4.0)]);
    }
}

#[test]
fn clockwise_face_uv_rotation_preserves_signed_rectangles() {
    let skin = assets::parse_skin_geometry(
        r#"{"geometry":{"default":"geometry.panel"}}"#,
        r#"{"format_version":"1.21.0","minecraft:geometry":[{
            "description":{"identifier":"geometry.panel","texture_width":16,"texture_height":8},
            "bones":[{"name":"panel","pivot":[0,0,0],"cubes":[{
                "origin":[0,0,0],"size":[2,4,1],"uv":{
                    "north":{"uv":[8,2],"uv_size":[-4,4],"uv_rotation":90},
                    "south":{"uv":[8,2],"uv_size":[-4,4],"uv_rotation":180},
                    "east":{"uv":[8,2],"uv_size":[-4,4],"uv_rotation":270}
                }
            }]}]
        }]}"#,
    )
    .unwrap()
    .unwrap();
    let quads = entity_face_uvs(&skin.bones[0].cubes[0], (16, 8)).unwrap();
    let [a, b, c, d] = [[0.5, 0.25], [0.25, 0.25], [0.25, 0.75], [0.5, 0.75]];
    assert_eq!(quads[0], Some([d, a, b, c]));
    assert_eq!(quads[1], Some([c, d, a, b]));
    assert_eq!(quads[2], Some([b, c, d, a]));
}

use super::*;
use crate::actor::{EntityRigId, skin_geometry};

const SIDE: usize = 64;

/// A fully transparent classic skin.
fn blank() -> Vec<u8> {
    vec![0; SIDE * SIDE * 4]
}

/// Sets the alpha of a texel rectangle.
fn paint(texels: &mut [u8], [x, y]: [usize; 2], [width, height]: [usize; 2], alpha: u8) {
    for row in y..y + height {
        for column in x..x + width {
            texels[(row * SIDE + column) * 4 + 3] = alpha;
        }
    }
}

/// Two triangles in the plane `z` whose both sides show the texels from `low` to `high`.
fn quad(z: f32, low: [f32; 2], high: [f32; 2]) -> Vec<ActorRigVertex> {
    [[0, 0], [1, 1], [1, 0], [0, 0], [0, 1], [1, 1]]
        .map(|corner: [usize; 2]| {
            let uv = std::array::from_fn(|axis| [low, high][corner[axis]][axis] / SIDE as f32);
            ActorRigVertex {
                position: [corner[0] as f32, corner[1] as f32, z],
                uv,
                back_uv: uv,
                ..Default::default()
            }
        })
        .to_vec()
}

/// A head cube inside an inflated hat cube, laid out as every player model lays them out.
fn head_and_hat() -> Vec<ActorRigVertex> {
    let geometry = assets::parse_skin_geometry(
        r#"{"geometry":{"default":"geometry.fixture"}}"#,
        r#"{"format_version":"1.12.0","minecraft:geometry":[{
            "description":{"identifier":"geometry.fixture","texture_width":64,"texture_height":64},
            "bones":[
                {"name":"head","cubes":[{"origin":[-4,24,-4],"size":[8,8,8],"uv":[0,0]}]},
                {"name":"hat","parent":"head","cubes":[{"origin":[-4,24,-4],"size":[8,8,8],"uv":[32,0],"inflate":0.5}]}
            ]}]}"#,
    )
    .unwrap()
    .unwrap();
    skin_geometry(&geometry, EntityRigId(0))
        .unwrap()
        .vertices
        .to_vec()
}

#[test]
fn a_players_opaque_faces_are_solid_and_its_empty_outer_faces_are_dropped() {
    let mut texels = blank();
    // Only the head's own charts are painted; the unused corners beside them stay transparent.
    paint(&mut texels, [8, 0], [16, 8], 255);
    paint(&mut texels, [0, 8], [32, 8], 255);
    // A brim across the hat's front leaves its other five faces empty.
    paint(&mut texels, [40, 8], [8, 2], 255);
    let faces = SkinFaces::sort(&head_and_hat(), &texels).unwrap();
    // Model parts draw in lowercased bone-name order, so hat (0..36) precedes head (36..72).
    assert_eq!(faces.solid, (36..72).collect::<Vec<_>>());
    assert_eq!(faces.cutout, (0..6).collect::<Vec<_>>());
}

#[test]
fn one_texel_decides_whether_a_face_needs_the_alpha_test() {
    let face = quad(0.0, [8.0, 8.0], [16.0, 16.0]);
    let sorted = |alpha, texel, other| {
        let mut texels = blank();
        paint(&mut texels, [8, 8], [8, 8], alpha);
        paint(&mut texels, texel, [1, 1], other);
        let faces = SkinFaces::sort(&face, &texels).unwrap();
        (faces.solid.len(), faces.cutout.len())
    };
    for texel in [[8, 8], [15, 15], [11, 13]] {
        assert_eq!(sorted(255, texel, 255), (6, 0));
        assert_eq!(sorted(255, texel, 0), (0, 6), "a hole at {texel:?}");
        assert_eq!(sorted(255, texel, 254), (0, 6), "translucency at {texel:?}");
        assert_eq!(sorted(0, texel, 0), (0, 0));
        assert_eq!(sorted(0, texel, 1), (0, 6), "a speck at {texel:?}");
    }
    for outside in [[7, 8], [16, 15], [8, 7], [15, 16]] {
        assert_eq!(sorted(255, outside, 0), (6, 0));
        assert_eq!(sorted(0, outside, 255), (0, 0));
    }
}

#[test]
fn texels_a_face_only_partly_covers_still_count() {
    let face = quad(0.0, [8.25, 8.0], [15.75, 16.0]);
    for (column, solid) in [(7, 6), (8, 0), (15, 0), (16, 6)] {
        let mut texels = blank();
        paint(&mut texels, [0, 0], [SIDE, SIDE], 255);
        paint(&mut texels, [column, 10], [1, 1], 0);
        let faces = SkinFaces::sort(&face, &texels).unwrap();
        assert_eq!(faces.solid.len(), solid, "column {column}");
    }
}

/// Rectangular armor sheets have independent front and back charts and a shorter row axis.
#[test]
fn armor_uses_the_full_width_and_half_height_of_its_layer() {
    let dimensions = [SIDE as u16, SIDE as u16 / 2];
    let mut texels = vec![255; SIDE * SIDE / 2 * 4];
    let mut face = quad(0.0, [48.0, 32.0], [56.0, 48.0]);
    for (vertex, other) in face.iter_mut().zip(quad(0.0, [56.0, 48.0], [64.0, 64.0])) {
        vertex.back_uv = other.uv;
    }
    let sort = |pixels: &[u8]| SkinFaces::sort_rgba8(&face, pixels, dimensions).unwrap();
    paint(&mut texels, [48, 24], [1, 1], 0);
    assert_eq!(sort(&texels).solid.len(), 6, "outside both charts");
    for (corner, alpha) in [([48, 16], 0), ([55, 23], 254), ([63, 31], 0)] {
        paint(&mut texels, corner, [1, 1], alpha);
        assert_eq!(sort(&texels).cutout.len(), 6, "{corner:?}");
        paint(&mut texels, corner, [1, 1], 255);
    }
    assert!(SkinFaces::sort_rgba8(&face, &texels[4..], dimensions).is_none());
    assert!(SkinFaces::sort_rgba8(&face, &[], [0, 32]).is_none());
}

#[test]
fn both_sides_of_a_face_decide_its_list() {
    let mut texels = blank();
    paint(&mut texels, [0, 0], [8, 8], 255);
    let sorted = |front: [f32; 2], back: Option<[f32; 2]>| {
        let mut face = quad(0.0, front, front.map(|value| value + 8.0));
        let other = back.map(|back| quad(0.0, back, back.map(|value| value + 8.0)));
        for (index, vertex) in face.iter_mut().enumerate() {
            vertex.back_uv = other
                .as_ref()
                .map_or(ONE_SIDED_BACK_UV, |other| other[index].uv);
        }
        let faces = SkinFaces::sort(&face, &texels).unwrap();
        (faces.solid.len(), faces.cutout.len())
    };
    let (opaque, empty) = ([0.0, 0.0], [16.0, 16.0]);
    assert_eq!(sorted(opaque, Some(opaque)), (6, 0));
    assert_eq!(sorted(opaque, Some(empty)), (0, 6));
    assert_eq!(sorted(empty, Some(opaque)), (0, 6));
    assert_eq!(sorted(empty, Some(empty)), (0, 0));
    assert_eq!(sorted(opaque, None), (0, 6), "the shader discards its back");
    assert_eq!(sorted(empty, None), (0, 0));
}

/// Draw order decides which of two coincident faces shows, so an opaque one keeps its place
/// behind an earlier cutout one.
#[test]
fn an_opaque_face_never_passes_a_cutout_face_it_coincides_with() {
    let mut texels = blank();
    paint(&mut texels, [0, 0], [8, 8], 255);
    paint(&mut texels, [16, 16], [4, 8], 255);
    let opaque = |z| quad(z, [0.0, 0.0], [8.0, 8.0]);
    // Winding the other way round and splitting along the other diagonal, as a flat cube does.
    let mut cutout = quad(0.0, [16.0, 16.0], [24.0, 24.0]);
    for vertex in &mut cutout {
        vertex.position[0] = 1.0 - vertex.position[0];
    }
    let sort = |model: [Vec<ActorRigVertex>; 2]| SkinFaces::sort(&model.concat(), &texels).unwrap();
    let kept = sort([cutout.clone(), opaque(0.0)]);
    assert_eq!((kept.solid, kept.cutout), (vec![], (0..12).collect()));
    for model in [[cutout.clone(), opaque(0.5)], [opaque(0.0), cutout.clone()]] {
        let first = if model[0] == cutout { 6 } else { 0 };
        let faces = sort(model);
        assert_eq!(faces.solid, (first..first + 6).collect::<Vec<_>>());
        assert_eq!(faces.cutout.len(), 6);
    }
}

/// Faces of one cube share corners without coinciding, so a cutout side keeps the others solid.
#[test]
fn faces_that_only_share_corners_stay_solid() {
    let mut texels = blank();
    paint(&mut texels, [0, 0], [SIDE, SIDE], 255);
    paint(&mut texels, [10, 10], [1, 1], 0);
    let head: Vec<_> = head_and_hat()
        .into_iter()
        .filter(|vertex| vertex.bone_index == 0)
        .collect();
    assert_eq!(head.len(), 36);
    let faces = SkinFaces::sort(&head, &texels).unwrap();
    assert_eq!((faces.solid.len(), faces.cutout.len()), (30, 6));
}

#[test]
fn malformed_skins_and_meshes_are_not_sorted() {
    let face = quad(0.0, [0.0; 2], [8.0; 2]);
    assert!(SkinFaces::sort(&face, &[]).is_none());
    assert!(SkinFaces::sort(&face, &[255; 4 * 3]).is_none());
    assert!(SkinFaces::sort(&face[..4], &blank()).is_none());
    assert_eq!(
        SkinFaces::sort(&[], &blank()),
        Some(SkinFaces::default()),
        "an empty mesh has no faces to draw"
    );
}

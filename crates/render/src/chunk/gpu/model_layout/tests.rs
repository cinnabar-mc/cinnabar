use super::*;

/// A horizontal half-block face in template space.
fn face(material: u32, flags: u32) -> assets::ModelQuad {
    assets::ModelQuad {
        positions: [[0, 128, 0], [0, 128, 256], [256, 128, 256], [256, 128, 0]],
        uvs: [[0; 2]; 4],
        material,
        flags,
    }
}

#[test]
fn stairs_and_slabs_move_ahead_of_disjoint_foliage_only() {
    let plain = Material::unvaried();
    let materials = [
        plain,
        Material {
            flags: assets::MATERIAL_FLAG_ALPHA_CUTOUT,
            ..plain
        },
        Material {
            flags: assets::MATERIAL_FLAG_TWO_SIDED,
            ..plain
        },
        Material {
            variation_start: 1,
            variation_count: 1,
            ..plain
        },
        Material {
            flags: assets::MATERIAL_FLAG_ALPHA_BLEND,
            ..plain
        },
    ];
    let quads = [
        face(1, 0),
        face(0, 0),
        face(0, assets::MODEL_QUAD_FLAG_TWO_SIDED),
        face(2, 0),
        face(3, 0),
        face(0, 0),
        face(4, 0),
    ];
    let templates = std::array::from_fn::<_, 7, _>(|i| ModelTemplate {
        quad_start: i as u32,
        quad_count: 1,
        flags: if i == 1 {
            assets::MODEL_TEMPLATE_FLAG_STAIR
        } else {
            0
        },
    });
    let refs = std::array::from_fn::<_, 7, _>(|i| {
        PackedModelRef::new(i as u32 * 2, i as u32, i as u32, 1)
    });
    let draws = std::array::from_fn::<_, 7, _>(|i| PackedModelDrawRef::new(i as u32, 0));
    let mut partition = ModelPartition::default();
    let layout = partition.partition(&refs, &[], &draws, &templates, &quads, &materials);
    assert_eq!(layout.solid, 2);
    assert_eq!(partition.solid, [draws[1], draws[5]]);
    assert_eq!(
        partition.cutout,
        [draws[0], draws[2], draws[3], draws[4], draws[6]]
    );
}

#[test]
fn rotated_partial_overlaps_and_transitive_ties_keep_the_mesh_order() {
    let mut inner = face(0, 0);
    inner.positions = [
        [64, 128, 64],
        [192, 128, 64],
        [192, 128, 192],
        [64, 128, 192],
    ];
    let quads = [
        inner,
        face(0, assets::MODEL_QUAD_FLAG_TWO_SIDED),
        face(0, 0),
        inner,
    ];
    let refs = [PackedModelRef::new(1 << 12, 0, 0, 15)];
    let template = ModelTemplate {
        quad_start: 0,
        quad_count: 4,
        flags: 0,
    };
    let draws = [0, 1, 2, 3].map(|index| PackedModelDrawRef::new(0, index));
    let mut partition = ModelPartition::default();
    let layout = partition.partition(
        &refs,
        &[],
        &draws,
        &[template],
        &quads,
        &[Material::unvaried()],
    );
    assert_eq!(layout.solid, 1);
    assert_eq!(partition.solid, [draws[0]]);
    assert_eq!(partition.cutout, draws[1..]);
}

#[test]
fn separate_references_on_a_shared_block_boundary_cannot_swap() {
    let mut left = face(0, assets::MODEL_QUAD_FLAG_TWO_SIDED);
    let mut right = face(0, 0);
    for p in &mut left.positions {
        p[1] = 256;
    }
    for p in &mut right.positions {
        p[1] = 0;
    }
    let templates = [0, 1].map(|quad_start| ModelTemplate {
        quad_start,
        quad_count: 1,
        flags: 0,
    });
    let refs = [
        PackedModelRef::new(0, 0, 0, 1),
        PackedModelRef::new(1 << 4, 1, 1, 1),
    ];
    let draws = [0, 1].map(|index| PackedModelDrawRef::new(index, 0));
    let mut partition = ModelPartition::default();
    let layout = partition.partition(
        &refs,
        &[],
        &draws,
        &templates,
        &[left, right],
        &[Material::unvaried()],
    );
    assert_eq!(layout.solid, 0);
    assert_eq!(partition.cutout, draws);
}

#[test]
fn placed_bounds_include_random_displacement_and_fail_closed_for_oversized_packs() {
    let mut quad = face(0, 0);
    let draw = PackedModelDrawRef::new(0, 0);
    let prefix = PackedQuadLighting::offset_prefix([-0.125, 0.0, 0.125]);
    let transform = meshing::MODEL_REF_FLAG_RANDOM_OFFSET;
    assert_eq!(
        placed_bounds(transform, 2, &prefix, 0, &quad, draw),
        [[-1, 0, 0], [1, 1, 2]]
    );
    quad.positions[2][0] = i16::MAX;
    assert_eq!(
        placed_bounds(transform, 2, &prefix, 0, &quad, draw),
        UNBOUNDED
    );
}

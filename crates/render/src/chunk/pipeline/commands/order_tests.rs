use super::*;

#[test]
fn cube_order_draws_near_before_far_and_preserves_entity_ties() {
    let far = Entity::from_bits(1);
    let near = Entity::from_bits(2);
    let side = Entity::from_bits(3);
    let visible = [
        (far, SubChunkKey::new(0, 0, 0, 0)),
        (side, SubChunkKey::new(0, 1, 0, 5)),
        (near, SubChunkKey::new(0, 0, 0, 4)),
    ];
    let cell = gpu_cull::order::eye_sub_chunk(Vec3::new(0.0, 0.0, 80.0));
    let mut ties = [near, side];
    ties.sort();
    let expected = [ties[0], ties[1], far];
    assert_eq!(front_to_back_cube_entities(visible, cell), expected);
    assert_eq!(
        front_to_back_cube_entities(visible.into_iter().rev(), cell),
        expected,
        "draw order must not depend on extraction order"
    );
}

#[test]
fn cube_order_changes_across_cells_and_floors_negative_positions() {
    assert_eq!(
        gpu_cull::order::eye_sub_chunk(Vec3::new(-0.01, -16.0, -16.1)),
        [-1, -1, -2]
    );
    let left = Entity::from_bits(1);
    let right = Entity::from_bits(2);
    let visible = [
        (left, SubChunkKey::new(0, -2, 0, 0)),
        (right, SubChunkKey::new(0, 2, 0, 0)),
    ];
    assert_eq!(
        front_to_back_cube_entities(visible, [-5, 0, 0]),
        [left, right]
    );
    assert_eq!(
        front_to_back_cube_entities(visible, [5, 0, 0]),
        [right, left]
    );
}

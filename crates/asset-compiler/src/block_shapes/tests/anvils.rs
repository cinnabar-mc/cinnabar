use super::{UNIT, compile, fixture};
use assets::block_shapes::ShapeBox;
use assets::facts::shape::ShapeTraits;

#[test]
fn anvil_selection_uses_the_directional_outline_for_every_state() {
    let (records, seed) = fixture();
    let mut directions = std::collections::BTreeSet::new();
    let mut checked = 0;
    for record in records.iter().filter(|record| {
        crate::registry_policy::block_shape_facts(record)
            .1
            .contains(ShapeTraits::ANVIL)
    }) {
        let direction = super::super::state::State::read(record)
            .unwrap()
            .direction()
            .unwrap();
        let expected = if direction % 2 == 0 {
            ShapeBox::new([0.125, 0.0, 0.0], [0.875, 1.0, 1.0])
        } else {
            ShapeBox::new([0.0, 0.0, 0.125], [1.0, 1.0, 0.875])
        };
        let input = seed.by_sequential_id(record.sequential_id).unwrap();
        let output = compile(record, input);
        let shapes = output.shapes.unwrap();
        assert_eq!(
            shapes.selection.as_ref(),
            [expected],
            "{} {}",
            record.name,
            record.canonical_state
        );
        assert_eq!(shapes.outline, Some(expected));
        assert_eq!(shapes.actor_visual, Some(UNIT));
        assert_eq!(output.boxes, input.boxes);
        directions.insert(direction);
        checked += 1;
    }
    assert!(checked > 0, "missing anvil states");
    assert_eq!(directions, (0..=3).collect());
}

use super::Definition;

fn parse_definition(bytes: &[u8]) -> Option<Definition> {
    super::parse_definition(crate::nbt_tree::read_root(bytes)?.root())
}

fn string(value: &str) -> Vec<u8> {
    let mut bytes = vec![value.len() as u8];
    bytes.extend_from_slice(value.as_bytes());
    bytes
}

fn named(tag: u8, name: &str) -> Vec<u8> {
    let mut bytes = vec![tag];
    bytes.extend(string(name));
    bytes
}

#[test]
fn nameless_properties_take_the_empty_state_name() {
    for with_named_property in [false, true] {
        let mut nbt = named(10, "");
        nbt.extend(named(9, "properties"));
        nbt.extend([10, if with_named_property { 4 } else { 2 }]);
        if with_named_property {
            nbt.extend(named(8, "name"));
            nbt.extend(string("example:variant"));
            nbt.extend(named(9, "enum"));
            nbt.extend([8, 2]);
            nbt.extend(string("only"));
            nbt.push(0);
        }
        nbt.extend(named(9, "enum"));
        nbt.extend([8, 2]);
        nbt.extend(string("unnamed"));
        nbt.extend([0, 0]);
        let blocks =
            super::CustomBlocks::from_definitions([("example:incomplete", nbt.as_slice())]);
        assert_eq!(blocks.blocks.len(), 1);
        assert_eq!(blocks.skipped, 0);
        let block = &blocks.blocks[0];
        assert_eq!(block.state_count, 1);
        assert_eq!(
            block.visual.state_axes.len(),
            1 + usize::from(with_named_property)
        );
        assert_eq!(block.visual.state_axes.last().unwrap().name.as_ref(), "");
        assert!(block.collides);
        assert_eq!(block.hashed_states().len(), 1);
    }
}

#[test]
fn unsupported_property_and_trait_states_do_not_form_partial_identities() {
    for unsupported_trait in [false, true] {
        let mut nbt = named(10, "");
        if unsupported_trait {
            nbt.extend(named(9, "traits"));
            nbt.extend([10, 2]);
            nbt.extend(named(10, "enabled_states"));
            nbt.extend(named(1, "unknown_state"));
            nbt.extend([1, 0, 0]);
        } else {
            nbt.extend(named(9, "properties"));
            nbt.extend([10, 2]);
            nbt.extend(named(8, "name"));
            nbt.extend(string("example:unsupported"));
            nbt.extend(named(9, "enum"));
            nbt.extend([10, 4, 0, 0, 0]);
        }
        nbt.push(0);
        let blocks =
            super::CustomBlocks::from_definitions([("example:incomplete", nbt.as_slice())]);
        assert_eq!(blocks.blocks.len(), 1);
        let block = &blocks.blocks[0];
        assert_eq!(block.state_count, if unsupported_trait { 1 } else { 2 });
        assert!(block.collides);
        assert!(
            block.hashed_states().is_empty(),
            "unsupported states cannot form identities; unsupported_trait={unsupported_trait}"
        );
    }
}

#[test]
fn network_legacy_light_filter_retains_transparent_plant_dampening() {
    for level in [0, 15] {
        let mut nbt = named(10, "");
        nbt.extend(named(10, "components"));
        nbt.extend(named(10, "minecraft:block_light_filter"));
        nbt.extend(named(1, "lightLevel"));
        nbt.extend([level, 0, 0, 0]);
        let visual = parse_definition(&nbt).expect("network definition").visual;
        assert_eq!(visual.base.light_dampening, Some(level));
    }
}

#[test]
fn network_material_lighting_reads_typed_float_and_packed_byte() {
    use crate::nbt_tree::test_tree::Nbt;
    let material = |fields: Vec<(&str, Nbt)>| {
        let components = Nbt::Compound(vec![(
            "minecraft:material_instances".into(),
            Nbt::Compound(vec![(
                "materials".into(),
                Nbt::Compound(vec![(
                    "*".into(),
                    Nbt::Compound(
                        fields
                            .into_iter()
                            .map(|(name, value)| (name.into(), value))
                            .collect(),
                    ),
                )]),
            )]),
        )]);
        super::visual_components(Some(components.view()))
            .materials
            .unwrap()[0]
            .clone()
    };
    let native = material(vec![
        ("texture", Nbt::String("test:plant".into())),
        ("ambient_occlusion", Nbt::Float(0.5)),
        ("packed_bools", Nbt::Byte(-1)),
    ]);
    assert_eq!(native.ambient_occlusion, 0.5);
    assert_eq!(
        native.packed_bools, 0x1f,
        "the client masks the byte to five flags"
    );
    assert!(native.face_dimming() && native.isotropic() && native.alpha_masked_tint());

    // Untyped values and the standalone `face_dimming` tag are not read by the client.
    let legacy = material(vec![
        ("ambient_occlusion", Nbt::Byte(1)),
        ("face_dimming", Nbt::Byte(1)),
        ("packed_bools", Nbt::Int(1)),
    ]);
    assert_eq!(
        legacy.texture.as_ref(),
        "",
        "a missing texture is empty, not dropped"
    );
    assert_eq!(legacy.ambient_occlusion, 0.0);
    assert_eq!(legacy.packed_bools, 0);
    assert_eq!(
        legacy.render_method,
        protocol_ids::BlockRenderMethod::Opaque
    );
    let choices = [(0.0, 0), (0.0, 1), (1.0, 0), (1.0, 1)].map(|(ao, dimming)| {
        material(vec![
            ("ambient_occlusion", Nbt::Float(ao)),
            ("packed_bools", Nbt::Byte(dimming)),
        ])
    });
    for (index, first) in choices.iter().enumerate() {
        for second in &choices[index + 1..] {
            assert_ne!(first, second);
        }
    }
}

/// Compound trait descriptions and string lists must retain complete state hashes.
#[test]
fn compound_traits_with_enabled_state_lists_preserve_state_identities() {
    let mut nbt = named(10, "");
    nbt.extend(named(10, "traits"));
    nbt.extend(named(10, "minecraft:placement_direction"));
    nbt.extend(named(9, "enabled_states"));
    nbt.extend([8, 2]);
    nbt.extend(string("minecraft:cardinal_direction"));
    nbt.extend([0, 0, 0]);
    let blocks = super::CustomBlocks::from_definitions([("fixture:directional", nbt.as_slice())]);
    let block = &blocks.blocks[0];
    assert_eq!(block.state_count, 4);
    assert_eq!(block.hashed_states().len(), 4);
    assert_eq!(
        block.visual.state_axes[0].name.as_ref(),
        "minecraft:cardinal_direction"
    );
    assert_eq!(
        block.state_values(1).unwrap().as_ref(),
        [super::CustomStateValue::String("west".into())]
    );
}

#[test]
fn inventory_visual_descriptions_stay_separate_from_placed_components() {
    use crate::nbt_tree::test_tree::Nbt;
    let geometry =
        |name: &str| Nbt::Compound(vec![("identifier".into(), Nbt::String(name.into()))]);
    let material = Nbt::Compound(vec![(
        "materials".into(),
        Nbt::Compound(vec![(
            "*".into(),
            Nbt::Compound(vec![("texture".into(), Nbt::String("fixture:item".into()))]),
        )]),
    )]);
    let root = Nbt::Compound(vec![(
        "components".into(),
        Nbt::Compound(vec![
            ("minecraft:geometry".into(), geometry("geometry.placed")),
            (
                "minecraft:item_visual".into(),
                Nbt::Compound(vec![
                    ("geometryDescription".into(), geometry("geometry.carried")),
                    ("materialInstancesDescription".into(), material),
                ]),
            ),
        ]),
    )]);
    let parsed = super::parse_definition(root.view()).unwrap();
    assert_eq!(
        parsed.visual.base.geometry.as_deref(),
        Some("geometry.placed")
    );
    let item = parsed.visual.item_visual.unwrap();
    assert_eq!(item.geometry.as_deref(), Some("geometry.carried"));
    assert_eq!(item.materials.unwrap()[0].texture.as_ref(), "fixture:item");
    assert!(item.transformation.is_none());
}

#[test]
fn network_material_tables_keep_every_entry() {
    use crate::nbt_tree::test_tree::Nbt;
    let materials = (0..100)
        .map(|index| {
            (
                format!("instance_{index}"),
                Nbt::Compound(vec![("texture".into(), Nbt::String("test:plant".into()))]),
            )
        })
        .collect();
    let components = Nbt::Compound(vec![(
        "minecraft:material_instances".into(),
        Nbt::Compound(vec![("materials".into(), Nbt::Compound(materials))]),
    )]);
    let decoded = super::visual_components(Some(components.view()))
        .materials
        .unwrap();
    assert_eq!(
        decoded.len(),
        100,
        "the client reads past 64 material instances"
    );
}

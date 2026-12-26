use super::*;

/// Evaluates the appearance query with an unrelated held potion in the player context.
fn variant(actor: &TestActor, held_metadata: u32) -> f32 {
    let input = ActorTickInput::default();
    let context = ActorTickContext {
        main_hand: Some("minecraft:splash_potion".into()),
        main_hand_metadata: held_metadata,
        ..ActorTickContext::default()
    };
    named_query(
        &QueryInputs {
            actor,
            input: &input,
            context: &context,
            anim_tick: 0,
            anim_time: None,
            swell_amount: None,
            life_tick: 0,
            finished: (false, false),
            state_time: 0.0,
            rest_pivots: None,
            bones: &[],
            bone_names: &[],
        },
        "query.variant",
        &[],
    )
    .number()
}

/// The generic variant key the thrown potion's own auxiliary value overrides.
fn variant_key() -> u32 {
    Q::Variant.integer_metadata_key().unwrap()
}

#[test]
fn thrown_potion_variant_uses_its_aux_value_instead_of_generic_variant_or_held_item() {
    for identifier in ["minecraft:splash_potion", "minecraft:lingering_potion"] {
        for (aux, expected) in [
            (0, 30),
            (5, 15),
            (14, 1),
            (21, 5),
            (22, 5),
            (23, 6),
            (25, 18),
            (43, 26),
            (46, 29),
        ] {
            let mut actor = crate::tests::actor_with_metadata(HashMap::from([
                (
                    protocol_ids::ActorDataKey::AuxValueData.wire_value(),
                    ActorMetadataValue::Short(aux),
                ),
                (variant_key(), ActorMetadataValue::Int(12)),
            ]));
            actor.kind = ActorKind::Entity {
                identifier: identifier.into(),
            };
            for held in [0, 21, 25] {
                assert_eq!(
                    variant(&actor, held),
                    expected as f32,
                    "{identifier} aux {aux}, held {held}"
                );
            }
        }
    }
}

#[test]
fn potion_variant_defaults_wrong_types_and_bounds_unknown_auxiliary_values() {
    let mut actor = crate::tests::actor_with_metadata(HashMap::new());
    actor.kind = ActorKind::Entity {
        identifier: "minecraft:splash_potion".into(),
    };
    assert_eq!(variant(&actor, 21), 30.0);
    for value in [ActorMetadataValue::Int(21), ActorMetadataValue::Float(21.0)] {
        actor
            .metadata
            .insert(protocol_ids::ActorDataKey::AuxValueData.wire_value(), value);
        assert_eq!(variant(&actor, 21), 30.0);
    }
    for auxiliary in [-1, 47, 63, 64, i16::MAX] {
        actor.metadata.insert(
            protocol_ids::ActorDataKey::AuxValueData.wire_value(),
            ActorMetadataValue::Short(auxiliary),
        );
        assert_eq!(variant(&actor, 21), 0.0);
    }
    actor.kind = ActorKind::Entity {
        identifier: "minecraft:bee".into(),
    };
    actor
        .metadata
        .insert(variant_key(), ActorMetadataValue::Int(12));
    assert_eq!(variant(&actor, 21), 12.0);
}

#[test]
fn pinned_potion_controller_selects_the_projectiles_own_effect_texture() {
    let Some(path) = std::env::var_os("CINNABAR_ENTITY_CARRIER") else {
        eprintln!("missing fixture: CINNABAR_ENTITY_CARRIER potion entity carrier");
        return;
    };
    let Ok(bytes) = std::fs::read(&path) else {
        eprintln!(
            "missing fixture: potion entity carrier {}",
            std::path::Path::new(&path).display()
        );
        return;
    };
    let assets = Arc::new(RuntimeEntityAssets::decode(&bytes).unwrap());
    let sprites: Vec<_> = assets
        .item_visuals()
        .iter()
        .filter_map(|visual| {
            if visual.key.identifier.as_ref() != "minecraft:splash_potion" {
                return None;
            }
            let assets::ItemVisualDefinitionRoute::Sprite { texture } = visual.route else {
                panic!("pinned potion must retain its reviewed sprite route");
            };
            Some((i16::try_from(visual.key.metadata).unwrap(), texture.source))
        })
        .collect();
    assert!(!sprites.is_empty(), "pinned potion item routes");
    for (auxiliary, texture_source) in sprites {
        let mut actor = crate::tests::actor_with_metadata(HashMap::from([(
            protocol_ids::ActorDataKey::AuxValueData.wire_value(),
            ActorMetadataValue::Short(auxiliary),
        )]));
        actor.kind = ActorKind::Entity {
            identifier: "minecraft:splash_potion".into(),
        };
        let mut store = ActorAnimationStore::with_assets(Arc::clone(&assets));
        store.insert(1, 0, &actor);
        store.advance_tick(
            &HashMap::from([(actor.runtime_id, actor.clone())]),
            None,
            None,
            true,
            true,
            |_| ActorTickContext {
                main_hand: Some("minecraft:splash_potion".into()),
                main_hand_metadata: 23,
                ..ActorTickContext::default()
            },
        );
        let rig = store.get(actor.runtime_id).expect("pinned potion rig");
        let layer = rig.render.first().expect("pinned potion texture layer");
        let path = &assets.sources()[layer.source as usize].path;
        assert_eq!(
            path,
            &assets.sources()[texture_source as usize].path,
            "auxiliary {auxiliary}"
        );
    }
}

#[test]
fn a_custom_potion_base_keeps_its_auxiliary_appearance() {
    let base = "minecraft:splash_potion";
    let mut actor = crate::tests::actor_with_metadata(HashMap::from([(
        protocol_ids::ActorDataKey::AuxValueData.wire_value(),
        ActorMetadataValue::Short(21),
    )]));
    actor.kind = ActorKind::Entity {
        identifier: base.into(),
    };
    let expected = variant(&actor, 0);
    assert_eq!(
        expected,
        f32::from(assets::potion::vanilla_potion_variant(21).unwrap())
    );
    actor.entity_fact_override = Some(assets::facts::entity::EntityFacts::pinned().get(base));
    actor.kind = ActorKind::Entity {
        identifier: format!("fixture:{}", base.strip_prefix("minecraft:").unwrap()).into(),
    };
    assert_eq!(variant(&actor, 0), expected);
}

use super::*;

#[test]
fn wither_spawn_overlay_accepts_the_same_ticks_as_the_body_controller() {
    let key = ActorDataKey::InvulnerableTicks.wire_value();
    let mut actor = actor_with_metadata(HashMap::new());
    actor.kind = ActorKind::Entity {
        identifier: assets::facts::VanillaEntity::Wither.identifier().into(),
    };
    let input = ActorTickInput::default();
    for ticks in [
        ActorMetadataValue::Short(80),
        ActorMetadataValue::Int(80),
        ActorMetadataValue::Byte(80),
        ActorMetadataValue::Long(80),
        ActorMetadataValue::Float(80.0),
    ] {
        actor.metadata.insert(key, ticks);
        assert_eq!(read(&actor, &input, 100, "query.invulnerable_ticks"), 80.0);
        assert_eq!(read(&actor, &input, 100, "query.overlay_alpha"), 0.25);
    }
}

#[test]
fn wither_overlay_fades_on_spawn_and_builds_during_death() {
    let key = ActorDataKey::InvulnerableTicks.wire_value();
    let mut actor = actor_with_metadata(HashMap::from([(key, ActorMetadataValue::Int(150))]));
    let overlay = |actor: &TestActor, tick| {
        read(
            actor,
            &ActorTickInput::default(),
            tick,
            "query.overlay_alpha",
        )
    };
    actor.status.overlay_alpha = 0.6;
    assert_eq!(overlay(&actor, 0), 0.6);
    actor.kind = ActorKind::Entity {
        identifier: "minecraft:wither".into(),
    };
    assert_eq!(overlay(&actor, 0), 1.0);
    assert_eq!(overlay(&actor, 100), 0.25);
    assert_eq!(overlay(&actor, 140), 0.0);
    actor.status.dead = true;
    assert_eq!(overlay(&actor, 0), 0.0);
    actor.status.dead = false;
    actor.metadata.insert(key, ActorMetadataValue::Int(0));
    assert_eq!(overlay(&actor, 0), 0.0);
    actor.status.death_ticks = 100;
    assert_eq!(overlay(&actor, 250), 0.5);
    actor.status.death_ticks = 201;
    assert_eq!(overlay(&actor, 351), 1.0);
}

#[test]
fn shield_power_tracks_wither_flight_independently_of_health() {
    let mut actor = actor_with_metadata(HashMap::new());
    let powered = |actor: &TestActor| {
        read(
            actor,
            &ActorTickInput::default(),
            0,
            "query.is_shield_powered",
        )
    };
    actor.attributes.insert(
        "minecraft:health".into(),
        protocol::ActorAttribute {
            name: "minecraft:health".into(),
            min: 0.0,
            max: 300.0,
            current: 150.0,
            default: None,
            modifiers: Arc::from([]),
        },
    );
    assert_eq!(powered(&actor), 0.0);
    actor.kind = ActorKind::Entity {
        identifier: "minecraft:wither".into(),
    };
    let key = ActorDataKey::AerialAttack.wire_value();
    actor.metadata.insert(
        ActorDataKey::InvulnerableTicks.wire_value(),
        ActorMetadataValue::Short(80),
    );
    actor.metadata.insert(key, ActorMetadataValue::Short(1));
    assert_eq!(powered(&actor), 0.0);
    actor
        .attributes
        .get_mut("minecraft:health")
        .unwrap()
        .current = 225.0;
    actor.metadata.insert(key, ActorMetadataValue::Short(0));
    assert_eq!(powered(&actor), 1.0);
    actor.attributes.clear();
    actor.metadata.remove(&key);
    actor
        .metadata
        .remove(&ActorDataKey::InvulnerableTicks.wire_value());
    assert_eq!(powered(&actor), 1.0);
    actor.metadata.insert(key, ActorMetadataValue::Int(1));
    assert_eq!(powered(&actor), 1.0);
}

#[test]
fn wither_queries_follow_the_constructor_in_a_shifted_carrier() {
    use assets::facts::entity::{EntityFactRecord, EntityFacts};
    let pinned = EntityFacts::pinned();
    let mut records = pinned.records.to_vec();
    records.insert(
        0,
        EntityFactRecord {
            identifier: "minecraft:aaa_compatibility".into(),
            fact: Default::default(),
        },
    );
    for (index, record) in records.iter_mut().enumerate() {
        record.fact.class_key = u16::try_from(index + 1).unwrap();
    }
    let bytes = EntityFacts {
        records: records.into(),
        ..*pinned
    }
    .encode()
    .unwrap();
    let facts = EntityFacts::decode(&bytes, pinned.protocol).unwrap();
    let mut actor = actor_with_metadata(HashMap::from([(
        ActorDataKey::InvulnerableTicks.wire_value(),
        ActorMetadataValue::Int(150),
    )]));
    let input = ActorTickInput::default();
    for (identifier, powered, alpha) in [
        ("minecraft:witch", 0.0, 0.0),
        ("minecraft:wither", 1.0, 0.25),
    ] {
        actor.entity_fact_override = Some(facts.get(identifier));
        assert_eq!(
            read(&actor, &input, 100, "query.is_shield_powered"),
            powered,
            "{identifier}"
        );
        assert_eq!(
            read(&actor, &input, 100, "query.overlay_alpha"),
            alpha,
            "{identifier}"
        );
    }
}

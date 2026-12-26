use super::*;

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
    actor.attributes.clear();
    let key = ActorDataKey::AerialAttack.wire_value();
    assert_eq!(powered(&actor), 1.0);
    actor.metadata.insert(key, ActorMetadataValue::Short(1));
    assert_eq!(powered(&actor), 0.0);
    actor.metadata.insert(key, ActorMetadataValue::Short(0));
    assert_eq!(powered(&actor), 1.0);
    actor.metadata.insert(key, ActorMetadataValue::Int(1));
    assert_eq!(powered(&actor), 1.0);
}

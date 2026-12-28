use crate::actor_store::ActorStore;
use assets::facts::VanillaEntity;
use protocol::{ActorEvent, ActorSpawnEvent, ActorStatusEvent, ActorStatusKind};
use std::sync::Arc;

/// Spawns a stationary rig with assets authored by the test suite.
fn store() -> ActorStore {
    let mut store = ActorStore::new_with_entity_assets(
        1,
        0,
        actor_animation::test_support::counting_random_assets(),
    );
    spawn(&mut store, "minecraft:test");
    store
}

/// Sends a spawn packet for the fixture's entity.
fn spawn(store: &mut ActorStore, identifier: &str) {
    let actor = super::actor_with_metadata(Default::default());
    store.apply(
        1,
        1,
        ActorEvent::Spawn(ActorSpawnEvent {
            dimension: 0,
            unique_id: actor.unique_id,
            runtime_id: actor.runtime_id,
            kind: protocol::ActorKind::Entity {
                identifier: identifier.into(),
            },
            position: actor.position,
            velocity: actor.velocity,
            pitch: actor.pitch,
            yaw: actor.yaw,
            head_yaw: actor.head_yaw,
            body_yaw: actor.body_yaw,
            held_item: Default::default(),
            metadata: Default::default(),
            attributes: Default::default(),
            properties: Default::default(),
            links: Default::default(),
        }),
    );
}

/// Sends the same status packet path used for local and remote actors.
fn status(store: &mut ActorStore, sequence: u64, kind: ActorStatusKind) {
    store.apply(
        1,
        sequence,
        ActorEvent::Status(ActorStatusEvent {
            runtime_id: 1,
            kind,
            data: 0,
        }),
    );
}

#[test]
fn consecutive_hurt_events_each_accelerate_limb_swing() {
    for kind in [ActorStatusKind::Hurt, ActorStatusKind::HurtWithoutDamage] {
        let mut store = store();
        for hit in 0..3 {
            status(&mut store, hit + 2, kind);
            store.advance_interpolation_ticks(1);
            let motion = store.actor_rig(1).unwrap().java;
            assert!((motion.limb_amount[1] - 0.9).abs() < 1e-6, "hit {hit}");
            assert!((motion.limb_swing[1] - 0.9 * (hit + 1) as f32).abs() < 1e-6);
        }
        store.advance_interpolation_ticks(1);
        let motion = store.actor_rig(1).unwrap().java;
        assert!((motion.limb_amount[1] - 0.54).abs() < 1e-6);
        assert!((motion.limb_swing[1] - 3.24).abs() < 1e-6);
    }
}

#[test]
fn hurt_changes_the_rendered_amount_before_the_next_tick() {
    let mut store = store();
    status(&mut store, 2, ActorStatusKind::Hurt);
    let motion = store.actor_rig(1).unwrap().java;
    assert_eq!(motion.limb_amount, [0.0, 1.5]);
    assert_eq!(motion.limb_swing, [0.0; 2]);
    status(&mut store, 3, ActorStatusKind::Hurt);
    assert_eq!(store.actor_rig(1).unwrap().java, motion);
}

#[test]
fn death_without_a_hurt_event_does_not_accelerate_limb_swing() {
    let mut store = store();
    status(&mut store, 2, ActorStatusKind::Death);
    store.advance_interpolation_ticks(1);
    let motion = store.actor_rig(1).unwrap().java;
    assert_eq!(motion.limb_amount, [0.0; 2]);
    assert_eq!(motion.limb_swing, [0.0; 2]);
}

/// Exposes shield power in the tint and death alpha in the controller overlay.
fn shield_assets(rig: &str) -> Arc<assets::RuntimeEntityAssets> {
    let mut compiled = actor_animation::test_support::counting_random_compiled(rig);
    compiled.molang_symbols[2].identifier = "query.is_shield_powered".into();
    compiled.molang_ops[10] = assets::MolangOp::LoadQuery(2);
    compiled.molang_symbols[4].identifier = "query.overlay_alpha".into();
    compiled.molang_ops[11] = assets::MolangOp::LoadQuery(4);
    compiled.render.layers[0].color = Some([2; 4]);
    compiled.render.layers[0].overlay_color = Some([3; 4]);
    Arc::new(
        assets::RuntimeEntityAssets::from_compiled(compiled.with_unresolved_admissions()).unwrap(),
    )
}

fn shield_store(rig: &str, identifier: &str) -> ActorStore {
    let mut store = ActorStore::new_with_entity_assets(1, 0, shield_assets(rig));
    spawn(&mut store, identifier);
    store
}

fn advertise_base(store: &mut ActorStore, sequence: u64, identifier: &str, base: &str) {
    store.apply(
        1,
        sequence,
        ActorEvent::Identifiers(protocol::ActorIdentifierRegistry {
            entries: [protocol::ActorIdentifier {
                identifier: identifier.into(),
                base_identifier: base.into(),
            }]
            .into(),
            skipped: 0,
        }),
    );
}

#[test]
fn wither_charge_follows_actor_age_across_a_pack_reload() {
    let wither = VanillaEntity::Wither.identifier();
    let mut store = shield_store(wither, wither);
    store.apply(
        1,
        2,
        ActorEvent::Metadata(protocol::ActorMetadataUpdateEvent {
            dimension: 0,
            runtime_id: 1,
            metadata: [protocol::ActorMetadata {
                key: protocol_ids::ActorDataKey::InvulnerableTicks.wire_value(),
                value: protocol::ActorMetadataValue::Int(150),
            }]
            .into(),
            properties: Arc::from([]),
            tick: 0,
        }),
    );
    store.advance_interpolation_frame(80);
    let alpha = |store: &ActorStore| store.render_frame(0.5).layers(1).unwrap()[0].overlay[3];
    assert!((alpha(&store) - 0.4).abs() < 1e-6);
    store.set_pack_entities(Some((shield_assets(wither), vec![0])));
    store.advance_interpolation_frame(20);
    assert_eq!(alpha(&store), 0.25);
}

#[test]
fn late_wither_admission_preserves_the_elapsed_death_fade() {
    let wither = VanillaEntity::Wither.identifier();
    let mut store = shield_store(wither, "custom:boss");
    status(&mut store, 2, ActorStatusKind::Death);
    store.advance_interpolation_frame(80);
    assert_eq!(store.get(1).unwrap().status.death_ticks(), 20);
    advertise_base(&mut store, 3, "custom:boss", wither);
    assert_eq!(store.get(1).unwrap().status.death_ticks(), 80);
    store.advance_interpolation_frame(1);
    assert_eq!(store.get(1).unwrap().status.death_ticks(), 81);
    store.advance_interpolation_frame(19);
    assert_eq!(
        store.render_frame(0.5).layers(1).unwrap()[0].overlay[3],
        0.5
    );
}

#[test]
fn custom_wither_shield_and_death_follow_the_admitted_constructor() {
    let wither = VanillaEntity::Wither.identifier();
    for (identifier, base, rig, powered, alpha) in [
        ("custom:boss", wither, wither, 1.0, 0.5),
        (
            "custom:wither",
            "",
            "custom:wither",
            0.0,
            crate::HURT_OVERLAY_ALPHA,
        ),
    ] {
        let mut store = shield_store(rig, identifier);
        advertise_base(&mut store, 2, identifier, base);
        store.advance_interpolation_frame(1);
        assert_eq!(
            store.render_frame(0.5).layers(1).unwrap()[0].color[0],
            powered,
            "{identifier}"
        );
        status(&mut store, 3, ActorStatusKind::Death);
        store.advance_interpolation_frame(100);
        assert_eq!(
            store.render_frame(0.5).layers(1).unwrap()[0].overlay[3],
            alpha,
            "{identifier}"
        );
    }
}

#[test]
fn wither_death_overlay_keeps_building_after_the_ordinary_death_duration() {
    let identifier = VanillaEntity::Wither.identifier();
    let mut store = shield_store(identifier, identifier);
    status(&mut store, 2, ActorStatusKind::Death);

    for (ticks, expected) in [(20, 0.1), (80, 0.5), (100, 1.0), (1, 1.0)] {
        store.advance_interpolation_frame(ticks);
        let alpha = store.render_frame(0.5).layers(1).unwrap()[0].overlay[3];
        assert!((alpha - expected).abs() < 1e-6, "{alpha} != {expected}");
    }

    status(&mut store, 3, ActorStatusKind::SpawnAlive);
    store.advance_interpolation_frame(1);
    assert_eq!(
        store.render_frame(0.5).layers(1).unwrap()[0].overlay[3],
        0.0
    );
}

#[test]
fn mounted_actor_damage_remembers_health_before_the_drop() {
    let mut store = store();
    for (sequence, current) in [(2, 15.0), (3, 10.0)] {
        store.apply(
            1,
            sequence,
            ActorEvent::Attributes(protocol::ActorAttributesUpdateEvent {
                dimension: 0,
                runtime_id: 1,
                tick: sequence,
                attributes: Arc::from([protocol::ActorAttribute {
                    name: protocol_ids::Attribute::Health.wire_name().into(),
                    min: 0.0,
                    max: 30.0,
                    current,
                    default: Some(30.0),
                    modifiers: Arc::from([]),
                }]),
            }),
        );
    }
    status(&mut store, 4, ActorStatusKind::Hurt);
    let damage = store.get(1).unwrap().status.damage;
    assert!(damage.flash_active());
    assert_eq!(damage.previous_health, 15.0);
}

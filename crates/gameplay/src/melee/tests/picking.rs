use super::*;
use protocol_ids::ActorDataKey;

const SURVIVAL_MOUSE: TargetRange = TargetRange::new(5.7, 3.0, false);

#[test]
fn ordered_hitboxes_use_the_first_intersection_within_reach() {
    let actor = actor(9, "minecraft:pig", [0.0; 3], None);
    let boxes = [
        ([5.0, 0.0, -2.0], [6.0, 3.0, -1.0]),
        ([-0.5, 0.0, -9.0], [0.5, 3.0, -8.0]),
        ([-0.5, 0.0, -4.0], [0.5, 3.0, -3.0]),
        ([-0.5, 0.0, -2.0], [0.5, 3.0, -1.0]),
    ];
    let hit = pick_actor_by([&actor].into_iter(), |_| boxes, None, EYE, NORTH, 5.0).unwrap();
    assert!((hit.distance - 2.9).abs() < 1e-6, "{}", hit.distance);
}

#[test]
fn advertised_projectile_base_excludes_picking_and_placement_obstruction() {
    let actor = actor_with_base(
        80,
        "fixture:projectile",
        Some("minecraft:arrow"),
        [0.0, 0.0, -2.0],
        HashMap::from([
            (
                ActorDataKey::Width.wire_value(),
                ActorMetadataValue::Float(0.6),
            ),
            (
                ActorDataKey::Height.wire_value(),
                ActorMetadataValue::Float(2.0),
            ),
        ]),
    );
    assert_eq!(
        pick_actor(std::iter::once(&actor), None, EYE, NORTH, 5.0),
        None
    );
    assert!(!obstructs_placement(&actor));
}

#[test]
fn nearest_pickable_actor_wins_and_reports_the_inflated_entry_point() {
    let near = actor(1, "minecraft:zombie", [0.0, 0.0, -2.0], Some((0.6, 1.95)));
    let far = actor(2, "minecraft:zombie", [0.0, 0.0, -4.0], Some((0.6, 1.95)));
    let drop = actor(3, "minecraft:item", [0.0, 0.0, -1.0], Some((0.25, 0.25)));
    let invalid = actor(4, "minecraft:cow", [0.0, 0.0, -1.5], Some((f32::NAN, 1.95)));
    let actors = [far, drop, invalid, near];
    let hit = pick_actor(actors.iter(), None, EYE, NORTH, 5.7).unwrap();
    assert_eq!(hit.runtime_id, 1);
    // Front face at z = -2 + 0.3, grown by the pick radius.
    assert!((hit.distance - 1.6).abs() < 1e-6, "{}", hit.distance);
    assert!((hit.point[2] + 1.6).abs() < 1e-6);
    // The ridden vehicle is never picked.
    let hit = pick_actor(actors.iter(), Some(10), EYE, NORTH, 5.7).unwrap();
    assert_eq!(hit.runtime_id, 2);
    assert_eq!(pick_actor(actors[..1].iter(), None, EYE, NORTH, 3.0), None);
}

/// A zombie whose only hitbox is a 1×1×1 cube centred 3 blocks above its feet.
fn zombie_with_raised_hitbox(feet: [f32; 3]) -> ActorSnapshot {
    actor_with_raised_hitbox("minecraft:zombie", Some(""), feet)
}

/// An actor, after an optional advertised base, whose only hitbox is a raised unit cube.
fn actor_with_raised_hitbox(identifier: &str, base: Option<&str>, feet: [f32; 3]) -> ActorSnapshot {
    let mut entry = world::NbtCompound::default();
    for (name, value) in [
        ("MinX", -0.5),
        ("MinY", 0.0),
        ("MinZ", -0.5),
        ("MaxX", 0.5),
        ("MaxY", 1.0),
        ("MaxZ", 0.5),
        ("PivotX", 0.0),
        ("PivotY", 3.0),
        ("PivotZ", 0.0),
    ] {
        entry.insert(name, world::NbtValue::Float(value));
    }
    let mut root = world::NbtCompound::default();
    root.insert(
        "Hitboxes",
        world::NbtValue::List(vec![world::NbtValue::Compound(entry)]),
    );
    let bytes = root.encode_root().unwrap();
    actor_with_base(
        5,
        identifier,
        base,
        feet,
        HashMap::from([(
            ActorDataKey::HitBox.wire_value(),
            ActorMetadataValue::Compound(Arc::from(bytes)),
        )]),
    )
}

#[test]
fn custom_hitbox_replaces_the_collision_box_for_picks() {
    let zombie = zombie_with_raised_hitbox([0.0, 0.0, -2.0]);
    // Eye-level ray passes through the collision box but under the raised hitbox.
    assert_eq!(
        pick_actor([&zombie].into_iter(), None, EYE, NORTH, 3.0),
        None
    );
    let raised = [0.0, 3.0, 0.0];
    let hit = pick_actor([&zombie].into_iter(), None, raised, NORTH, 3.0)
        .expect("the ray enters the raised hitbox");
    assert_eq!(hit.runtime_id, 5);
    // Front face at z = -2 + 0.5, grown by the pick radius.
    assert!((hit.distance - 1.4).abs() < 1e-6, "{}", hit.distance);
}

/// Unresolved custom identities keep their server hitboxes pickable.
#[test]
fn unresolved_custom_actor_is_picked_through_its_server_hitbox() {
    for base in [None, Some("example:unadmitted_base")] {
        let npc = actor_with_raised_hitbox("example:hub_npc", base, [0.0, 0.0, -2.0]);
        let hit = pick_actor([&npc].into_iter(), None, [0.0, 3.0, 0.0], NORTH, 3.0)
            .unwrap_or_else(|| panic!("base {base:?}: the ray enters the server hitbox"));
        assert_eq!(hit.runtime_id, 5);
        assert!((hit.distance - 1.4).abs() < 1e-6, "{}", hit.distance);
    }
}

#[test]
fn custom_npc_without_size_metadata_sends_attack_for_picked_world_point() {
    // Spawned without an identifier advertisement, so its interaction class stays unresolved.
    let npc = actor_with_base(
        70,
        "example:game_selection_npc",
        None,
        [10.0, 20.0, 28.0],
        HashMap::new(),
    );
    let origin = [10.0, 21.0, 30.0];
    let hit = pick_actor([npc].iter(), None, origin, NORTH, 3.0)
        .expect("a custom NPC retains its default collision box before size metadata arrives");
    assert_eq!(hit.runtime_id, 70);
    assert_eq!([hit.point[0], hit.point[1]], [origin[0], origin[1]]);
    assert!(hit.point[2] > 28.0 && hit.point[2] < origin[2]);

    let mut runtime = MeleeRuntime::default();
    runtime.observe_input(true, false);
    let mut press = press(PlayerInputMode::Mouse);
    press.player_position = origin;
    let outcome = runtime.resolve(
        classify(Some(hit), None, SURVIVAL_MOUSE),
        &press,
        &mut SwingTracker::default(),
    );
    assert_eq!(
        kinds(&outcome.packets),
        ["InventoryTransactionPacket", "AnimatePacket"]
    );
    assert!(!outcome.missed_swing);
    let observed = observe_transaction(&outcome.packets[0])
        .expect("the picked NPC receives an attack transaction");
    let transaction = observed
        .actor_use()
        .expect("the transaction targets an actor");
    assert_eq!(transaction.action, Some(ActorUseAction::Attack));
    assert_eq!(transaction.runtime_id, hit.runtime_id);
    assert_eq!(transaction.hit_position, hit.point);
    assert_eq!(transaction.from_position, press.player_position);
}

#[test]
fn a_positive_actor_scale_expands_the_pick_box() {
    let mut npc = actor(
        71,
        "example:game_selection_npc",
        [0.0, 0.0, -2.0],
        Some((0.6, 1.0)),
    );
    assert_eq!(pick_actor([&npc].into_iter(), None, EYE, NORTH, 3.0), None);
    npc.metadata.insert(
        ActorDataKey::Scale.wire_value(),
        ActorMetadataValue::Float(2.0),
    );
    let hit = pick_actor([npc].iter(), None, EYE, NORTH, 3.0)
        .expect("the ray intersects the scaled actor above its unscaled height");
    assert_eq!(hit.runtime_id, 71);
    assert_eq!(hit.point[1], EYE[1]);
}

#[test]
fn an_eye_inside_the_box_hits_at_zero_distance() {
    let around = actor(5, "minecraft:slime", [0.0, 0.0, 0.0], Some((2.0, 2.0)));
    let hit = pick_actor([around].iter(), None, EYE, [1.0, 0.0, 0.0], 3.0).unwrap();
    assert_eq!(hit.distance, 0.0);
    assert_eq!(pick_actor([].iter(), None, EYE, [0.0; 3], 3.0), None);
}

#[test]
fn survival_reach_and_block_occlusion_decide_the_press() {
    let hit = |distance| ActorHit {
        runtime_id: 7,
        distance,
        point: [0.0; 3],
    };
    assert_eq!(
        classify(Some(hit(2.0)), Some(4.0), SURVIVAL_MOUSE),
        Crosshair::Actor(hit(2.0))
    );
    // In front of the block but beyond melee reach: nothing is targeted.
    assert_eq!(
        classify(Some(hit(3.5)), Some(5.0), SURVIVAL_MOUSE),
        Crosshair::Miss
    );
    assert_eq!(
        classify(Some(hit(3.5)), None, SURVIVAL_MOUSE),
        Crosshair::Miss
    );
    // The actor must beat the block by the pick radius.
    assert_eq!(
        classify(Some(hit(1.95)), Some(2.0), SURVIVAL_MOUSE),
        Crosshair::Block
    );
    assert_eq!(classify(None, Some(2.0), SURVIVAL_MOUSE), Crosshair::Block);
    assert_eq!(classify(None, None, SURVIVAL_MOUSE), Crosshair::Miss);
    let creative = TargetRange::new(5.7, 7.0, true);
    assert_eq!(
        classify(Some(hit(5.0)), None, creative),
        Crosshair::Actor(hit(5.0))
    );
}

#[test]
fn an_actor_beyond_attack_range_hides_a_nearer_block_outside_creative() {
    let hit = |distance| ActorHit {
        runtime_id: 7,
        distance,
        point: [0.0; 3],
    };
    let far = Some(hit(5.0));
    assert_eq!(classify(far, Some(4.0), SURVIVAL_MOUSE), Crosshair::Miss);
    assert_eq!(classify(far, Some(3.0), SURVIVAL_MOUSE), Crosshair::Block);
    let creative = TargetRange::new(5.7, 7.0, true);
    assert_eq!(classify(far, Some(4.0), creative), Crosshair::Block);
}

#[test]
fn an_actor_in_the_attack_margin_leaves_the_block_behind_it_targeted() {
    let hit = Some(ActorHit {
        runtime_id: 7,
        distance: 2.95,
        point: [0.0; 3],
    });
    assert_eq!(classify(hit, Some(3.5), SURVIVAL_MOUSE), Crosshair::Block);
    assert_eq!(classify(hit, None, SURVIVAL_MOUSE), Crosshair::Miss);
}

#[test]
fn creative_attacks_stop_a_margin_short_of_the_pick_range() {
    let hit = |distance| ActorHit {
        runtime_id: 7,
        distance,
        point: [0.0; 3],
    };
    let mouse = TargetRange::new(5.7, 7.0, true);
    assert_eq!(classify(Some(hit(5.65)), None, mouse), Crosshair::Miss);
    assert_eq!(
        classify(Some(hit(5.55)), None, mouse),
        Crosshair::Actor(hit(5.55))
    );
    let touch = TargetRange::new(12.0, 7.0, true);
    assert_eq!(
        classify(Some(hit(6.95)), Some(10.0), touch),
        Crosshair::Block
    );
}

#[test]
fn a_player_who_cannot_attack_still_mines_only_unobstructed_blocks() {
    let hit = |distance| {
        Some(ActorHit {
            runtime_id: 7,
            distance,
            point: [0.0; 3],
        })
    };
    let range = TargetRange::new(5.7, 0.0, false);
    assert_eq!(classify(hit(2.0), Some(4.0), range), Crosshair::Miss);
    assert_eq!(classify(hit(2.5), Some(2.0), range), Crosshair::Block);
}

#[test]
fn rounded_attack_margin_rejects_the_boundary_in_every_attacking_mode() {
    use client_world::game_mode_capabilities::GameModeCapabilities;

    for mode in [
        protocol::PlayerGameMode::Survival,
        protocol::PlayerGameMode::Adventure,
        protocol::PlayerGameMode::Creative,
    ] {
        let caps = GameModeCapabilities::for_mode(mode);
        let reach = caps.attack_reach;
        let range = TargetRange::new(12.0, reach, caps.creative_reach);
        let hit = ActorHit {
            runtime_id: 7,
            distance: reach - 0.1 - 0.000_000_01,
            point: [0.0; 3],
        };
        assert_eq!(classify(Some(hit), None, range), Crosshair::Miss);
        let near = ActorHit {
            distance: hit.distance - 0.001,
            ..hit
        };
        assert_eq!(classify(Some(near), None, range), Crosshair::Actor(near));
    }
}

#[test]
fn rounded_occlusion_margin_keeps_a_nearly_tied_actor_behind_the_block() {
    let hit = ActorHit {
        runtime_id: 7,
        distance: f64::from(1.9_f32),
        point: [0.0; 3],
    };
    assert_eq!(
        classify(Some(hit), Some(2.0), SURVIVAL_MOUSE),
        Crosshair::Block
    );
}

#[test]
fn pick_box_inflation_rounds_before_intersection() {
    let actor = actor(9, "minecraft:pig", [0.0; 3], None);
    let min = [3.2_f32, 0.0, -0.5];
    let max = [4.0, 3.0, 0.5];
    let hit = pick_actor_by(
        [&actor].into_iter(),
        |_| [(min, max)],
        None,
        EYE,
        [1.0, 0.0, 0.0],
        5.0,
    )
    .unwrap();
    // The f32-inflated face is reached by the native float segment interpolation.
    let plane = min[0] - 0.1_f32;
    let delta = 5.0_f32 - EYE[0];
    let fraction = (plane - EYE[0]) / delta;
    assert_eq!(hit.point[0], EYE[0] + delta * fraction);
    assert_eq!(hit.distance, f64::from(pick_distance(EYE, hit.point)));
}

#[test]
fn pick_distance_uses_the_rounded_world_intercept() {
    let origin = [8192.0, 65.62, -4096.0];
    let point = [origin[0] + 1.3, origin[1] + 0.2, origin[2] + 2.4];
    let [x, y, z] = std::array::from_fn(|axis| point[axis] - origin[axis]);
    assert_eq!(pick_distance(origin, point), (z * z + y * y + x * x).sqrt());
    assert_ne!(
        f64::from(pick_distance(origin, point)),
        point
            .into_iter()
            .zip(origin)
            .map(|(point, origin)| (f64::from(point) - f64::from(origin)).powi(2))
            .sum::<f64>()
            .sqrt(),
    );
}

#[test]
fn distinct_squared_distances_keep_the_nearer_actor_when_roots_tie() {
    let actors = [
        actor(2, "minecraft:pig", [0.0; 3], None),
        actor(1, "minecraft:pig", [0.0; 3], None),
    ];
    let origin = [0.0, 8192.0, 0.0];
    let boxes = |actor: &ActorSnapshot| {
        let offset = if actor.runtime_id == 1 { 2 } else { 3 };
        let x = f32::from_bits(2.1_f32.to_bits() + offset);
        [([x, 8193.0, -0.5], [3.0, 8195.0, 0.5])]
    };
    let far = pick_actor_by(
        actors[..1].iter(),
        boxes,
        None,
        origin,
        [1.0, 1.0, 0.0],
        5.0,
    )
    .unwrap();
    let near = pick_actor_by(
        actors[1..].iter(),
        boxes,
        None,
        origin,
        [1.0, 1.0, 0.0],
        5.0,
    )
    .unwrap();
    assert!(near.point[0] < far.point[0]);
    assert_eq!(near.distance, far.distance);
    let hit = pick_actor_by(actors.iter(), boxes, None, origin, [1.0, 1.0, 0.0], 5.0).unwrap();
    assert_eq!(hit.runtime_id, near.runtime_id);
}

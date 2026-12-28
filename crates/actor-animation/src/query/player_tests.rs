use super::*;

/// Evaluates a query with the supplied actor and animation context.
fn read(actor: &TestActor, context: &ActorTickContext, name: &str, args: &[MolangValue]) -> f32 {
    let input = ActorTickInput::default();
    named_query(
        &QueryInputs {
            actor,
            context,
            input: &input,
            anim_tick: 0,
            anim_time: None,
            life_tick: 0,
            finished: (false, false),
            state_time: 0.0,
            swell_amount: None,
            rest_pivots: None,
            bones: &[],
            bone_names: &[],
        },
        name,
        args,
    )
    .number()
}

#[test]
fn spectator_query_follows_the_players_committed_game_mode() {
    let mut actor = super::super::tests::actor_with_metadata(HashMap::new());
    let context = ActorTickContext::default();
    for mode in [
        protocol::PlayerGameMode::Survival,
        protocol::PlayerGameMode::Spectator,
        protocol::PlayerGameMode::Creative,
    ] {
        actor.player_game_mode = Some(protocol::GameModeUpdate::Explicit(mode));
        assert_eq!(
            read(&actor, &context, "query.is_spectator", &[]),
            if mode == protocol::PlayerGameMode::Spectator {
                1.0
            } else {
                0.0
            }
        );
    }
}

#[test]
fn spectator_query_resolves_the_level_default_without_treating_viewers_as_spectators() {
    let mut actor = super::super::tests::actor_with_metadata(HashMap::new());
    let mut context = ActorTickContext::default();
    actor.player_game_mode = Some(protocol::GameModeUpdate::WorldDefault);
    for (mode, expected) in [
        (protocol::PlayerGameMode::Survival, 0.0),
        (protocol::PlayerGameMode::Spectator, 1.0),
        (protocol::PlayerGameMode::Creative, 0.0),
    ] {
        context.world_game_mode = Some(mode);
        assert_eq!(read(&actor, &context, "query.is_spectator", &[]), expected);
    }
    actor.player_game_mode = Some(protocol::GameModeUpdate::LegacyViewer);
    context.world_game_mode = Some(protocol::PlayerGameMode::Spectator);
    assert_eq!(read(&actor, &context, "query.is_spectator", &[]), 0.0);
}

#[test]
fn player_animation_approx_eq_compares_all_float_values_exactly() {
    let actor = super::super::tests::actor_with_metadata(HashMap::new());
    let context = ActorTickContext::default();
    let compare = |values: &[f32]| {
        read(
            &actor,
            &context,
            "query.approx_eq",
            &values
                .iter()
                .copied()
                .map(MolangValue::Number)
                .collect::<Vec<_>>(),
        )
    };
    assert_eq!(compare(&[]), 0.0);
    assert_eq!(compare(&[1.0]), 0.0);
    assert_eq!(compare(&[1.0, 1.0, 1.0]), 1.0);
    assert_eq!(compare(&[1.0, 1.0, 2.0]), 0.0);
    assert_eq!(compare(&[1.0, 1.0 + f32::EPSILON]), 0.0);
    assert_eq!(compare(&[-0.0, 0.0]), 1.0);
    assert_eq!(compare(&[f32::NAN, f32::NAN]), 0.0);
    assert_eq!(compare(&[f32::INFINITY, f32::INFINITY]), 1.0);
}

#[test]
fn player_animation_local_query_remains_true_in_third_person_and_hud() {
    let actor = super::super::tests::actor_with_metadata(HashMap::new());
    for (local, first_person, in_ui) in [
        (true, true, false),
        (true, false, false),
        (true, false, true),
        (false, false, false),
    ] {
        let context = ActorTickContext {
            is_local_player: local,
            is_local_first_person: first_person,
            is_in_ui: in_ui,
            ..Default::default()
        };
        assert_eq!(
            read(&actor, &context, "query.is_local_player", &[]),
            if local { 1.0 } else { 0.0 }
        );
    }
}

#[test]
fn player_animation_armor_presence_uses_worn_slots_and_fire_uses_actor_state() {
    let mut actor = super::super::tests::actor_with_metadata(HashMap::new());
    let mut context = ActorTickContext::default();
    context.armor[1] = Some(super::super::tick::WornArmor {
        item: Arc::from("minecraft:elytra"),
        fact: *assets::facts::ItemFacts::builtin()
            .unwrap()
            .by_identifier("minecraft:elytra")
            .unwrap(),
        dye_rgb: None,
    });
    let number = MolangValue::Number;
    assert_eq!(
        read(&actor, &context, "query.has_armor_slot", &[number(1.0)]),
        1.0
    );
    for slot in [-1.0, 0.0, 2.0, 4.0, f32::NAN] {
        assert_eq!(
            read(&actor, &context, "query.has_armor_slot", &[number(slot)]),
            0.0
        );
    }
    assert_eq!(read(&actor, &context, "query.has_armor_slot", &[]), 0.0);
    assert_eq!(
        read(
            &actor,
            &context,
            "query.has_armor_slot",
            &[number(1.0), number(1.0)]
        ),
        0.0
    );
    assert_eq!(read(&actor, &context, "query.is_on_fire", &[]), 0.0);
    actor.status.on_fire = true;
    assert_eq!(read(&actor, &context, "query.is_on_fire", &[]), 1.0);
    assert_eq!(read(&actor, &context, "query.on_fire_time", &[]), 0.0);
    actor.status.on_fire_time = Some(12);
    assert_eq!(read(&actor, &context, "query.on_fire_time", &[]), 12.0);
}

#[test]
fn explicit_death_overrides_the_missing_health_default() {
    let mut actor = super::super::tests::actor_with_metadata(HashMap::new());
    let context = ActorTickContext::default();
    assert!(actor.attributes.is_empty());
    assert_eq!(read(&actor, &context, "query.is_alive", &[]), 1.0);
    actor.status.dead = true;
    assert_eq!(read(&actor, &context, "query.is_alive", &[]), 0.0);
}

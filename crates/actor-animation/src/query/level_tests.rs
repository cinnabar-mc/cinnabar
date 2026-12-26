use super::*;

/// Evaluates one query on an entity with the given metadata and context.
fn read(
    metadata: HashMap<u32, ActorMetadataValue>,
    context: &ActorTickContext,
    name: &str,
    arguments: &[MolangValue],
) -> f32 {
    let actor = crate::tests::actor_with_metadata(metadata);
    let input = ActorTickInput::default();
    let inputs = QueryInputs {
        actor: &actor,
        input: &input,
        context,
        anim_tick: 0,
        anim_time: None,
        swell_amount: None,
        life_tick: 0,
        finished: (false, false),
        state_time: 0.0,
        rest_pivots: None,
        bones: &[],
        bone_names: &[],
    };
    query(
        &inputs,
        Q::from_name(&format!("query.{name}")).expect(name),
        arguments,
    )
    .number()
}

fn at(world_time: i64, name: &str) -> f32 {
    let context = ActorTickContext {
        world_time: Some(world_time),
        ..Default::default()
    };
    read(HashMap::new(), &context, name, &[])
}

fn plain(name: &str, arguments: &[MolangValue]) -> f32 {
    read(
        HashMap::new(),
        &ActorTickContext::default(),
        name,
        arguments,
    )
}

fn text(value: &str) -> MolangValue {
    MolangValue::String(value.into())
}

#[test]
fn time_of_day_starts_at_midnight_and_day_keeps_its_fraction() {
    assert_eq!(at(0, "time_of_day"), 0.25);
    assert_eq!(at(6_000, "time_of_day"), 0.5);
    assert_eq!(at(18_000, "time_of_day"), 0.0);
    assert_eq!(at(18_000 + 24_000, "day"), 2.0);
    assert_eq!(at(6_000, "day"), 0.5);
}

#[test]
fn moon_queries_follow_the_eight_day_cycle() {
    for (day, brightness) in [1.0, 0.75, 0.5, 0.25, 0.0, 0.25, 0.5, 0.75, 1.0]
        .into_iter()
        .enumerate()
    {
        let time = day as i64 * 24_000;
        assert_eq!(at(time, "moon_phase"), (day % 8) as f32);
        assert_eq!(at(time, "moon_brightness"), brightness);
    }
}

#[test]
fn clock_queries_read_zero_before_the_server_states_a_time() {
    for name in ["time_of_day", "day", "moon_phase", "moon_brightness"] {
        assert_eq!(plain(name, &[]), 0.0, "{name}");
    }
}

#[test]
fn any_and_all_compare_the_first_argument_with_at_least_two_others() {
    let number = MolangValue::Number;
    assert_eq!(plain("any", &[number(1.0), number(2.0), number(1.0)]), 1.0);
    assert_eq!(plain("all", &[number(1.0), number(2.0), number(1.0)]), 0.0);
    assert_eq!(plain("all", &[text("a"), text("a"), text("a")]), 1.0);
    assert_eq!(plain("any", &[text("1"), number(1.0), number(1.0)]), 0.0);
    assert_eq!(plain("any", &[number(1.0), number(1.0)]), 0.0);
    assert_eq!(plain("all", &[number(1.0), number(1.0)]), 0.0);
}

#[test]
fn in_range_includes_both_ends_and_needs_three_numbers() {
    let number = MolangValue::Number;
    for (value, expected) in [(0.9, 0.0), (1.0, 1.0), (2.0, 1.0), (2.1, 0.0)] {
        assert_eq!(
            plain("in_range", &[number(value), number(1.0), number(2.0)]),
            expected
        );
    }
    assert_eq!(plain("in_range", &[number(1.0), number(1.0)]), 0.0);
    assert_eq!(
        plain("in_range", &[number(1.0), text("a"), number(2.0)]),
        0.0
    );
}

#[test]
fn name_queries_match_any_string_argument() {
    let metadata = || {
        HashMap::from([(
            ActorDataKey::Name.wire_value(),
            ActorMetadataValue::String("Radium".into()),
        )])
    };
    let context = ActorTickContext::default();
    let named = |arguments: &[MolangValue]| read(metadata(), &context, "is_name_any", arguments);
    assert_eq!(named(&[text("x"), text("Radium")]), 1.0);
    assert_eq!(named(&[text("x")]), 0.0);
    assert_eq!(named(&[]), 0.0);
}

#[test]
fn owner_state_reads_the_synced_owner() {
    let owned = |owner| {
        read(
            HashMap::from([(
                ActorDataKey::Owner.wire_value(),
                ActorMetadataValue::Long(owner),
            )]),
            &ActorTickContext::default(),
            "has_owner",
            &[],
        )
    };
    assert_eq!(owned(7), 1.0);
    assert_eq!(owned(-1), 0.0);
    assert_eq!(plain("has_owner", &[]), 0.0);
}

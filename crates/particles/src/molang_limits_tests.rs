use super::*;

#[test]
fn rejects_unary_and_binary_chains_before_recursive_evaluation() {
    let mut names = Interner::with_builtins();
    for source in [
        format!("{}1", "!".repeat(256)),
        std::iter::repeat_n("v.x", 256)
            .collect::<Vec<_>>()
            .join("+"),
    ] {
        assert!(
            Program::parse(&source, &mut names).is_none(),
            "oversized expression was admitted"
        );
    }
}

#[test]
fn hostile_sized_chains_are_rejected_without_recursive_work() {
    let mut names = Interner::with_builtins();
    assert!(Program::parse(&format!("{}1", "!".repeat(100_000)), &mut names).is_none());
    let chain = std::iter::repeat_n("v.x", 100_000)
        .collect::<Vec<_>>()
        .join("+");
    assert!(Program::parse(&chain, &mut names).is_none());
}

#[test]
fn actor_queries_past_the_variable_bound_still_read_their_values() {
    let mut names = Interner::with_builtins();
    let programs: Vec<_> = (0..=interner::MAX_VARIABLES)
        .map(|index| {
            Program::parse(&format!("q.property('test:p{index}')"), &mut names).expect("parses")
        })
        .collect();
    let required = names.actor_queries();
    assert_eq!(required.len(), programs.len());
    let queries = Queries {
        actor: Some(Arc::new(
            required.iter().map(|query| (query.clone(), 1.0)).collect(),
        )),
        ..Queries::default()
    };
    for (index, program) in programs.iter().enumerate() {
        let value = program.eval(&mut Vec::new(), &mut Rng::new(1), &queries);
        assert_eq!(value, 1.0, "query {index}");
    }
}

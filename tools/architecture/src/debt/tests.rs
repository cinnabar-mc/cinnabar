use super::*;

/// Growth from `before` to `after` under small God-type limits, with `edge` as an edge crate.
fn growth(before: &[(&str, &str)], after: &[(&str, &str)]) -> Vec<String> {
    let policy = toml::from_str::<Policy>(
        "production_rust_max = 1\nmodule_root_max = 1\npowershell_max = 1\ntest_max = 1\n[god_types]\nfields = 3\nfiles = 2\n[event_discards]\nenums = ['WorldEvent']\n[ignored_tests]\nreasons = ['benchmark:', 'manual:']\n[global_state]\nedge_crates = ['edge']\n[[crates]]\nname = 'edge'\npath = 'edge'\n[[crates]]\nname = 'a'\npath = 'a'\n[[crates]]\nname = 'b'\npath = 'b'",
    )
    .unwrap();
    let measure = |sources: &[(&str, &str)]| {
        let sources = sources
            .iter()
            .map(|(path, source)| ((*path).to_owned(), (*source).to_owned()))
            .collect();
        Debt::measure(&policy, &scan_tree(&policy, &sources, None))
    };
    let mut diagnostics = Vec::new();
    measure(after).report_growth(&measure(before), &policy, &mut diagnostics);
    diagnostics
}

const GOD: &str =
    "pub struct Runtime { a: u8, b: u8, c: u8 }\nimpl Runtime { fn tick(&mut self) {} }";
const HELPER: &str = "fn drive(runtime: &mut Runtime) {}";

#[test]
fn a_new_god_type_is_named_with_its_remedy() {
    let found = growth(
        &[],
        &[("a/src/runtime.rs", GOD), ("a/src/drive.rs", HELPER)],
    );
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].starts_with("a/src/runtime.rs:1: `Runtime` has 3 fields"));
    assert!(found[0].contains("mutated from 2 files"), "{found:?}");
    assert!(found[0].contains("split it into sub-states"), "{found:?}");
}

#[test]
fn types_missing_any_god_type_trait_pass() {
    for (runtime, helper) in [
        // Too few fields; a test-only field does not count.
        (
            "struct Runtime { a: u8, b: u8, #[cfg(test)] c: u8 } impl Runtime { fn tick(&mut self) {} }",
            HELPER,
        ),
        // No `&mut self` method.
        (
            "struct Runtime { a: u8, b: u8, c: u8 } impl Runtime { fn read(&self) {} }",
            HELPER,
        ),
        // Mutated from one production file.
        (GOD, "fn read(runtime: &Runtime) {}"),
        (GOD, "#[cfg(test)] fn fixture(runtime: &mut Runtime) {}"),
        (GOD, "fn drive(runtimes: &mut Vec<Runtime>) {}"),
    ] {
        let found = growth(
            &[],
            &[("a/src/runtime.rs", runtime), ("a/src/drive.rs", helper)],
        );
        assert_eq!(found, [""; 0], "{runtime} {helper}");
    }
}

/// Test modules named only by a `#[cfg(test)] mod` declaration must not count as mutators.
#[test]
fn files_in_inherited_test_scope_are_not_production() {
    let runtime = format!(
        "{GOD}\n#[cfg(test)] mod fixture;\n#[cfg(test)] #[path = \"../support.rs\"] mod support;"
    );
    let found = growth(
        &[],
        &[
            ("a/src/runtime.rs", &runtime),
            ("a/src/runtime/fixture.rs", HELPER),
            ("a/support.rs", HELPER),
            ("a/src/tests.rs", HELPER),
            ("a/benches/drive.rs", HELPER),
        ],
    );
    assert_eq!(found, [""; 0]);
}

#[test]
fn existing_god_types_may_shrink_or_move_but_not_grow() {
    let before = [("a/src/runtime.rs", GOD), ("a/src/drive.rs", HELPER)];
    let wider = GOD.replace("c: u8", "c: u8, d: u8");
    assert_eq!(growth(&before, &before), [""; 0]);
    let moved = [("b/src/runtime.rs", GOD), ("b/src/drive.rs", HELPER)];
    assert_eq!(growth(&before, &moved), [""; 0]);

    let gained_field = [("a/src/runtime.rs", &*wider), ("a/src/drive.rs", HELPER)];
    let found = growth(&before, &gained_field);
    assert!(
        found[0].contains("merge base: 3 fields and 2 files"),
        "{found:?}"
    );
    let gained_file = [before[0], before[1], ("a/src/more.rs", HELPER)];
    assert_eq!(growth(&before, &gained_file).len(), 1);
    // Moving a field out pays for the file its new owner adds.
    assert_eq!(growth(&gained_field, &gained_file), [""; 0]);
}

/// Same-named types in other crates keep their own mutation sites.
#[test]
fn mutation_sites_belong_to_the_type_of_their_own_crate() {
    let found = growth(
        &[],
        &[
            ("a/src/runtime.rs", GOD),
            (
                "b/src/runtime.rs",
                "struct Runtime; impl Runtime { fn tick(&mut self) {} }",
            ),
            ("b/src/drive.rs", HELPER),
        ],
    );
    assert_eq!(found, [""; 0]);
}

#[test]
fn silent_catch_alls_on_listed_events_are_new_debt() {
    for arm in [
        "_ => {}",
        "_ => (),",
        "_ => continue,",
        "_ => return,",
        "_ => { return; }",
        "_ if late => {}",
        "event => {}",
    ] {
        for source in [
            format!("fn apply() {{ match event {{ WorldEvent::Chat(_) => show(), {arm} }} }}"),
            format!(
                "fn apply() {{ match next() {{ Some(protocol::WorldEvent::Chat {{ .. }}) => show(), {arm} }} }}"
            ),
            format!(
                "use protocol::WorldEvent as Event; fn apply() {{ match event {{ Event::Chat => show(), {arm} }} }}"
            ),
            format!(
                "type Event = WorldEvent; fn apply() {{ match event {{ Event::Chat => show(), {arm} }} }}"
            ),
        ] {
            let found = growth(&[], &[("a/src/lib.rs", &source)]);
            assert_eq!(found.len(), 1, "{source}: {found:?}");
            assert!(found[0].contains("`apply` silently discards `WorldEvent`"));
        }
    }
}

#[test]
fn forwarding_naming_and_unlisted_matches_stay_legal() {
    for body in [
        "match event { WorldEvent::Chat => show(), event => return Err(event) }",
        "match event { WorldEvent::Chat => show(), event => forward(event) }",
        "match event { WorldEvent::Chat => show(), _ => return Err(Unexpected) }",
        "match event { WorldEvent::Chat => show(), _ => warn() }",
        "match event { WorldEvent::Chat => true, _ => false }",
        "match event { WorldEvent::Chat => show(), WorldEvent::Time | WorldEvent::Weather => {} }",
        "match event { OtherEvent::Chat => show(), _ => {} }",
        "match WorldEvent::kind() { 1 => show(), _ => {} }",
    ] {
        let source = format!("fn apply() {{ {body} }}");
        let found = growth(&[], &[("a/src/lib.rs", &source)]);
        assert_eq!(found, [""; 0], "{body}");
    }
}

/// A discard may move with its function, but a second one in it or one elsewhere is new.
#[test]
fn existing_discards_are_kept_per_function() {
    let arm = "match event { WorldEvent::Chat => show(), _ => {} }";
    let one = format!("impl World {{ fn apply(&self) {{ {arm} }} }}");
    let two = format!("impl World {{ fn apply(&self) {{ {arm} {arm} }} }}");
    let elsewhere = format!("impl World {{ fn drain(&self) {{ {arm} }} }}");
    let before = [("a/src/lib.rs", &*one)];
    assert_eq!(growth(&before, &[("b/src/moved.rs", &*one)]), [""; 0]);
    assert_eq!(growth(&before, &[("a/src/lib.rs", &*two)]).len(), 2);
    assert_eq!(growth(&before, &[("a/src/lib.rs", &*elsewhere)]).len(), 1);
}

/// A test with the given extra attribute, inside an ordinary test module.
fn slow_test(attribute: &str) -> String {
    format!("#[cfg(test)] mod tests {{ #[test] {attribute} fn slow() {{}} }}")
}

#[test]
fn new_ignored_tests_need_a_listed_reason() {
    for attribute in [
        "#[ignore]",
        "#[ignore = \"flaky\"]",
        "#[ignore = \"benchmark\"]",
        "#[ignore = \"manual: \"]",
        "#[cfg_attr(windows, ignore)]",
        "#[cfg_attr(windows, ignore = \"flaky\")]",
    ] {
        let found = growth(&[], &[("a/src/lib.rs", &slow_test(attribute))]);
        assert_eq!(found.len(), 1, "{attribute}: {found:?}");
        assert!(
            found[0].starts_with("a/src/lib.rs:1: `slow` is ignored"),
            "{found:?}"
        );
    }
    for attribute in [
        "",
        "#[ignore = \"manual: requires hardware\"]",
        "#[ignore = \"benchmark: run explicitly\"]",
        "#[cfg_attr(windows, ignore = \"manual: requires a console\")]",
    ] {
        let found = growth(&[], &[("a/src/lib.rs", &slow_test(attribute))]);
        assert_eq!(found, [""; 0], "{attribute}");
    }
}

/// An existing reason may move with its test, but not change to another bad one or be copied.
#[test]
fn existing_ignored_tests_are_kept_by_name_and_reason() {
    let old = slow_test("#[ignore = \"offline timing\"]");
    let changed = slow_test("#[ignore = \"flaky\"]");
    let before = [("a/src/lib.rs", &*old)];
    assert_eq!(growth(&before, &[("b/tests/moved.rs", &*old)]), [""; 0]);
    assert_eq!(growth(&before, &[("a/src/lib.rs", &*changed)]).len(), 1);
    let found = growth(&before, &[before[0], ("b/src/lib.rs", &*old)]);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].starts_with("b/src/lib.rs:1:"), "{found:?}");
}

#[test]
fn new_mutable_statics_outside_edge_crates_fail() {
    for source in [
        "static mut STATE: u32 = 0;",
        "static STATE: Mutex<u8> = Mutex::new(0);",
        "pub static STATE: std::sync::RwLock<u8> = std::sync::RwLock::new(0);",
        "static STATE: OnceLock<u8> = OnceLock::new();",
        "static STATE: LazyLock<Mutex<u8>> = LazyLock::new(Mutex::default);",
        "use std::sync::Mutex as Lock; static STATE: Lock<u8> = Lock::new(0);",
        "type Shared = Mutex<u8>; static STATE: Shared = Mutex::new(0);",
        "fn get() { static STATE: OnceLock<u8> = OnceLock::new(); }",
        "thread_local! { static STATE: RefCell<u8> = const { RefCell::new(0) } }",
        "thread_local! { static STATE: RefCell<u8> = RefCell::new(0); }",
    ] {
        let found = growth(&[], &[("a/src/lib.rs", source)]);
        assert_eq!(found.len(), 1, "{source}: {found:?}");
        assert!(
            found[0].starts_with("a/src/lib.rs:1: static `STATE` is new global mutable state"),
            "{found:?}"
        );
        let edge = growth(&[], &[("edge/src/lib.rs", source)]);
        assert_eq!(edge, [""; 0], "{source}");
    }
}

#[test]
fn counters_tables_owned_state_and_test_locks_stay_legal() {
    for source in [
        "static NEXT: AtomicU64 = AtomicU64::new(0);",
        "static NAMES: [&str; 1] = [\"a\"];",
        "static TABLE: LazyLock<Vec<u8>> = LazyLock::new(Vec::new);",
        "struct Owner { state: Mutex<u8> }",
        "fn run() { let state = Mutex::new(0); }",
        "thread_local! { static CALLS: Cell<u8> = const { Cell::new(0) } }",
        "#[cfg(test)] static LOCK: Mutex<()> = Mutex::new(());",
        "#[cfg(test)] thread_local! { static SEEN: RefCell<u8> = RefCell::new(0); }",
        "#[cfg(test)] mod tests { static LOCK: Mutex<()> = Mutex::new(()); }",
    ] {
        let found = growth(&[], &[("a/src/lib.rs", source)]);
        assert_eq!(found, [""; 0], "{source}");
    }
}

#[test]
fn existing_mutable_statics_may_move_but_not_multiply() {
    let state = "static STATE: Mutex<u8> = Mutex::new(0);";
    let before = [("a/src/lib.rs", state)];
    assert_eq!(growth(&before, &[("b/src/moved.rs", state)]), [""; 0]);
    let found = growth(&before, &[before[0], ("b/src/lib.rs", state)]);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].starts_with("b/src/lib.rs:1:"), "{found:?}");
}

use super::*;
use crate::debt::{Sources, scan_tree};

/// The systems' parameters every fixture tree ends sessions with, and the resources they clear.
const SESSION: &str = "
#[derive(SystemParam)]
pub struct SessionWorld<'w, 's> {
    commands: Commands<'w, 's>,
    player: ResMut<'w, Player>,
    avatar: Option<ResMut<'w, Avatar>>,
    view: ViewState<'w>,
}
#[derive(SystemParam)]
struct ViewState<'w> { frame: ResMut<'w, Frame> }
#[derive(SystemParam)]
struct SessionResources<'w, 's> {
    state: crate::SessionWorld<'w, 's>,
    network: ResMut<'w, Network<Packs>>,
    #[cfg(test)]
    fixture: ResMut<'w, Fixture>,
}
#[derive(Resource)] struct Player(u8);
#[derive(Resource)] struct Avatar(u8);
#[derive(Resource)] struct Frame(u8);
#[derive(Resource)] struct Network<P>(P);
";
const INBOX: &str = "#[derive(Resource)] struct Inbox { a: u8 }";
const SESSION_INBOX: &str = "#[derive(Resource)] struct Inbox { a: u8 }
impl SessionScoped for Inbox { fn next_session(&mut self) -> Self { Self::default() } }";
const INSTALL: &str = "fn install(app: &mut App) { app.init_session_resource::<Inbox>(); }";

type Files<'a> = &'a [(&'a str, &'a str)];

/// Checks `after`, against `before` when given; both trees also hold `SESSION`.
fn check_trees(before: Option<Files>, after: Files) -> Vec<String> {
    let policy = toml::from_str::<Policy>(
        "production_rust_max = 1\nmodule_root_max = 1\npowershell_max = 1\ntest_max = 1\n[resource_lifetimes]\ncrates = ['app', 'client-*']\nending_param = 'SessionWorld'\n[[crates]]\nname = 'app'\npath = 'app'\n[[crates]]\nname = 'client-a'\npath = 'client-a'\n[[crates]]\nname = 'client-b'\npath = 'client-b'\n[[crates]]\nname = 'other'\npath = 'other'",
    )
    .unwrap();
    let scan = |files: Files| {
        let mut sources = Sources::new();
        for (path, source) in [("app/src/session.rs", SESSION)].iter().chain(files) {
            sources.insert((*path).to_owned(), (*source).to_owned());
        }
        scan_tree(&policy, &sources, None)
    };
    let mut diagnostics = Vec::new();
    check(
        &policy,
        &scan(after),
        before.map(scan).as_ref(),
        &mut diagnostics,
    );
    diagnostics
}

fn growth(before: Files, after: Files) -> Vec<String> {
    check_trees(Some(before), after)
}

fn misuse(after: Files) -> Vec<String> {
    check_trees(None, after)
}

#[test]
fn a_new_resource_must_state_its_lifetime() {
    for source in [
        INBOX,
        "#[derive(Default, bevy::prelude::Resource)] pub struct Inbox { a: u8 }",
        "#[cfg_attr(windows, derive(Resource))] struct Inbox { a: u8 }",
        "use bevy::prelude::Resource as Res; #[derive(Res)] struct Inbox { a: u8 }",
        "struct Inbox { a: u8 } impl Resource for Inbox {}",
        "#[derive(Resource)] enum Inbox { Empty, Full(u8) }",
        "fn install() { #[derive(Resource)] struct Inbox; }",
    ] {
        let found = growth(&[], &[("client-a/src/lib.rs", source)]);
        assert_eq!(found.len(), 1, "{source}: {found:?}");
        assert!(
            found[0].starts_with("client-a/src/lib.rs:1: resource `Inbox` is new"),
            "{found:?}"
        );
    }
}

#[test]
fn stated_core_test_and_uncovered_resources_pass() {
    for (path, source) in [
        (
            "app/src/lib.rs",
            "#[derive(Resource)] struct Inbox { a: u8 } impl ProcessScoped for Inbox {}",
        ),
        (
            "app/src/lib.rs",
            "use session_scope::ProcessScoped as Kept; #[derive(Resource)] struct Inbox; impl Kept for Inbox {}",
        ),
        ("app/src/lib.rs", "struct Inbox { a: u8 }"),
        (
            "app/src/lib.rs",
            "#[cfg(test)] #[derive(Resource)] struct Inbox;",
        ),
        (
            "app/src/lib.rs",
            "#[cfg(test)] mod tests { #[derive(Resource)] struct Inbox; }",
        ),
        (
            "app/src/lib.rs",
            "#[cfg_attr(test, derive(Resource))] struct Inbox;",
        ),
        ("app/src/tests.rs", INBOX),
        ("other/src/lib.rs", INBOX),
    ] {
        let found = growth(&[], &[(path, source)]);
        assert_eq!(found, [""; 0], "{path} {source}");
    }
    let session = [
        ("client-a/src/lib.rs", SESSION_INBOX),
        ("app/src/lib.rs", INSTALL),
    ];
    assert_eq!(growth(&[], &session), [""; 0]);
    // Every resource in `SESSION` is new and unmarked here, but an ending parameter writes it.
    let empty = [(
        "app/src/session.rs",
        "#[derive(SystemParam)] struct SessionWorld;",
    )];
    assert_eq!(growth(&empty, &[]), [""; 0]);
}

#[test]
fn an_existing_resource_must_state_its_lifetime_once_it_grows() {
    let before = [("client-a/src/lib.rs", INBOX)];
    let after = |source| growth(&before, &[("client-a/src/lib.rs", source)]);
    let wider = "#[derive(Resource)] struct Inbox { a: u8, b: u8 }";
    let found = after(wider);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].contains("`Inbox` grew from 1 to 2 fields"),
        "{found:?}"
    );

    let stated = format!("{wider} impl ProcessScoped for Inbox {{}}");
    for source in [
        INBOX,
        &stated,
        "#[derive(Resource)] struct Inbox;",
        "#[derive(Resource)] struct Inbox { a: u8, #[cfg(test)] b: u8 }",
    ] {
        assert_eq!(after(source), [""; 0], "{source}");
    }
}

#[test]
fn an_enum_grows_by_the_fields_of_its_variants() {
    let before = [(
        "app/src/lib.rs",
        "#[derive(Resource)] enum Stage { Idle, Live(u8) }",
    )];
    let unit = "#[derive(Resource)] enum Stage { Idle, Live(u8), Ended }";
    let field = "#[derive(Resource)] enum Stage { Idle { since: u8 }, Live(u8) }";
    assert_eq!(growth(&before, &[("app/src/lib.rs", unit)]), [""; 0]);
    assert_eq!(growth(&before, &[("app/src/lib.rs", field)]).len(), 1);
}

#[test]
fn a_resource_may_move_but_not_drop_its_lifetime() {
    let before = [("client-a/src/lib.rs", INBOX)];
    for path in ["client-a/src/inbox.rs", "client-b/src/lib.rs"] {
        assert_eq!(growth(&before, &[(path, INBOX)]), [""; 0], "{path}");
    }
    let stated = "#[derive(Resource)] struct Inbox { a: u8 } impl ProcessScoped for Inbox {}";
    let found = growth(&[("client-a/src/lib.rs", stated)], &before);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("lost its stated lifetime"), "{found:?}");
}

/// Neither an old type nor another type's marker may hide a new one of the same name.
#[test]
fn a_second_resource_of_the_same_name_is_new() {
    let stated = "#[derive(Resource)] struct Inbox { a: u8 } impl ProcessScoped for Inbox {}";
    let marker = "impl ProcessScoped for Inbox {}";
    for (before, after) in [
        (INBOX, vec![("client-a/src/lib.rs", INBOX)]),
        (stated, vec![("client-a/src/lib.rs", stated)]),
        (INBOX, vec![("client-a/src/lib.rs", stated)]),
    ] {
        let before = [("client-a/src/lib.rs", before)];
        for path in ["client-b/src/lib.rs", "client-a/src/other.rs"] {
            let mut after = after.clone();
            after.push((path, INBOX));
            let found = growth(&before, &after);
            assert_eq!(found.len(), 1, "{path}: {found:?}");
            assert!(
                found[0].starts_with(&format!("{path}:1: resource `Inbox` is new")),
                "{found:?}"
            );
        }
    }
    // One marker cannot say which of two types it is for unless it is beside one.
    let ambiguous = [
        ("client-a/src/one.rs", INBOX),
        ("client-a/src/two.rs", INBOX),
        ("client-a/src/lib.rs", marker),
    ];
    assert_eq!(growth(&[], &ambiguous).len(), 2);
    let elsewhere = [
        ("client-a/src/one.rs", INBOX),
        ("client-a/src/lib.rs", marker),
    ];
    assert_eq!(growth(&[], &elsewhere), [""; 0]);
}

#[test]
fn a_resource_states_only_one_lifetime() {
    let both = format!("{SESSION_INBOX} impl ProcessScoped for Inbox {{}} {INSTALL}");
    let found = misuse(&[("app/src/lib.rs", &both)]);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].contains("`Inbox` is both `SessionScoped` and `ProcessScoped`"),
        "{found:?}"
    );
}

#[test]
fn session_resources_need_a_session_install() {
    for call in [
        "app.init_session_resource::<Inbox>()",
        "app.insert_session_resource(Inbox { a: 1 })",
        "app.insert_session_resource(client_a::Inbox::new(1))",
        "app.insert_session_resource(Inbox)",
        "app.insert_session_resource::<Inbox>(inbox)",
        "SessionScopeExt::init_session_resource::<Inbox>(app)",
        "SessionScopeExt::insert_session_resource(app, Inbox(1))",
    ] {
        let install = format!("fn install(app: &mut App) {{ {call}; }}");
        let found = misuse(&[
            ("client-a/src/lib.rs", SESSION_INBOX),
            ("app/src/lib.rs", &install),
        ]);
        assert_eq!(found, [""; 0], "{call}");
    }
    let tested = format!("#[cfg(test)] mod tests {{ {INSTALL} }}");
    for install in [
        "",
        &tested,
        "fn install(app: &mut App) { app.init_session_resource::<Other>(); }",
        "fn install(app: &mut App) { app.insert_session_resource(inbox); }",
        "fn install(app: &mut App) { #[cfg(test)] app.init_session_resource::<Inbox>(); }",
    ] {
        let found = misuse(&[
            ("client-a/src/lib.rs", SESSION_INBOX),
            ("app/src/lib.rs", install),
        ]);
        assert_eq!(found.len(), 1, "{install}: {found:?}");
        assert!(
            found[0].starts_with(
                "client-a/src/lib.rs:1: `Inbox` is `SessionScoped` but nothing installs it"
            ),
            "{found:?}"
        );
    }
}

/// A second, plain install would leave the resource out of the restart in one host.
#[test]
fn session_resources_reject_plain_installs() {
    let check = |install: &str| {
        let install = format!("{INSTALL} {install}");
        misuse(&[
            ("client-a/src/lib.rs", SESSION_INBOX),
            ("app/src/lib.rs", &install),
        ])
    };
    for call in [
        "app.init_resource::<Inbox>()",
        "app.add_plugins(Plugin).init_resource::<client_a::Inbox>()",
        "world.get_resource_or_init::<Inbox>()",
        "world.insert_resource(Inbox { a: 1 })",
        "world.insert_resource(Inbox(1))",
        "world.insert_resource(client_a::Inbox::new(1))",
        "world.insert_resource(<Inbox as Default>::default())",
        "World::insert_resource(world, Inbox::default())",
    ] {
        let found = check(&format!("fn plain() {{ {call}; }}"));
        assert_eq!(found.len(), 1, "{call}: {found:?}");
        assert!(
            found[0].starts_with(
                "app/src/lib.rs:1: `Inbox` is `SessionScoped`, so a plain install never restarts it"
            ),
            "{found:?}"
        );
    }
    let alias = "type Mail = client_a::Inbox; fn plain() { app.init_resource::<Mail>(); }";
    assert_eq!(check(alias).len(), 1);
    for legal in [
        "fn plain() { app.init_resource::<Other>(); }",
        "#[test] fn plain() { app.init_resource::<Inbox>(); }",
        // This crate's own `Inbox` is another type.
        "#[derive(Resource)] struct Inbox; fn plain() { app.init_resource::<Inbox>(); }",
    ] {
        let found = misuse(&[
            ("client-a/src/lib.rs", SESSION_INBOX),
            ("client-b/src/lib.rs", legal),
            ("app/src/lib.rs", INSTALL),
        ]);
        assert_eq!(found, [""; 0], "{legal}");
    }
}

/// The core is read from the ending parameters, including the ones they hold or are held by.
#[test]
fn a_resource_the_ending_system_clears_is_not_session_scoped() {
    for name in ["Player", "Avatar", "Frame", "Network"] {
        let marked = format!(
            "{SESSION} impl SessionScoped for {name} {{}} fn install(app: &mut App) {{ app.init_session_resource::<{name}>(); }} fn end(session: SessionWorld) {{}}"
        );
        let found = misuse(&[("app/src/session.rs", &marked)]);
        assert_eq!(found.len(), 1, "{name}: {found:?}");
        assert!(
            found[0].contains(&format!(
                "`{name}` is `SessionScoped`, but a system that ends a session writes it"
            )),
            "{found:?}"
        );
    }
}

#[test]
fn a_system_that_ends_a_session_never_writes_a_session_resource() {
    let check = |system: &str| {
        let system = format!("{INSTALL}\n{system}");
        misuse(&[
            ("client-a/src/lib.rs", SESSION_INBOX),
            ("app/src/lib.rs", &system),
        ])
    };
    for system in [
        "fn end(state: SessionWorld, inbox: ResMut<Inbox>) {}",
        "fn end(session: SessionResources, inbox: ResMut<client_a::Inbox>) {}",
        "fn end(state: SessionWorld, inbox: Option<ResMut<'_, Inbox>>) {}",
        "fn end(session: &mut SessionResources<'_, '_>, inbox: &mut ResMut<Inbox>) {}",
        "fn end(both: ParamSet<(SessionWorld, ResMut<Inbox>)>) {}",
        "fn end() { app.add_systems(Update, |state: SessionWorld, inbox: ResMut<Inbox>| {}); }",
        "#[derive(SystemParam)] struct Mail<'w> { inbox: ResMut<'w, Inbox> } fn end(state: SessionWorld, mail: Mail) {}",
    ] {
        let found = check(system);
        assert_eq!(found.len(), 1, "{system}: {found:?}");
        assert!(
            found[0].starts_with("app/src/lib.rs:2: `end` can end a session and writes `Inbox`"),
            "{found:?}"
        );
    }
    for system in [
        "fn end(state: SessionWorld, inbox: Res<Inbox>) {}",
        "fn end(state: SessionWorld, player: ResMut<Other>) {}",
        "fn drain(inbox: ResMut<Inbox>) {}",
        "#[cfg(test)] fn end(state: SessionWorld, inbox: ResMut<Inbox>) {}",
        "fn end(state: SessionWorld, #[cfg(test)] inbox: ResMut<Inbox>) {}",
    ] {
        assert_eq!(check(system), [""; 0], "{system}");
    }
}

#[test]
fn macros_may_not_hide_a_resource() {
    for source in [
        "macro_rules! resource { ($name:ident) => { #[derive(Clone, Resource)] struct $name; } }",
        "macro_rules! resource { ($name:ident) => { #[cfg_attr(windows, derive(bevy::prelude::Resource))] struct $name; } }",
        "macro_rules! resource { ($name:ident) => { impl Resource for $name {} } }",
        "wrap! { #[derive(Resource)] struct Inbox; }",
    ] {
        let found = misuse(&[("client-a/src/lib.rs", source)]);
        assert_eq!(found.len(), 1, "{source}: {found:?}");
        assert!(
            found[0].starts_with("client-a/src/lib.rs:1: a macro hides a `Resource`"),
            "{found:?}"
        );
    }
    for source in [
        "macro_rules! plain { ($name:ident) => { #[derive(Clone)] struct $name; } }",
        "macro_rules! read { ($name:ident) => { fn $name(value: Res<Resource>) {} } }",
        "#[cfg(test)] macro_rules! resource { () => { #[derive(Resource)] struct Inbox; } }",
    ] {
        let found = misuse(&[("client-a/src/lib.rs", source)]);
        assert_eq!(found, [""; 0], "{source}");
    }
}

/// A renamed parameter or crate must not switch the rules off.
#[test]
fn the_policy_names_real_items() {
    let found = misuse(&[("app/src/session.rs", "struct SessionWorld;")]);
    assert_eq!(
        found,
        ["resource_lifetimes: `SessionWorld` is not a `SystemParam` in the covered crates"]
    );
    let policy = toml::from_str::<Policy>(
        "production_rust_max = 1\nmodule_root_max = 1\npowershell_max = 1\ntest_max = 1\n[resource_lifetimes]\ncrates = ['app', 'gone-*']\nending_param = 'SessionWorld'\n[[crates]]\nname = 'app'\npath = 'app'",
    )
    .unwrap();
    let sources = Sources::from([("app/src/session.rs".to_owned(), SESSION.to_owned())]);
    let mut diagnostics = Vec::new();
    check(
        &policy,
        &scan_tree(&policy, &sources, None),
        None,
        &mut diagnostics,
    );
    assert_eq!(
        diagnostics,
        ["resource_lifetimes: `gone-*` matches no registered crate"]
    );
}

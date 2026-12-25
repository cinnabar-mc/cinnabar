//! Holds the WIT contract to the mod API rules in `AGENTS.md`.

use super::*;
use mod_host::ModGrants;
use semantic_input::Action;
use std::collections::HashSet;
use wit_parser::{TypeId, World, WorldItem, WorldKey};

/// Resolved-action types kept for built mods, as interface, type and members. They never grow:
/// new input is raw state from `read-controls` and `read-bindings`.
const FROZEN: [(&str, &str, &[&str]); 3] = [
    // The result of the deprecated `read-movement-input`.
    (
        "gameplay",
        "movement-input",
        &["right", "forward", "jump", "sneak", "sprint"],
    ),
    ("action-filter", "filtered-action", &["attack", "item-use"]),
    ("action-filter", "held", &["attack", "item-use"]),
];

/// Every breach of the input, handler and grant rules.
fn violations(resolve: &Resolve) -> Vec<String> {
    let mut found = Vec::new();
    check_frozen(resolve, &mut found);
    check_observed_input(resolve, &mut found);
    check_handlers(resolve, &mut found);
    check_grant_names(resolve, &mut found);
    found
}

/// The type's interface or world, and its name.
fn qualified(resolve: &Resolve, id: TypeId) -> (&str, &str) {
    let ty = &resolve.types[id];
    let owner = match ty.owner {
        TypeOwner::Interface(id) => resolve.interfaces[id].name.as_deref(),
        TypeOwner::World(id) => Some(resolve.worlds[id].name.as_str()),
        TypeOwner::None => None,
    };
    (
        owner.unwrap_or_default(),
        ty.name.as_deref().unwrap_or_default(),
    )
}

/// The parts of a type with their names, which are empty for unnamed parts. A flag is a bool.
fn members(kind: &TypeDefKind) -> Vec<(&str, Option<Type>)> {
    match kind {
        TypeDefKind::Record(record) => record
            .fields
            .iter()
            .map(|field| (field.name.as_str(), Some(field.ty)))
            .collect(),
        TypeDefKind::Flags(flags) => flags
            .flags
            .iter()
            .map(|flag| (flag.name.as_str(), Some(Type::Bool)))
            .collect(),
        TypeDefKind::Variant(variant) => variant
            .cases
            .iter()
            .map(|case| (case.name.as_str(), case.ty))
            .collect(),
        TypeDefKind::Enum(cases) => cases
            .cases
            .iter()
            .map(|case| (case.name.as_str(), None))
            .collect(),
        TypeDefKind::Tuple(tuple) => tuple.types.iter().map(|ty| ("", Some(*ty))).collect(),
        TypeDefKind::Result(result) => vec![("", result.ok), ("", result.err)],
        TypeDefKind::Map(key, value) => vec![("", Some(*key)), ("", Some(*value))],
        TypeDefKind::Option(ty)
        | TypeDefKind::List(ty)
        | TypeDefKind::FixedLengthList(ty, _)
        | TypeDefKind::Type(ty) => vec![("", Some(*ty))],
        TypeDefKind::Future(ty) | TypeDefKind::Stream(ty) => vec![("", *ty)],
        TypeDefKind::Resource | TypeDefKind::Handle(_) | TypeDefKind::Unknown => Vec::new(),
    }
}

/// Whether a type is a bool, possibly aliased, optional or fallible.
fn is_bool(resolve: &Resolve, ty: Type) -> bool {
    match ty {
        Type::Bool => true,
        Type::Id(id) => match &resolve.types[id].kind {
            TypeDefKind::Type(ty) | TypeDefKind::Option(ty) => is_bool(resolve, *ty),
            TypeDefKind::Result(result) => result.ok.is_some_and(|ty| is_bool(resolve, ty)),
            _ => false,
        },
        _ => false,
    }
}

/// Whether consecutive words of a name spell a player action, as in `jump-held`.
fn names_action(name: &str) -> bool {
    let words: Vec<_> = name.split('-').collect();
    (0..words.len()).any(|start| {
        (start + 1..=words.len())
            .any(|end| Action::from_binding_name(&words[start..end].join("-")).is_some())
    })
}

fn check_frozen(resolve: &Resolve, found: &mut Vec<String>) {
    for (_, interface) in resolve.interfaces.iter() {
        for (owner, name, allowed) in FROZEN {
            if interface.name.as_deref() != Some(owner) {
                continue;
            }
            let Some(id) = interface.types.get(name) else {
                continue;
            };
            let current: Vec<_> = members(&resolve.types[*id].kind)
                .into_iter()
                .map(|(member, _)| member)
                .collect();
            if current != allowed {
                found.push(format!(
                    "{owner}.{name} is frozen at {allowed:?} but has {current:?}"
                ));
            }
        }
    }
}

/// Rejects bools named after a player action in anything the host tells a mod: the results of
/// imports and the parameters of exports. What a mod asks for may name actions.
fn check_observed_input(resolve: &Resolve, found: &mut Vec<String>) {
    let imports = resolve
        .interfaces
        .iter()
        .flat_map(|(_, interface)| interface.functions.values());
    let world_imports = resolve
        .worlds
        .iter()
        .flat_map(|(_, world)| world.imports.values().filter_map(function));
    let mut observed: Vec<_> = imports
        .chain(world_imports)
        .filter_map(|function| Some((function.name.clone(), function.result?)))
        .collect();
    for (_, world) in resolve.worlds.iter() {
        for function in world.exports.values().filter_map(function) {
            observed.extend(
                function
                    .params
                    .iter()
                    .map(|param| (format!("{}-{}", function.name, param.name), param.ty)),
            );
        }
    }
    let mut pending = Vec::new();
    for (name, ty) in observed {
        if is_bool(resolve, ty) && names_action(&name) {
            found.push(format!("{name} reports a resolved action"));
        }
        pending.push(ty);
    }
    let mut seen = HashSet::new();
    while let Some(ty) = pending.pop() {
        let Type::Id(id) = ty else { continue };
        if !seen.insert(id) {
            continue;
        }
        let (owner, name) = qualified(resolve, id);
        let frozen = FROZEN
            .iter()
            .any(|(interface, ty, _)| (*interface, *ty) == (owner, name));
        for (member, ty) in members(&resolve.types[id].kind) {
            let Some(ty) = ty else { continue };
            if !frozen && is_bool(resolve, ty) && names_action(member) {
                found.push(format!("{owner}.{name}.{member} reports a resolved action"));
            }
            pending.push(ty);
        }
    }
}

fn function(item: &WorldItem) -> Option<&wit_parser::Function> {
    match item {
        WorldItem::Function(function) => Some(function),
        WorldItem::Interface { .. } | WorldItem::Type { .. } => None,
    }
}

/// The record a type names, through `use` aliases.
fn record(resolve: &Resolve, ty: Type) -> Option<TypeId> {
    let Type::Id(id) = ty else { return None };
    match &resolve.types[id].kind {
        TypeDefKind::Record(_) => Some(id),
        TypeDefKind::Type(ty) => record(resolve, *ty),
        _ => None,
    }
}

/// Requires each `handle-<event>` export to take and return one `<event>-context` record and to
/// have an `<event>-handler` world that holds nothing else, so components can compose handlers.
fn check_handlers(resolve: &Resolve, found: &mut Vec<String>) {
    for (_, interface) in resolve.interfaces.iter() {
        for name in interface.functions.keys() {
            if name.starts_with("handle-") {
                found.push(format!("{name} must be a world export, not an import"));
            }
        }
    }
    for (_, world) in resolve.worlds.iter() {
        for handler in world.exports.values().filter_map(function) {
            let Some(event) = handler.name.strip_prefix("handle-") else {
                continue;
            };
            let context = match handler.params.as_slice() {
                [context] => record(resolve, context.ty),
                _ => None,
            };
            let named = context.is_some_and(|id| {
                resolve.types[id].name.as_deref() == Some(format!("{event}-context").as_str())
            });
            if !named || context != handler.result.and_then(|ty| record(resolve, ty)) {
                found.push(format!(
                    "{} must take and return one {event}-context record",
                    handler.name
                ));
            }
            let cancels = context.is_none_or(|id| {
                members(&resolve.types[id].kind)
                    .iter()
                    .all(|(name, ty)| *name != "cancelled" || *ty == Some(Type::Bool))
            });
            if !cancels {
                found.push(format!("{event}-context.cancelled must be a bool"));
            }
            let own_world = format!("{event}-handler");
            if !resolve.worlds.iter().any(|(_, world)| {
                world.name == own_world && holds_only(resolve, world, &handler.name)
            }) {
                found.push(format!(
                    "{} needs a world {own_world} that exports only it and imports no functions",
                    handler.name
                ));
            }
        }
    }
}

fn holds_only(resolve: &Resolve, world: &World, export: &str) -> bool {
    world.exports.len() == 1
        && world
            .exports
            .contains_key(&WorldKey::Name(export.to_owned()))
        && world.imports.values().all(|item| match item {
            WorldItem::Interface { id, .. } => resolve.interfaces[*id].functions.is_empty(),
            WorldItem::Function(_) => false,
            WorldItem::Type { .. } => true,
        })
}

/// Requires every grant a `Grants:` line names to exist. Paired client parts are left out: their
/// `server-experience` imports name the signed bundle's own permissions.
fn check_grant_names(resolve: &Resolve, found: &mut Vec<String>) {
    let grants: BTreeSet<_> = ModGrants::CAPABILITIES
        .iter()
        .map(|grant| grant.name)
        .collect();
    for (_, interface) in resolve.interfaces.iter() {
        if interface
            .package
            .is_some_and(|id| resolve.packages[id].name.name == "server-experience")
        {
            continue;
        }
        let docs = interface.docs.contents.as_deref().unwrap_or_default();
        for line in docs
            .lines()
            .filter_map(|line| line.trim().strip_prefix("Grants: "))
        {
            for grant in line.split('`').skip(1).step_by(2) {
                if !grants.contains(grant) {
                    found.push(format!(
                        "{} names unknown grant {grant}",
                        interface.name.as_deref().unwrap_or_default()
                    ));
                }
            }
        }
    }
}

/// Differences between the host's grants and the table in the grants guide, by name and label.
fn grant_list_differences(guide: &str) -> Vec<String> {
    let documented: Vec<_> = guide
        .lines()
        .filter_map(|line| {
            let (name, rest) = line.strip_prefix("| `")?.split_once("` | ")?;
            Some((name, rest.split_once(" | ")?.0))
        })
        .collect();
    let grants: Vec<_> = ModGrants::CAPABILITIES
        .iter()
        .map(|grant| (grant.name, grant.label))
        .collect();
    let missing = grants
        .iter()
        .filter(|grant| !documented.contains(grant))
        .map(|(name, _)| format!("{name} is not documented"));
    let unknown = documented
        .iter()
        .filter(|grant| !grants.contains(grant))
        .map(|(name, _)| format!("{name} is not a grant"));
    missing.chain(unknown).collect()
}

fn grants_guide() -> String {
    fs::read_to_string(repository().join("docs/modding/src/guides/grants.md")).unwrap()
}

#[test]
fn the_contract_follows_the_mod_api_rules() {
    let resolve = resolve(&repository()).unwrap();
    assert_eq!(violations(&resolve), [""; 0]);
    for (owner, name, _) in FROZEN {
        assert!(
            resolve.interfaces.iter().any(|(_, interface)| {
                interface.name.as_deref() == Some(owner) && interface.types.contains_key(name)
            }),
            "{owner}.{name} is gone; drop it from FROZEN"
        );
    }
}

/// A new grant must be added to the guide on purpose, so grants stay few and broad.
#[test]
fn every_grant_is_documented() {
    let guide = grants_guide();
    assert_eq!(grant_list_differences(&guide), [""; 0]);
    let removed: String = guide
        .lines()
        .filter(|line| !line.starts_with("| `camera` |"))
        .map(|line| format!("{line}\n"))
        .collect();
    assert_eq!(
        grant_list_differences(&removed),
        ["camera is not documented"]
    );
    assert_eq!(
        grant_list_differences(&format!("{guide}\n| `teleport` | Teleport | Anything |\n")),
        ["teleport is not a grant"]
    );
}

#[test]
fn unknown_grant_names_fail() {
    let resolve = fixture("/// Grants: `hud` or `teleport`.\ninterface api {}");
    assert_eq!(violations(&resolve), ["api names unknown grant teleport"]);
}

#[test]
fn observed_action_bools_fail() {
    for body in [
        "record controls { focused: bool, jump-held: bool } read: func() -> controls;",
        "record controls { attack-held: option<bool> } read: func() -> result<controls, string>;",
        "record row { sprint: bool } record controls { rows: list<row> } read: func() -> controls;",
        "flags controls { sneak-held } read: func() -> option<controls>;",
        "sneak-held: func() -> bool;",
        "pick-item-pressed: func() -> result<bool, string>;",
    ] {
        let found = violations(&fixture(&format!("interface input {{ {body} }}")));
        assert_eq!(found.len(), 1, "{body}: {found:?}");
        assert!(
            found[0].ends_with("reports a resolved action"),
            "{body}: {found:?}"
        );
    }
    let found = violations(&fixture(
        "world mod { export input-changed: func(jump-held: bool); }",
    ));
    assert_eq!(found, ["input-changed-jump-held reports a resolved action"]);
}

#[test]
fn raw_state_and_requested_actions_pass() {
    for body in [
        "record controls { focused: bool, keys-held: list<string> } read: func() -> controls;",
        "record actor { sneaking: bool, attack-distance: f32 } read: func() -> actor;",
        "record intents { jump: bool, sprint: bool } set: func(intents: intents) -> result<_, string>;",
    ] {
        let found = violations(&fixture(&format!("interface input {{ {body} }}")));
        assert_eq!(found, [""; 0], "{body}");
    }
}

#[test]
fn frozen_action_types_cannot_grow() {
    for body in [
        "interface gameplay { record movement-input { right: f32, forward: f32, jump: bool, sneak: bool, sprint: bool, attack: bool } }",
        "interface action-filter { enum filtered-action { attack, item-use, jump } }",
        "interface action-filter { record held { attack: bool, item-use: bool, jump: bool } }",
    ] {
        let found = violations(&fixture(body));
        assert_eq!(found.len(), 1, "{body}: {found:?}");
        assert!(found[0].contains("is frozen at"), "{found:?}");
    }
}

/// A handler contract whose context, signature and own world can each be broken.
fn handler(context: &str, signature: &str, world: &str) -> Vec<String> {
    violations(&fixture(&format!(
        "interface landing-handling {{ record landing-context {{ {context} }} }}\n\
         interface host {{ call: func(); }}\n\
         world {world} export handle-landing: func{signature}; }}"
    )))
}

#[test]
fn handlers_return_their_context_from_their_own_world() {
    const CONTEXT: &str = "height: f32, cancelled: bool";
    const SIGNATURE: &str = "(ctx: landing-context) -> landing-context";
    const WORLD: &str = "landing-handler { use landing-handling.{landing-context};";
    assert_eq!(handler(CONTEXT, SIGNATURE, WORLD), [""; 0]);
    for signature in [
        "(ctx: landing-context)",
        "(ctx: landing-context) -> bool",
        "(ctx: landing-context, extra: u32) -> landing-context",
        "(height: f32) -> f32",
    ] {
        assert_eq!(
            handler(CONTEXT, signature, WORLD),
            ["handle-landing must take and return one landing-context record"],
            "{signature}"
        );
    }
    assert_eq!(
        handler("cancelled: u32", SIGNATURE, WORLD),
        ["landing-context.cancelled must be a bool"]
    );
    for world in [
        "everything { use landing-handling.{landing-context};",
        "landing-handler { import host; use landing-handling.{landing-context};",
        "landing-handler { export init: func(); use landing-handling.{landing-context};",
    ] {
        let found = handler(CONTEXT, SIGNATURE, world);
        assert_eq!(found.len(), 1, "{world}: {found:?}");
        assert!(
            found[0].contains("needs a world landing-handler"),
            "{found:?}"
        );
    }
    assert_eq!(
        violations(&fixture("interface host { handle-landing: func(); }")),
        ["handle-landing must be a world export, not an import"]
    );
}

//! Structural debt that may only shrink: compared with the merge base, never with a stored count.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    rc::Rc,
};

use crate::{
    ArchitectureError,
    parallel::Parsed,
    paths::{crate_roots, owning_crate},
    policy::Policy,
    rust_scope::{inherited_test_files, test_support_features},
};

mod base;
mod lifetimes;
mod scan;
#[cfg(test)]
mod tests;

use scan::{FileScan, Site};

/// Repository-relative Rust sources of one tree.
type Sources = BTreeMap<String, String>;

/// One source's text and debt, which is `None` when it does not parse.
pub(super) struct DebtScan {
    text: String,
    scan: Option<FileScan>,
}

impl DebtScan {
    pub(super) fn of(source: &Parsed, policy: &Policy, test_features: &BTreeSet<String>) -> Self {
        let scan = source.file.as_ref().ok().map(|file| {
            FileScan::of(
                source.relative,
                file,
                test_features,
                &policy.event_discards.enums,
                declares_lifetimes(policy, source.relative),
            )
        });
        Self {
            text: source.source.to_owned(),
            scan,
        }
    }
}

/// Rejects new or growing God types, discarded-event arms, unexplained `#[ignore]`s, mutable
/// statics and resources of unstated lifetime since `base`'s merge base with `HEAD`. Without a
/// base it checks that the policy names real items and that session resources are used safely.
pub(super) fn check_debt(
    root: &Path,
    policy: &Policy,
    files: impl Iterator<Item = (String, DebtScan)>,
    base: Option<&str>,
    diagnostics: &mut Vec<String>,
) -> Result<(), ArchitectureError> {
    if policy.god_types.is_none()
        && policy.event_discards.enums.is_empty()
        && policy.ignored_tests.reasons.is_empty()
        && policy.global_state.is_none()
        && policy.resource_lifetimes.is_none()
    {
        return Ok(());
    }
    for edge in policy
        .global_state
        .iter()
        .flat_map(|rules| &rules.edge_crates)
    {
        if !policy.crate_rules.iter().any(|rule| rule.name == *edge) {
            diagnostics.push(format!(
                "global_state: edge crate `{edge}` is not a registered crate"
            ));
        }
    }
    let (mut sources, mut scans) = (Sources::new(), Scans::new());
    for (relative, DebtScan { text, scan }) in files {
        scans.extend(scan.map(|scan| (relative.clone(), Rc::new(scan))));
        sources.insert(relative, text);
    }
    for event in &policy.event_discards.enums {
        if !scans.values().any(|scan| scan.enums.contains(event)) {
            diagnostics.push(format!(
                "event_discards: enum `{event}` is not defined in the repository"
            ));
        }
    }
    let before = match base {
        Some(base) => {
            let before = base::sources(root, policy, base)?;
            Some(scan_tree(policy, &before, Some((&sources, &scans))))
        }
        None => None,
    };
    if let Some(before) = &before {
        Debt::measure(policy, &scans).report_growth(
            &Debt::measure(policy, before),
            policy,
            diagnostics,
        );
    }
    lifetimes::check(policy, &scans, before.as_ref(), diagnostics);
    Ok(())
}

type Scans = BTreeMap<String, Rc<FileScan>>;

/// Whether the resource rules cover the crate that owns `path`.
fn declares_lifetimes(policy: &Policy, path: &str) -> bool {
    policy.resource_lifetimes.as_ref().is_some_and(|rules| {
        owning_crate(&crate_roots(policy), path)
            .is_some_and(|(_, name)| lifetimes::covers(rules, name))
    })
}

/// Scans every parseable file, reusing `known` scans of unchanged sources. Other checks report
/// the files that do not parse.
fn scan_tree(policy: &Policy, sources: &Sources, known: Option<(&Sources, &Scans)>) -> Scans {
    let features = test_support_features(policy);
    sources
        .iter()
        .filter_map(|(path, source)| {
            let reused = known
                .filter(|(sources, _)| sources.get(path) == Some(source))
                .and_then(|(_, scans)| scans.get(path).cloned());
            let scan = reused.or_else(|| {
                let events = &policy.event_discards.enums;
                let resources = declares_lifetimes(policy, path);
                FileScan::parse(path, source, &features, events, resources).map(Rc::new)
            })?;
            Some((path.clone(), scan))
        })
        .collect()
}

/// The scans of files outside inherited test scope.
fn production_files(scans: &Scans) -> Vec<(&String, &Rc<FileScan>)> {
    let modules: BTreeMap<PathBuf, &Rc<FileScan>> = scans
        .iter()
        .map(|(path, scan)| (PathBuf::from(path), scan))
        .collect();
    let test_files = inherited_test_files(
        modules
            .iter()
            .map(|(path, scan)| (path, scan.test, scan.modules.as_slice())),
    );
    scans
        .iter()
        .filter(|(path, scan)| !scan.test && !test_files.contains(Path::new(path)))
        .collect()
}

/// A type over both God-type limits.
struct GodType {
    location: String,
    fields: usize,
    files: usize,
}

/// One struct definition and the production files that can mutate it.
struct Definition<'a> {
    package: Option<&'a str>,
    path: &'a str,
    line: usize,
    fields: usize,
    files: BTreeSet<&'a str>,
    mutates_itself: bool,
}

/// The path and line of every finding by its key.
type Sites = BTreeMap<(String, String), Vec<(String, usize)>>;

/// Debt keyed by item name, so moving a file or crate is not new debt.
struct Debt {
    god_types: BTreeMap<String, GodType>,
    discards: Sites,
    /// Ignored tests whose reason has no listed prefix.
    ignores: Sites,
    /// Mutable statics outside the edge crates.
    globals: Sites,
}

impl Debt {
    fn measure(policy: &Policy, scans: &Scans) -> Self {
        let production = production_files(scans);
        let reasons = &policy.ignored_tests.reasons;
        let mut ignores = collect_sites(scans.iter(), |scan| &scan.ignores);
        ignores.retain(|(_, reason), _| !reasons.is_empty() && !explains(reason, reasons));
        let roots = crate_roots(policy);
        let globals = policy.global_state.as_ref().map(|rules| {
            let inner = production.iter().copied().filter(|(path, _)| {
                owning_crate(&roots, path)
                    .is_none_or(|(_, name)| !rules.edge_crates.iter().any(|edge| edge == name))
            });
            collect_sites(inner, |scan| &scan.globals)
        });
        Self {
            god_types: god_types(policy, &production),
            discards: collect_sites(production.iter().copied(), |scan| &scan.discards),
            ignores,
            globals: globals.unwrap_or_default(),
        }
    }

    fn report_growth(&self, before: &Self, policy: &Policy, diagnostics: &mut Vec<String>) {
        if let Some(limits) = &policy.god_types {
            for (name, now) in &self.god_types {
                let old = before.god_types.get(name);
                // Moving fields out is progress even when their new owner adds a file.
                let grew = old.is_none_or(|old| {
                    now.fields > old.fields || (now.fields == old.fields && now.files > old.files)
                });
                if grew {
                    let history = old.map_or("within the limits".to_owned(), |old| {
                        format!("{} fields and {} files", old.fields, old.files)
                    });
                    diagnostics.push(format!(
                        "{}: `{name}` has {} fields and is mutated from {} files (limits {} and {}; merge base: {history}); split it into sub-states that own their fields and `&mut self` methods",
                        now.location, now.fields, now.files, limits.fields, limits.files,
                    ));
                }
            }
        }
        for added in added_sites(&self.discards, &before.discards) {
            let (event, function) = added.key;
            diagnostics.push(format!(
                "{}: catch-all arm in `{function}` silently discards `{event}` ({} here, {} at the merge base); name the ignored variants or handle the event",
                added.location, added.now, added.before,
            ));
        }
        for added in added_sites(&self.ignores, &before.ignores) {
            let (function, reason) = added.key;
            let given = if reason.is_empty() {
                "without a reason".to_owned()
            } else {
                format!("as {reason:?}")
            };
            diagnostics.push(format!(
                "{}: `{function}` is ignored {given}; start the reason with one of {:?} and say why, or let the test run",
                added.location, policy.ignored_tests.reasons,
            ));
        }
        for added in added_sites(&self.globals, &before.globals) {
            diagnostics.push(format!(
                "{}: static `{}` is new global mutable state; give it an owner that is passed in, use `LazyLock` for a fixed table, or move it to an edge crate",
                added.location, added.key.1,
            ));
        }
    }
}

/// Groups the chosen findings of `files` by key.
fn collect_sites<'a>(
    files: impl Iterator<Item = (&'a String, &'a Rc<FileScan>)>,
    sites: impl Fn(&FileScan) -> &[Site],
) -> Sites {
    let mut found = Sites::new();
    for (path, scan) in files {
        for site in sites(scan) {
            found
                .entry(site.key.clone())
                .or_default()
                .push((path.clone(), site.line));
        }
    }
    found
}

/// A finding in a file that gained some of its key.
struct AddedSite<'a> {
    key: &'a (String, String),
    location: String,
    now: usize,
    before: usize,
}

/// Findings whose key occurs more often than in `before`, only in the files that gained them.
fn added_sites<'a>(now: &'a Sites, before: &Sites) -> Vec<AddedSite<'a>> {
    fn count(sites: &[(String, usize)], path: &str) -> usize {
        sites.iter().filter(|(other, _)| other == path).count()
    }
    let mut added = Vec::new();
    for (key, sites) in now {
        let old = before.get(key).map(Vec::as_slice).unwrap_or_default();
        if sites.len() <= old.len() {
            continue;
        }
        for (path, line) in sites {
            if count(sites, path) > count(old, path) {
                added.push(AddedSite {
                    key,
                    location: format!("{path}:{line}"),
                    now: sites.len(),
                    before: old.len(),
                });
            }
        }
    }
    added
}

/// Whether an `#[ignore]` reason has a listed prefix followed by an explanation.
fn explains(reason: &str, prefixes: &[String]) -> bool {
    prefixes.iter().any(|prefix| {
        reason
            .strip_prefix(prefix.as_str())
            .is_some_and(|rest| !rest.trim().is_empty())
    })
}

/// Finds types with `&mut self` methods that reach both policy limits.
fn god_types(
    policy: &Policy,
    production: &[(&String, &Rc<FileScan>)],
) -> BTreeMap<String, GodType> {
    let Some(limits) = &policy.god_types else {
        return BTreeMap::new();
    };
    let roots = crate_roots(policy);
    let package = |path: &str| owning_crate(&roots, path).map(|(_, name)| name);
    let mut definitions = BTreeMap::<&str, Vec<Definition>>::new();
    for (path, scan) in production {
        for ty in &scan.structs {
            definitions.entry(&ty.name).or_default().push(Definition {
                package: package(path),
                path,
                line: ty.line,
                fields: ty.fields,
                files: BTreeSet::new(),
                mutates_itself: false,
            });
        }
    }
    for (path, scan) in production {
        for name in &scan.mutated {
            if let Some(definition) = definitions
                .get_mut(name.as_str())
                .and_then(|named| nearest(named, package(path), path))
            {
                definition.files.insert(path);
                definition.mutates_itself |= scan.self_mutating.contains(name);
            }
        }
    }
    let mut found = BTreeMap::<String, GodType>::new();
    for (name, definition) in definitions
        .into_iter()
        .flat_map(|(name, named)| named.into_iter().map(move |definition| (name, definition)))
    {
        let god = GodType {
            location: format!("{}:{}", definition.path, definition.line),
            fields: definition.fields,
            files: definition.files.len(),
        };
        if definition.mutates_itself
            && god.fields >= limits.fields
            && god.files >= limits.files
            && found
                .get(name)
                .is_none_or(|other| (other.fields, other.files) < (god.fields, god.files))
        {
            found.insert(name.to_owned(), god);
        }
    }
    found
}

/// The definition a name in `path` most likely means: the closest one in its own crate, or the
/// only one in the repository.
fn nearest<'d, 'a>(
    named: &'d mut [Definition<'a>],
    package: Option<&str>,
    path: &str,
) -> Option<&'d mut Definition<'a>> {
    if !named.iter().any(|definition| definition.package == package) {
        return match named {
            [only] => Some(only),
            _ => None,
        };
    }
    let shared = |other: &str| {
        path.split('/')
            .zip(other.split('/'))
            .take_while(|(left, right)| left == right)
            .count()
    };
    named
        .iter_mut()
        .filter(|definition| definition.package == package)
        .max_by_key(|definition| (definition.path == path, shared(definition.path)))
}

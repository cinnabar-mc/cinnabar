//! Structural debt that may only shrink: compared with the merge base, never with a stored count.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    rc::Rc,
};

use crate::{
    ArchitectureError,
    paths::{crate_roots, owning_crate, relative_slash},
    policy::Policy,
    read,
    rust_scope::inherited_test_files,
};

mod base;
mod scan;
#[cfg(test)]
mod tests;

use scan::FileScan;

/// Repository-relative Rust sources of one tree.
type Sources = BTreeMap<String, String>;

/// Rejects new or growing God types and new discarded-event arms since `base`'s merge base with
/// `HEAD`. Without a base it only checks that the policy names real enums.
pub(super) fn check_debt(
    root: &Path,
    policy: &Policy,
    files: &[PathBuf],
    base: Option<&str>,
    diagnostics: &mut Vec<String>,
) -> Result<(), ArchitectureError> {
    if policy.god_types.is_none() && policy.event_discards.enums.is_empty() {
        return Ok(());
    }
    let mut sources = Sources::new();
    for path in files {
        let relative = relative_slash(root, path);
        if relative.ends_with(".rs") {
            sources.insert(relative, read(path)?);
        }
    }
    let scans = scan_tree(policy, &sources, None);
    for event in &policy.event_discards.enums {
        if !scans.values().any(|scan| scan.enums.contains(event)) {
            diagnostics.push(format!(
                "event_discards: enum `{event}` is not defined in the repository"
            ));
        }
    }
    if let Some(base) = base {
        let before = base::sources(root, policy, base)?;
        let before = scan_tree(policy, &before, Some((&sources, &scans)));
        Debt::measure(policy, &scans).report_growth(
            &Debt::measure(policy, &before),
            policy,
            diagnostics,
        );
    }
    Ok(())
}

type Scans = BTreeMap<String, Rc<FileScan>>;

/// Scans every parseable file, reusing `known` scans of unchanged sources. Other checks report
/// the files that do not parse.
fn scan_tree(policy: &Policy, sources: &Sources, known: Option<(&Sources, &Scans)>) -> Scans {
    let features = policy
        .crate_rules
        .iter()
        .flat_map(|rule| rule.test_support_features.iter().cloned())
        .collect();
    sources
        .iter()
        .filter_map(|(path, source)| {
            let reused = known
                .filter(|(sources, _)| sources.get(path) == Some(source))
                .and_then(|(_, scans)| scans.get(path).cloned());
            let scan = reused.or_else(|| {
                FileScan::parse(path, source, &features, &policy.event_discards.enums).map(Rc::new)
            })?;
            Some((path.clone(), scan))
        })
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

/// Debt keyed by item name, so moving a file or crate is not new debt.
struct Debt {
    god_types: BTreeMap<String, GodType>,
    /// Locations of discarding arms by enum and enclosing function.
    discards: BTreeMap<(String, String), Vec<String>>,
}

impl Debt {
    fn measure(policy: &Policy, scans: &Scans) -> Self {
        let modules: BTreeMap<PathBuf, &Rc<FileScan>> = scans
            .iter()
            .map(|(path, scan)| (PathBuf::from(path), scan))
            .collect();
        let test_files = inherited_test_files(
            modules
                .iter()
                .map(|(path, scan)| (path, scan.test, scan.modules.as_slice())),
        );
        let production: Vec<_> = scans
            .iter()
            .filter(|(path, scan)| !scan.test && !test_files.contains(Path::new(path)))
            .collect();

        let mut discards = BTreeMap::<_, Vec<_>>::new();
        for (path, scan) in &production {
            for discard in &scan.discards {
                discards
                    .entry((discard.event.clone(), discard.function.clone()))
                    .or_default()
                    .push(format!("{path}:{}", discard.line));
            }
        }
        Self {
            god_types: god_types(policy, &production),
            discards,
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
        for ((event, function), locations) in &self.discards {
            let old = before
                .discards
                .get(&(event.clone(), function.clone()))
                .map_or(0, Vec::len);
            if locations.len() > old {
                for location in locations {
                    diagnostics.push(format!(
                        "{location}: catch-all arm in `{function}` silently discards `{event}` ({} here, {old} at the merge base); name the ignored variants or handle the event",
                        locations.len(),
                    ));
                }
            }
        }
    }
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

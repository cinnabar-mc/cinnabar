//! Makes each ECS resource say how long its data lives, so none silently outlives its session.

use std::collections::{BTreeMap, BTreeSet};

use super::{Scans, production_files};
use crate::{
    paths::{crate_roots, owning_crate},
    policy::{Policy, ResourceLifetimeRules},
};

pub(super) mod scan;
#[cfg(test)]
mod tests;

use scan::{Borrower, Borrows, Claim, LifetimeScan};

/// Whether `rules` cover the crate `name`.
pub(super) fn covers(rules: &ResourceLifetimeRules, name: &str) -> bool {
    rules.crates.iter().any(|listed| matches(listed, name))
}

fn matches(listed: &str, name: &str) -> bool {
    match listed.strip_suffix('*') {
        Some(prefix) => name.starts_with(prefix),
        None => listed == name,
    }
}

/// Checks how session resources are installed and written and, given the scans `before` a
/// change, that each resource it adds or widens has a stated lifetime.
pub(super) fn check(
    policy: &Policy,
    scans: &Scans,
    before: Option<&Scans>,
    diagnostics: &mut Vec<String>,
) {
    let Some(rules) = &policy.resource_lifetimes else {
        return;
    };
    for listed in &rules.crates {
        if !policy
            .crate_rules
            .iter()
            .any(|rule| matches(listed, &rule.name))
        {
            diagnostics.push(format!(
                "resource_lifetimes: `{listed}` matches no registered crate"
            ));
        }
    }
    let now = Lifetimes::measure(policy, rules, scans);
    if !now.params.contains_key(rules.ending_param.as_str()) {
        diagnostics.push(format!(
            "resource_lifetimes: `{}` is not a `SystemParam` in the covered crates",
            rules.ending_param
        ));
    }
    now.report_misuse(diagnostics);
    if let Some(before) = before {
        now.report_unstated(&Lifetimes::measure(policy, rules, before), diagnostics);
    }
}

/// One covered production file.
struct Source<'a> {
    package: &'a str,
    path: &'a str,
    scan: &'a LifetimeScan,
}

struct Resource<'a> {
    package: &'a str,
    path: &'a str,
    name: &'a str,
    line: usize,
    fields: usize,
    /// Derives or implements `Resource`.
    declared: bool,
    session: bool,
    process: bool,
    /// Written by a system that ends a session, which clears it at once instead.
    core: bool,
}

impl Resource<'_> {
    fn stated(&self) -> bool {
        self.session || self.process || self.core
    }

    fn location(&self) -> String {
        format!("{}:{}", self.path, self.line)
    }
}

/// A `SystemParam` and the crate its field types are named in.
struct Param<'a> {
    package: &'a str,
    path: &'a str,
    param: &'a Borrower,
}

/// The resources of one tree and everything that installs or borrows them.
struct Lifetimes<'a> {
    ending_param: &'a str,
    sources: Vec<Source<'a>>,
    params: BTreeMap<&'a str, Vec<Param<'a>>>,
    resources: Vec<Resource<'a>>,
}

impl<'a> Lifetimes<'a> {
    fn measure(policy: &'a Policy, rules: &'a ResourceLifetimeRules, scans: &'a Scans) -> Self {
        let roots = crate_roots(policy);
        let sources: Vec<_> = production_files(scans)
            .into_iter()
            .filter_map(|(path, scan)| {
                let (_, package) = owning_crate(&roots, path)?;
                covers(rules, package).then_some(Source {
                    package,
                    path,
                    scan: &scan.lifetimes,
                })
            })
            .collect();
        let mut params = BTreeMap::<&str, Vec<Param>>::new();
        for source in &sources {
            for param in &source.scan.params {
                params.entry(&param.name).or_default().push(Param {
                    package: source.package,
                    path: source.path,
                    param,
                });
            }
        }
        let mut lifetimes = Self {
            ending_param: &rules.ending_param,
            resources: resources(&sources),
            sources,
            params,
        };
        for index in lifetimes.core() {
            lifetimes.resources[index].core = true;
        }
        lifetimes
    }

    /// Indices of the resources written by any `SystemParam` that can end a session.
    fn core(&self) -> BTreeSet<usize> {
        self.params
            .values()
            .flatten()
            .filter(|param| {
                param.param.name == self.ending_param
                    || self.ends_session(param.package, &param.param.borrows)
            })
            .flat_map(|param| self.written(param.package, &param.param.borrows))
            .collect()
    }

    /// `borrows` and those of every `SystemParam` it holds, each with the crate naming its types.
    fn nested(&self, package: &'a str, borrows: &'a Borrows) -> Vec<(&'a str, &'a Borrows)> {
        let mut found = vec![(package, borrows)];
        let mut seen = BTreeSet::new();
        let mut next = 0;
        while let Some(&(package, borrows)) = found.get(next) {
            next += 1;
            for name in &borrows.named {
                let Some(params) = self.params.get(name.as_str()) else {
                    continue;
                };
                for param in nearest(params, package, |param| param.package) {
                    if seen.insert((param.path, param.param.line)) {
                        found.push((param.package, &param.param.borrows));
                    }
                }
            }
        }
        found
    }

    fn ends_session(&self, package: &'a str, borrows: &'a Borrows) -> bool {
        self.nested(package, borrows)
            .iter()
            .any(|(_, borrows)| borrows.named.contains(self.ending_param))
    }

    /// Indices of the resources behind every `ResMut` in `borrows`, nested ones included.
    fn written(&self, package: &'a str, borrows: &'a Borrows) -> BTreeSet<usize> {
        self.nested(package, borrows)
            .into_iter()
            .flat_map(|(package, borrows)| {
                borrows
                    .written
                    .iter()
                    .flat_map(move |name| self.named(package, name))
            })
            .collect()
    }

    /// Indices of the resources `name` may mean in `package`.
    fn named(&self, package: &str, name: &str) -> Vec<usize> {
        let named: Vec<_> = self
            .resources
            .iter()
            .enumerate()
            .filter(|(_, resource)| resource.name == name)
            .map(|(index, resource)| (index, resource.package))
            .collect();
        nearest(&named, package, |item| item.1)
            .map(|(index, _)| *index)
            .collect()
    }

    /// Reports session resources whose restart would be missed or would erase the next session.
    fn report_misuse(&self, diagnostics: &mut Vec<String>) {
        let mut installed = BTreeSet::new();
        for source in &self.sources {
            for install in &source.scan.installs {
                let named = self.named(source.package, &install.name);
                if install.session {
                    installed.extend(named);
                } else if named.iter().any(|index| self.resources[*index].session) {
                    diagnostics.push(format!(
                        "{}:{}: `{}` is `SessionScoped`, so a plain install never restarts it; use `init_session_resource` or `insert_session_resource`",
                        source.path, install.line, install.name,
                    ));
                }
            }
            for line in &source.scan.macros {
                diagnostics.push(format!(
                    "{}:{line}: a macro hides a `Resource` from the lifetime check; declare the type outside it",
                    source.path,
                ));
            }
            for function in &source.scan.functions {
                if !self.ends_session(source.package, &function.borrows) {
                    continue;
                }
                for index in self.written(source.package, &function.borrows) {
                    let resource = &self.resources[index];
                    // One in the core is reported once, where it is declared.
                    if resource.session && !resource.core {
                        diagnostics.push(format!(
                            "{}:{}: `{}` can end a session and writes `{}`, whose deferred restart would erase that write; write it from another system",
                            source.path, function.line, function.name, resource.name,
                        ));
                    }
                }
            }
        }
        for (index, resource) in self.resources.iter().enumerate() {
            let location = resource.location();
            let name = resource.name;
            if resource.session && resource.process {
                diagnostics.push(format!(
                    "{location}: `{name}` is both `SessionScoped` and `ProcessScoped`; keep the one that is true"
                ));
            }
            if resource.session && resource.core {
                diagnostics.push(format!(
                    "{location}: `{name}` is `SessionScoped`, but a system that ends a session writes it and the deferred restart would erase that write; clear it in `{}` instead",
                    self.ending_param,
                ));
            }
            if resource.session && !installed.contains(&index) {
                diagnostics.push(format!(
                    "{location}: `{name}` is `SessionScoped` but nothing installs it with `init_session_resource::<{name}>` or `insert_session_resource::<{name}>`, so it never restarts"
                ));
            }
        }
    }

    /// Reports resources without a stated lifetime that are new, wider or had one in `before`.
    fn report_unstated(&self, before: &Lifetimes, diagnostics: &mut Vec<String>) {
        for (resource, old) in paired(&self.resources, &before.resources) {
            if resource.stated() {
                continue;
            }
            let change = match old {
                None => "is new".to_owned(),
                Some(old) if resource.fields > old.fields => {
                    format!("grew from {} to {} fields", old.fields, resource.fields)
                }
                Some(old) if old.stated() => "lost its stated lifetime".to_owned(),
                Some(_) => continue,
            };
            diagnostics.push(format!(
                "{}: resource `{}` {change}; beside it, implement `SessionScoped` if it holds one session's data or `ProcessScoped` if it never does",
                resource.location(), resource.name,
            ));
        }
    }
}

/// Every resource in `sources`, with the lifetime its own crate states for it.
fn resources<'a>(sources: &[Source<'a>]) -> Vec<Resource<'a>> {
    let mut found = Vec::new();
    for source in sources {
        found.extend(source.scan.types.iter().map(|ty| Resource {
            package: source.package,
            path: source.path,
            name: &ty.name,
            line: ty.line,
            fields: ty.fields,
            declared: ty.derives_resource,
            session: false,
            process: false,
            core: false,
        }));
    }
    for source in sources {
        for site in &source.scan.claims {
            let mut claimed = claimed(&found, source, &site.name);
            if claimed.is_empty() {
                // Its declaration is ambiguous or hidden, so the claim stands for it.
                claimed.push(found.len());
                found.push(Resource {
                    package: source.package,
                    path: source.path,
                    name: &site.name,
                    line: site.line,
                    fields: 0,
                    declared: true,
                    session: false,
                    process: false,
                    core: false,
                });
            }
            for index in claimed {
                let resource = &mut found[index];
                resource.declared = true;
                resource.session |= site.claim == Claim::Session;
                resource.process |= site.claim == Claim::Process;
            }
        }
    }
    found.retain(|resource| resource.declared);
    found
}

/// Indices of the types an `impl` in `source` is for: those in its own file, or else the only
/// one in its crate, preferring resources. Coherence keeps such an `impl` in its type's crate.
fn claimed(types: &[Resource], source: &Source, name: &str) -> Vec<usize> {
    let named: Vec<_> = types
        .iter()
        .enumerate()
        .filter(|(_, ty)| ty.package == source.package && ty.name == name)
        .collect();
    let select = |keep: &dyn Fn(&Resource) -> bool| -> Vec<usize> {
        named
            .iter()
            .filter(|(_, ty)| keep(ty))
            .map(|(index, _)| *index)
            .collect()
    };
    let beside = select(&|ty| ty.path == source.path);
    if !beside.is_empty() {
        return beside;
    }
    [select(&|_| true), select(&|ty| ty.declared)]
        .into_iter()
        .find(|only| only.len() == 1)
        .unwrap_or_default()
}

/// The items of `package`, or every item when it has none.
fn nearest<'i, T>(
    items: &'i [T],
    package: &str,
    of: impl Fn(&T) -> &str,
) -> impl Iterator<Item = &'i T> {
    let own = items.iter().any(|item| of(item) == package);
    items.iter().filter(move |item| !own || of(item) == package)
}

/// Pairs each resource with the one of the same name it was before: in the same file, then in
/// the same crate, then anywhere. A moved type keeps its pair and a second one gets none.
fn paired<'n, 'b>(
    now: &'n [Resource<'n>],
    before: &'b [Resource<'b>],
) -> Vec<(&'n Resource<'n>, Option<&'b Resource<'b>>)> {
    let mut old = BTreeMap::<&str, Vec<&Resource>>::new();
    for resource in before {
        old.entry(resource.name).or_default().push(resource);
    }
    let mut pairs: Vec<_> = now.iter().map(|resource| (resource, None)).collect();
    let steps: [fn(&Resource, &Resource) -> bool; 3] = [
        |now, old| now.path == old.path,
        |now, old| now.package == old.package,
        |_, _| true,
    ];
    for same in steps {
        for (resource, pair) in &mut pairs {
            if pair.is_none()
                && let Some(left) = old.get_mut(resource.name)
                && let Some(index) = left.iter().position(|old| same(resource, old))
            {
                *pair = Some(left.remove(index));
            }
        }
    }
    pairs
}

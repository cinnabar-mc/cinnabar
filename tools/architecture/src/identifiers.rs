use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use syn::visit::Visit;

use crate::{
    ArchitectureError,
    parallel::Parsed,
    paths::{in_tree, is_rust},
    policy::{IdentifierRules, Policy},
    read,
    rust_scope::{
        inherited_test_files, is_rust_test, reachable_production_files, test_support_features,
    },
};

mod scan;
mod scopes;
mod targets;
#[cfg(test)]
mod tests;

use scan::RustScan;
use targets::Targets;

/// Pinned full identifiers, bare spellings, and affixes shared by distinct names.
struct Vocabulary {
    full: BTreeSet<String>,
    bare: BTreeSet<String>,
    affixes: BTreeSet<String>,
}

impl Vocabulary {
    /// Derives bare names and proper affixes after deduplicating all vocabulary domains.
    fn new(full: BTreeSet<String>) -> Self {
        let bare: BTreeSet<String> = full
            .iter()
            .map(|name| {
                name.split_once(':')
                    .map_or(name.as_str(), |(_, bare)| bare)
                    .to_owned()
            })
            .collect();
        let mut counts = BTreeMap::<String, usize>::new();
        for name in &bare {
            let mut affixes = BTreeSet::new();
            for (index, _) in name.char_indices().skip(1) {
                affixes.insert(name[..index].to_owned());
                affixes.insert(name[index..].to_owned());
            }
            for affix in affixes {
                *counts.entry(affix).or_default() += 1;
            }
        }
        Self {
            full,
            bare,
            affixes: counts
                .into_iter()
                .filter_map(|(affix, count)| (count >= 2).then_some(affix))
                .collect(),
        }
    }

    /// Loads policy-selected text columns and decodes registries with the owning asset codec.
    fn load(
        root: &Path,
        rules: &IdentifierRules,
        diagnostics: &mut Vec<String>,
    ) -> Result<Self, ArchitectureError> {
        let mut full = BTreeSet::new();
        for source in &rules.vocabularies {
            for (line, row) in read(&root.join(&source.path))?.lines().enumerate() {
                if row.is_empty() || row.starts_with('#') {
                    continue;
                }
                match row
                    .split('\t')
                    .nth(source.column)
                    .filter(|name| !name.is_empty())
                {
                    Some(name) => {
                        full.insert(name.to_owned());
                    }
                    None => diagnostics.push(format!(
                        "{}:{}: missing identifier vocabulary column {}",
                        source.path,
                        line + 1,
                        source.column
                    )),
                }
            }
        }
        for relative in &rules.block_registries {
            let path = root.join(relative);
            let bytes =
                fs::read(&path).map_err(|source| ArchitectureError::Read { path, source })?;
            let records = assets::registry_header_protocol(&bytes)
                .and_then(|protocol| assets::read_registry_for_protocol(&bytes, protocol));
            match records {
                Ok(records) => full.extend(records.iter().map(|record| record.name.to_string())),
                Err(error) => diagnostics.push(format!(
                    "{relative}: cannot read identifier block registry: {error}"
                )),
            }
        }
        if full.is_empty() {
            diagnostics.push("identifier_literals: the pinned vocabulary is empty".into());
        }
        Ok(Self::new(full))
    }
}

/// What every source is scanned against.
pub(super) struct Identifiers {
    vocabulary: Vocabulary,
    features: BTreeSet<String>,
    targets: Targets,
}

/// The identifier literals of one source, or why it does not parse.
pub(super) struct IdentifierScan<'a>(Result<RustScan<'a>, String>);

impl Identifiers {
    /// Returns `None` when the policy configures no identifier rules.
    pub(super) fn load(
        root: &Path,
        policy: &Policy,
        files: &[PathBuf],
        diagnostics: &mut Vec<String>,
    ) -> Result<Option<Self>, ArchitectureError> {
        let rules = &policy.identifier_literals;
        if rules.vocabularies.is_empty()
            && rules.block_registries.is_empty()
            && rules.owners.is_empty()
            && rules.baselines.is_empty()
            && policy.identifier_literal_exceptions.is_empty()
        {
            return Ok(None);
        }
        Ok(Some(Self {
            vocabulary: Vocabulary::load(root, rules, diagnostics)?,
            features: test_support_features(policy),
            targets: targets::production_targets(root, policy, files, diagnostics)?,
        }))
    }

    /// Whether `path` is Rust, which a Cargo target can be under any extension.
    pub(super) fn covers(&self, path: &Path) -> bool {
        is_rust(path) || self.is_target(&canonical(path))
    }

    fn is_target(&self, canonical: &Path) -> bool {
        self.targets.production.contains(canonical) || self.targets.development.contains(canonical)
    }

    pub(super) fn scan(&self, source: &Parsed) -> IdentifierScan<'_> {
        IdentifierScan(match source.file {
            Ok(file) => {
                let crate_root = self.is_target(&canonical(source.path));
                let mut scan =
                    RustScan::new(source.path, crate_root, &self.features, &self.vocabulary);
                scan.visit_file(file);
                Ok(scan)
            }
            Err(error) => Err(format!(
                "{}:{}: cannot parse Rust for identifier_literals: {error}",
                source.relative,
                error.span().start().line
            )),
        })
    }
}

fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// Checks production literals against pinned vocabularies and per-file migration budgets.
pub(super) fn check_identifiers<'a>(
    policy: &Policy,
    Identifiers { targets, .. }: &Identifiers,
    sources: impl Iterator<Item = (&'a PathBuf, String, IdentifierScan<'a>)>,
    diagnostics: &mut Vec<String>,
) {
    let rules = &policy.identifier_literals;
    let mut scans = BTreeMap::new();
    for (path, relative, scan) in sources {
        match scan.0 {
            Ok(scan) => {
                scans.insert(canonical(path), (relative, scan));
            }
            Err(error) => diagnostics.push(error),
        }
    }
    let test_files = inherited_test_files(scans.iter().map(|(path, (relative, scan))| {
        (
            path,
            scan.file_test
                || is_rust_test(relative)
                || targets::development_path(relative)
                || targets.development.contains(path),
            scan.modules.as_slice(),
        )
    }));
    let production_files = reachable_production_files(
        scans
            .iter()
            .map(|(path, (_, scan))| (path, scan.file_test, scan.modules.as_slice())),
        targets.production.iter().cloned(),
    );
    let mut used = vec![false; policy.identifier_literal_exceptions.len()];
    let mut exception_keys = BTreeSet::new();
    for exception in &policy.identifier_literal_exceptions {
        if exception.reason.trim().is_empty() {
            diagnostics.push(format!(
                "{}: identifier literal exception needs a reason",
                exception.path
            ));
        }
        if !exception_keys.insert((&exception.path, &exception.literal)) {
            diagnostics.push(format!(
                "{}: duplicate identifier literal exception for {:?}",
                exception.path, exception.literal
            ));
        }
    }
    let mut counts = BTreeMap::new();
    for (path, (relative, scan)) in scans {
        if scan.file_test
            || ((is_rust_test(&relative)
                || targets::development_path(&relative)
                || targets.development.contains(&path)
                || test_files.contains(&path))
                && !production_files.contains(&path))
            || rules.owners.iter().any(|owner| {
                if owner.ends_with('/') {
                    in_tree(&relative, owner)
                } else {
                    relative == owner.trim_start_matches("./")
                }
            })
        {
            continue;
        }
        let mut violations = Vec::new();
        for violation in scan
            .violations
            .into_values()
            .filter(|violation| !violation.test)
        {
            if let Some(index) = policy
                .identifier_literal_exceptions
                .iter()
                .position(|entry| entry.path == relative && entry.literal == violation.literal)
            {
                used[index] = true;
            } else {
                violations.push(violation);
            }
        }
        counts.insert(relative.clone(), violations.len());
        let budget = rules
            .baselines
            .iter()
            .find(|entry| entry.path == relative)
            .map_or(0, |entry| entry.max);
        if violations.len() > budget {
            diagnostics.push(format!("{relative}: identifier_literals count {} exceeds budget {budget}; observed baseline: {{ path = {relative:?}, max = {} }}", violations.len(), violations.len()));
            for violation in violations {
                diagnostics.push(format!("{relative}:{}: identifier_literals rejects {:?}; use the facts owner or a reasoned literal exception", violation.line, violation.literal));
            }
        }
    }
    for (exception, used) in policy.identifier_literal_exceptions.iter().zip(used) {
        if !used {
            diagnostics.push(format!(
                "{}: unused identifier literal exception for {:?}",
                exception.path, exception.literal
            ));
        }
    }
    check_budgets(rules, &counts, diagnostics);
}

/// Rejects duplicate budgets; falling counts remain valid and can reduce the policy budget.
fn check_budgets(
    rules: &IdentifierRules,
    counts: &BTreeMap<String, usize>,
    diagnostics: &mut Vec<String>,
) {
    let mut paths = BTreeSet::new();
    for entry in &rules.baselines {
        if !paths.insert(&entry.path) {
            diagnostics.push(format!(
                "{}: duplicate identifier_literals budget",
                entry.path
            ));
        }
        if !counts.contains_key(&entry.path) {
            diagnostics.push(format!(
                "{}: unused identifier_literals budget; remove this entry",
                entry.path
            ));
        }
    }
}

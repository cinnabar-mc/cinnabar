//! Witnesses add evidence without changing a gate's status.

use std::{
    collections::BTreeSet,
    fs,
    path::{Component, Path},
};

use parity::witness::ParityWitness;

use super::Ledger;
use crate::{
    ArchitectureError,
    paths::relative_slash,
    policy::Policy,
    read,
    versioned_data::{Target, read_target},
};

/// Only visible TOML files are witnesses. The repository artifact check covers other files.
pub(super) fn check_directory(
    root: &Path,
    directory: &Path,
    policy: &Policy,
    ledger: &Ledger,
    diagnostics: &mut Vec<String>,
) -> Result<(), ArchitectureError> {
    let failed = |source| ArchitectureError::Read {
        path: directory.to_path_buf(),
        source,
    };
    if directory.is_symlink() {
        diagnostics.push(format!(
            "{}: witness directory cannot be a symlink",
            relative_slash(root, directory)
        ));
        return Ok(());
    }
    if !directory.try_exists().map_err(failed)? {
        return Ok(());
    }
    let mut paths = Vec::new();
    for entry in fs::read_dir(directory).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        if !entry.file_name().as_encoded_bytes().starts_with(b".")
            && entry.path().extension().is_some_and(|ext| ext == "toml")
        {
            paths.push(entry.path());
        }
    }
    if paths.is_empty() {
        return Ok(());
    }
    let Some(mut checks) = Checks::new(root, policy, ledger, diagnostics)? else {
        return Ok(());
    };
    paths.sort();
    for path in paths {
        checks.check_file(&path, None, diagnostics)?;
    }
    Ok(())
}

pub(super) struct Checks<'a> {
    root: &'a Path,
    target: Target,
    known: BTreeSet<&'a str>,
    ids: BTreeSet<String>,
}

impl<'a> Checks<'a> {
    /// Resolves the target and the complete set of permissible references once per check.
    pub(super) fn new(
        root: &'a Path,
        policy: &Policy,
        ledger: &'a Ledger,
        diagnostics: &mut Vec<String>,
    ) -> Result<Option<Self>, ArchitectureError> {
        let Some(rules) = &policy.versioned_data else {
            diagnostics.push("witnesses need a versioned_data target".into());
            return Ok(None);
        };
        let Some(target) = read_target(root, rules, diagnostics)? else {
            return Ok(None);
        };
        let known = ledger
            .gates
            .iter()
            .map(|g| g.id.as_str())
            .chain(ledger.gaps.iter().map(|g| g.id.as_str()))
            .collect();
        Ok(Some(Self {
            root,
            target,
            known,
            ids: BTreeSet::new(),
        }))
    }

    /// Checks the filename, references and optionally a private fixture supplied to the CLI.
    pub(super) fn check_file(
        &mut self,
        path: &Path,
        fixture: Option<&[u8]>,
        diagnostics: &mut Vec<String>,
    ) -> Result<(), ArchitectureError> {
        let file = relative_slash(self.root, path);
        if path.extension().is_none_or(|ext| ext != "toml") || path.is_symlink() || !path.is_file()
        {
            diagnostics.push(format!(
                "{file}: only regular witness TOML files are allowed, no assets"
            ));
            return Ok(());
        }
        let witness = match toml::from_str::<ParityWitness>(&read(path)?) {
            Ok(value) => value,
            Err(error) => {
                diagnostics.push(format!("{file}: {error}"));
                return Ok(());
            }
        };
        if let Err(error) = witness.validate(self.target.wire_protocol, &self.target.game_version) {
            diagnostics.push(format!("{file}: {error}"));
        }
        if path.file_stem().and_then(|v| v.to_str()) != Some(witness.id.as_str()) {
            diagnostics.push(format!(
                "{file}: filename must match witness id {}",
                witness.id
            ));
        }
        if !self.ids.insert(witness.id.clone()) {
            diagnostics.push(format!("{file}: duplicate witness id {}", witness.id));
        }
        for id in &witness.gap_ids {
            if !self.known.contains(id.as_str()) {
                diagnostics.push(format!("{file}: unknown gap or gate {id}"));
            }
        }
        if !has_test(self.root, &witness.test) {
            diagnostics.push(format!("{file}: no repository test {}", witness.test));
        }
        if let Some(bytes) = fixture
            && let Err(error) = witness.verify_fixture(bytes)
        {
            diagnostics.push(format!("{file}: {error}"));
        }
        Ok(())
    }
}

/// Resolves file.rs::module::test without following a path outside the checkout.
fn has_test(root: &Path, reference: &str) -> bool {
    let Some((path, symbol)) = reference.split_once("::") else {
        return false;
    };
    if !path.ends_with(".rs")
        || !Path::new(path)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
    {
        return false;
    }
    let (Ok(root), Ok(file)) = (root.canonicalize(), root.join(path).canonicalize()) else {
        return false;
    };
    file.starts_with(root)
        && fs::read_to_string(file).is_ok_and(|text| {
            syn::parse_file(&text).is_ok_and(|source| contains_test(&source.items, symbol))
        })
}

/// Resolve inline modules exactly so a comment or ordinary helper cannot stand in for a test.
fn contains_test(items: &[syn::Item], symbol: &str) -> bool {
    items
        .iter()
        .any(|item| match (item, symbol.split_once("::")) {
            (syn::Item::Mod(module), Some((name, rest))) if module.ident == name => module
                .content
                .as_ref()
                .is_some_and(|(_, children)| contains_test(children, rest)),
            (syn::Item::Fn(function), None) if function.sig.ident == symbol => {
                function.attrs.iter().any(|attr| {
                    attr.path()
                        .segments
                        .last()
                        .is_some_and(|segment| segment.ident == "test")
                }) && !function
                    .attrs
                    .iter()
                    .any(|attr| attr.path().is_ident("ignore"))
            }
            _ => false,
        })
}

#[cfg(test)]
mod tests;

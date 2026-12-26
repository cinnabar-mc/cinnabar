use std::{
    fs,
    path::{Path, PathBuf},
};

mod artifacts;
pub mod completion_plan;
mod conditions;
mod contracts;
mod debt;
mod dependencies;
mod doc_budgets;
mod identifiers;
mod input_owner;
mod markers;
mod material_evidence;
mod modules;
mod parallel;
mod paths;
mod platforms;
mod policy;
mod reads;
mod reexports;
mod rust_scope;
mod sources;
mod timing;
mod versioned_data;
mod workspace_docs;

use dependencies::check_dependencies;
use markers::check_markers;
use parallel::scan_sources;
use paths::{crate_roots, ignored_directory, is_rust, is_vendored, relative_slash};
use policy::Policy;
use rust_scope::support_features;
use sources::{check_artifacts, check_sources};
use timing::{TimingScan, check_timing};

#[derive(Debug, thiserror::Error)]
pub enum ArchitectureError {
    #[error("failed to read {path}: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("failed to parse {path}: {source}")]
    Policy {
        path: PathBuf,
        source: toml::de::Error,
    },
    #[error("git {command} failed: {message}")]
    Git { command: String, message: String },
}

/// One check, which appends the violations it finds.
type Check<'a> = &'a (dyn Fn(&mut Vec<String>) -> Result<(), ArchitectureError> + Sync);

/// Loads the repository's configured paths and checks.
fn read_policy(policy_path: &Path) -> Result<Policy, ArchitectureError> {
    let policy_text = read(policy_path)?;
    toml::from_str::<Policy>(&policy_text).map_err(|source| ArchitectureError::Policy {
        path: policy_path.to_path_buf(),
        source,
    })
}

/// Returns every policy violation in the working tree, sorted.
pub fn check_repository(root: &Path, policy_path: &Path) -> Result<Vec<String>, ArchitectureError> {
    check_repository_since(root, policy_path, None)
}

/// Like [`check_repository`], also rejecting structural debt added since the merge base of the
/// git revision `base` and `HEAD`.
pub fn check_repository_since(
    root: &Path,
    policy_path: &Path,
    base: Option<&str>,
) -> Result<Vec<String>, ArchitectureError> {
    let policy = read_policy(policy_path)?;
    let mut files = match git_visible_files(root) {
        Some(files) => files
            .into_iter()
            .filter(|path| {
                let relative = relative_slash(root, path);
                !ignored_directory(&relative) && !is_vendored(&relative, &policy)
            })
            .collect(),
        None => {
            let mut files = Vec::new();
            collect_files(root, root, &policy, &mut files)?;
            files
        }
    };
    files.sort();

    let (policy, files) = (&policy, files.as_slice());
    // Checks are independent, and the final sort fixes the order of what they find.
    let checks: [Check; 16] = [
        &|found| {
            check_vendor_records(root, policy, found);
            Ok(())
        },
        &|found| {
            check_artifacts(root, policy, files, found);
            Ok(())
        },
        &|found| artifacts::check_binary_artifacts(root, policy, files, found),
        &|found| check_sources(root, policy, files, found),
        &|found| contracts::check_contracts(root, policy, files, found),
        &|found| reexports::check_reexports(root, policy, files, found),
        &|found| check_dependencies(root, policy, found),
        &|found| workspace_docs::check_workspace_docs(root, policy, found),
        &|found| modules::check_modules(root, policy, files, found),
        &|found| check_markers(root, policy, files, found),
        &|found| input_owner::check_input_owner(root, policy, files, found),
        &|found| completion_plan::check_completion_plan(root, policy, found),
        &|found| doc_budgets::check_doc_budgets(root, policy, found),
        &|found| material_evidence::check_material_evidence(root, policy, found),
        &|found| versioned_data::check_versioned_data(root, policy, files, found),
        &|found| check_every_source(root, policy, files, base, found),
    ];
    let mut diagnostics = Vec::new();
    for found in parallel::map(&checks, |check| {
        let mut found = Vec::new();
        check(&mut found).map(|()| found)
    }) {
        diagnostics.extend(found?);
    }
    diagnostics.sort();
    diagnostics.dedup();
    Ok(diagnostics)
}

/// Runs the checks that need every source's syntax, parsing each source only once.
fn check_every_source(
    root: &Path,
    policy: &Policy,
    files: &[PathBuf],
    base: Option<&str>,
    diagnostics: &mut Vec<String>,
) -> Result<(), ArchitectureError> {
    let features = support_features(policy);
    let roots = crate_roots(policy);
    let identifiers = identifiers::Identifiers::load(root, policy, files, diagnostics)?;
    let sources: Vec<_> = files
        .iter()
        .filter(|path| {
            identifiers
                .as_ref()
                .map_or_else(|| is_rust(path), |identifiers| identifiers.covers(path))
        })
        .collect();
    let scans = scan_sources(root, &sources, |source| {
        // Only the identifier check follows Cargo targets without a Rust extension.
        let rust = is_rust(source.path).then(|| {
            (
                platforms::PlatformScan::of(source),
                reads::ReadScan::of(source, &roots),
                TimingScan::of(source, &features),
                debt::DebtScan::of(source, policy, &features),
            )
        });
        let literals = identifiers.as_ref().map(|rules| rules.scan(source));
        (source.relative.to_owned(), rust, literals)
    })?;
    let (mut platforms, mut reads) = (Vec::new(), Vec::new());
    let (mut timing, mut debt, mut literals) = (Vec::new(), Vec::new(), Vec::new());
    for (path, (relative, rust, found)) in sources.into_iter().zip(scans) {
        if let Some((platform, read, calls, debts)) = rust {
            platforms.push((relative.clone(), platform));
            reads.push((relative.clone(), read));
            timing.push((path, relative.clone(), calls));
            debt.push((relative.clone(), debts));
        }
        literals.extend(found.map(|found| (path, relative, found)));
    }
    let platforms = platforms.iter().map(|(path, scan)| (path.as_str(), scan));
    platforms::check_platforms(root, policy, platforms, diagnostics)?;
    let reads = reads.iter().map(|(path, scan)| (path.as_str(), scan));
    reads::check_reads(root, policy, files, reads, diagnostics)?;
    check_timing(root, policy, files, timing.into_iter(), diagnostics)?;
    if let Some(identifiers) = &identifiers {
        identifiers::check_identifiers(policy, identifiers, literals.into_iter(), diagnostics);
    }
    debt::check_debt(root, policy, debt.into_iter(), base, diagnostics)
}

fn check_vendor_records(root: &Path, policy: &Policy, diagnostics: &mut Vec<String>) {
    for rule in &policy.vendored {
        let record = root.join(&rule.ownership_record);
        if !record.is_file() {
            diagnostics.push(format!(
                "vendored path `{}` has missing ownership record `{}`",
                rule.path, rule.ownership_record
            ));
        }
    }
    for rule in &policy.owned_artifacts {
        let named = fs::read_to_string(root.join(&rule.ownership_record))
            .is_ok_and(|record| record.contains(&rule.path));
        if !named {
            diagnostics.push(format!(
                "owned artifact path `{}` is not named by ownership record `{}`",
                rule.path, rule.ownership_record
            ));
        }
    }
}

pub(crate) fn read(path: &Path) -> Result<String, ArchitectureError> {
    fs::read_to_string(path).map_err(|source| ArchitectureError::Read {
        path: path.to_path_buf(),
        source,
    })
}

/// Files git tracks or would add, so ignored trees such as nested worktrees are never scanned.
/// `None` outside a git checkout, where the directory walk applies.
fn git_visible_files(root: &Path) -> Option<Vec<PathBuf>> {
    if !root.join(".git").exists() {
        return None;
    }
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    Some(
        output
            .stdout
            .split(|byte| *byte == 0)
            .filter(|name| !name.is_empty())
            .map(|name| root.join(String::from_utf8_lossy(name).as_ref()))
            .filter(|path| path.is_file())
            .collect(),
    )
}

fn collect_files(
    root: &Path,
    directory: &Path,
    policy: &Policy,
    files: &mut Vec<PathBuf>,
) -> Result<(), ArchitectureError> {
    let mut entries = fs::read_dir(directory)
        .map_err(|source| ArchitectureError::Read {
            path: directory.to_path_buf(),
            source,
        })?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|source| ArchitectureError::Read {
            path: directory.to_path_buf(),
            source,
        })?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let path = entry.path();
        let relative = relative_slash(root, &path);
        if entry
            .file_type()
            .map_err(|source| ArchitectureError::Read {
                path: path.clone(),
                source,
            })?
            .is_dir()
        {
            if ignored_directory(&relative) || is_vendored(&relative, policy) {
                continue;
            }
            collect_files(root, &path, policy, files)?;
        } else {
            files.push(path);
        }
    }
    Ok(())
}

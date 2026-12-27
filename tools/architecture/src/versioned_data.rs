use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::{
    ArchitectureError,
    paths::{in_tree, relative_slash},
    policy::Policy,
    read,
};

/// The versions the target manifest pins.
#[derive(Deserialize)]
pub(super) struct Target {
    pub(super) wire_protocol: u32,
    pub(super) game_version: String,
}

/// Reads the version pin shared by data files and parity evidence.
pub(super) fn read_target(
    root: &Path,
    rules: &crate::policy::VersionedDataRules,
    diagnostics: &mut Vec<String>,
) -> Result<Option<Target>, ArchitectureError> {
    match serde_json::from_str(&read(&root.join(&rules.target))?) {
        Ok(target) => Ok(Some(target)),
        Err(error) => {
            diagnostics.push(format!(
                "{}: invalid target manifest: {error}",
                rules.target
            ));
            Ok(None)
        }
    }
}

/// Rejects data files named after another version than the pinned target, except listed ones.
pub(super) fn check_versioned_data(
    root: &Path,
    policy: &Policy,
    files: &[PathBuf],
    diagnostics: &mut Vec<String>,
) -> Result<(), ArchitectureError> {
    let Some(rules) = &policy.versioned_data else {
        return Ok(());
    };
    let Some(target) = read_target(root, rules, diagnostics)? else {
        return Ok(());
    };
    let protocol = format!("v{}", target.wire_protocol);
    let mut used = vec![false; rules.exceptions.len()];
    for path in files {
        let relative = relative_slash(root, path);
        if !rules
            .directories
            .iter()
            .any(|directory| in_tree(&relative, directory))
        {
            continue;
        }
        let name = relative.rsplit('/').next().unwrap_or(&relative);
        let Some(version) = named_version(name) else {
            continue;
        };
        let expected = if version.starts_with('v') {
            &protocol
        } else {
            &target.game_version
        };
        if version == expected {
            continue;
        }
        match rules
            .exceptions
            .iter()
            .position(|exception| exception.path == relative)
        {
            Some(index) => used[index] = true,
            None => diagnostics.push(format!(
                "{relative}: named for `{version}` but {} pins `{expected}`; regenerate or delete it, or list why it stays in `versioned_data.exceptions`",
                rules.target
            )),
        }
    }
    for (exception, used) in rules.exceptions.iter().zip(used) {
        if exception.reason.trim().is_empty() {
            diagnostics.push(format!(
                "{}: versioned data exception needs a reason",
                exception.path
            ));
        }
        if !used {
            diagnostics.push(format!(
                "{}: stale versioned data exception; no such off-version file",
                exception.path
            ));
        }
    }
    Ok(())
}

/// The `v2259` of `blocks-v2259.bin` or the `1.26.70` of `names-1.26.70.tsv`.
fn named_version(name: &str) -> Option<&str> {
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    name.split('-').skip(1).find_map(|part| {
        if let Some((version, _)) = part.split_once('.')
            && version.strip_prefix('v').is_some_and(digits)
        {
            return Some(version);
        }
        let end = part.find(|byte: char| !byte.is_ascii_digit() && byte != '.')?;
        let version = part[..end].strip_suffix('.')?;
        let numbers = version.split('.').collect::<Vec<_>>();
        (numbers.len() == 3 && numbers.into_iter().all(digits)).then_some(version)
    })
}

#[cfg(test)]
mod tests {
    use super::named_version;

    #[test]
    fn only_protocol_and_game_versions_count() {
        for (name, version) in [
            ("block-registry-v2259.bin", Some("v2259")),
            ("block-registry-v2259.bin.sha256", Some("v2259")),
            ("item-names-1.26.70.tsv", Some("1.26.70")),
            ("glibc-COPYINGv3.txt", None),
            ("Inter-OFL-1.1.txt", None),
            ("icon-routes-26.30.tsv", None),
            ("block-view.json", None),
            ("registry-v2259-notes.md", None),
            ("v2259.bin", None),
        ] {
            assert_eq!(named_version(name), version, "{name}");
        }
    }
}

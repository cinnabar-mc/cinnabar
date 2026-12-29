//! Scanning, complete-file publication and fenced deletion.

use super::{Backend, Retirement, Selection, paths::same_path};
use launcher::mods::{COMPONENT_EXTENSION, InstalledMod};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

/// Validates a chosen component and copies it into the mods directory; returns its file name.
pub fn import<B: Backend>(mods: &Path, source: &Path) -> Result<String, String> {
    if crate::marketplace::managed(source) {
        return Err("Marketplace files must be added from the website.".into());
    }
    let name = source
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|_| is_component(source))
        .ok_or_else(|| format!("Choose a .{COMPONENT_EXTENSION} mod component."))?;
    if name.starts_with('.') {
        return Err("Mod file names must not start with a dot.".into());
    }
    let bytes =
        B::read_source(source).map_err(|error| format!("Could not read {name}: {error}"))?;
    B::validate_source(&bytes).map_err(|error| format!("{name} is not a valid mod: {error:#}"))?;
    publish_component(mods, name, &bytes)?;
    Ok(name.to_owned())
}

/// Publishes complete bytes under a new name without overwriting any existing file or link.
pub(super) fn publish_component(mods: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
    fs::create_dir_all(mods).map_err(|error| format!("Could not install {name}: {error}"))?;
    let staging = mods.join(format!(".{name}.{}.importing", std::process::id()));
    let mut file = fs::File::create_new(&staging)
        .map_err(|error| format!("Could not stage {name}: {error}"))?;
    let result = file.write_all(bytes).and_then(|()| {
        // Android forbids app hard links; tempfile uses a no-overwrite rename there.
        tempfile::TempPath::try_from_path(&staging)?
            .persist_noclobber(mods.join(name))
            .map_err(|error| error.error)
    });
    drop(file);
    let _ = fs::remove_file(&staging);
    result.map_err(|error| {
        if error.kind() == std::io::ErrorKind::AlreadyExists {
            format!("A mod named {name} is already installed. Choose a different file name.")
        } else {
            format!("Could not install {name}: {error}")
        }
    })
}

/// Removes a component and the companions no other mod uses together, rechecking the removal's
/// selection before taking each file. Another mod may share only one of the companions, so each
/// is judged by its own path.
///
/// Staging failures roll back before deletion. Once the component is gone, any cleanup
/// failure reports where to find the remaining data.
pub(super) fn remove<B: Backend>(
    path: &Path,
    registration: &Path,
    receipt: &B::Receipt,
    permit: &B::Permit,
) -> Result<(), String> {
    let failed = |error: std::io::Error| format!("Could not remove the mod: {error}");
    let registered = B::registered(registration);
    let owned = |companion: fn(&Path) -> PathBuf| {
        let file = companion(path);
        let shared = permit.shared_companion(&file)
            || registered.iter().any(|entry| {
                !same_path(entry.component(), path)
                    && same_path(&companion(entry.component()), &file)
            });
        (!shared).then_some(file)
    };
    let settings = owned(B::settings_companion);
    let documents = owned(mod_api::storage::companion);
    let parent = path.parent().ok_or("Missing mods directory.")?;
    let staging = tempfile::Builder::new()
        .prefix(".removing-")
        .tempdir_in(parent)
        .map_err(failed)?;
    let mut moved = Vec::new();
    let result = (|| {
        let files = [Some(path), settings.as_deref(), documents.as_deref()];
        for file in files.into_iter().flatten() {
            B::confirm(receipt, registration)?;
            permit.confirm()?;
            match fs::symlink_metadata(file) {
                Ok(metadata) if metadata.is_dir() => {
                    return Err(failed(std::io::ErrorKind::IsADirectory.into()));
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound && file != path => {
                    continue;
                }
                Err(error) => return Err(failed(error)),
            }
            // Keep each name recognizable if removal stops before cleanup finishes.
            let name = file.file_name().ok_or("Missing mod file name.")?;
            let staged = staging.path().join(name);
            fs::rename(file, &staged).map_err(failed)?;
            moved.push((staged, file));
        }
        // The component goes first: while it cannot be deleted, its data is still restorable.
        fs::remove_file(&moved[0].0).map_err(failed)
    })();
    if let Err(error) = result {
        return Err(rollback_removal(staging, &moved, error));
    }
    finish_removal(staging)
}

/// Give the player a usable path even when cleanup fails after the library entry is gone.
fn finish_removal(staging: tempfile::TempDir) -> Result<(), String> {
    let directory = staging.keep();
    fs::remove_dir_all(&directory).map_err(|error| {
        format!(
            "Mod removed. Check {} for remaining saved data. Cleanup failed: {error}",
            directory.display()
        )
    })
}

/// Puts staged files back without replacing anything that appeared during removal.
fn rollback_removal(
    staging: tempfile::TempDir,
    moved: &[(PathBuf, &Path)],
    error: String,
) -> String {
    let mut failure = None;
    for (staged, file) in moved.iter().rev() {
        if let Err(restore) = restore_staged(staged, file) {
            failure.get_or_insert(restore);
        }
    }
    if let Some(restore) = failure {
        // Keep any files that could not be put back for recovery.
        let kept = staging.keep();
        return format!("{error} Its files remain in {}: {restore}", kept.display());
    }
    error
}

/// Restores one staged file while leaving its bytes owned by the staging directory on error.
fn restore_staged(staged: &Path, file: &Path) -> std::io::Result<()> {
    let mut path = tempfile::TempPath::try_from_path(staged)?;
    path.disable_cleanup(true);
    path.persist_noclobber(file).map_err(|error| error.error)
}

/// Recognizes the component extension accepted by the Mods tab.
fn is_component(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case(COMPONENT_EXTENSION))
}

/// Lists visible components by file name; staging files have a different extension.
pub fn installed(mods: &Path) -> Vec<(InstalledMod, PathBuf)> {
    let Ok(entries) = fs::read_dir(mods) else {
        return Vec::new();
    };
    let mut found: Vec<_> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let file = path.file_name()?.to_str()?.to_owned();
            let metadata = fs::symlink_metadata(&path)
                .ok()
                .filter(fs::Metadata::is_file)?;
            (!file.starts_with('.') && is_component(&path)).then(|| {
                let item = InstalledMod {
                    id: file_identity(&path, &metadata),
                    file,
                    bytes: metadata.len(),
                    permissions: Vec::new(),
                    metadata: Default::default(),
                };
                (item, path)
            })
        })
        .collect();
    found.sort_by(|(left, _), (right, _)| left.file.cmp(&right.file));
    found
}

/// Identifies a component's path and file revision without rereading its contents.
pub(super) fn file_identity(path: &Path, metadata: &fs::Metadata) -> u64 {
    let mut digest = Sha256::new();
    digest.update(path.as_os_str().as_encoded_bytes());
    digest.update(metadata.len().to_le_bytes());
    for timestamp in [metadata.created(), metadata.modified()]
        .into_iter()
        .flatten()
    {
        if let Ok(elapsed) = timestamp.duration_since(std::time::UNIX_EPOCH) {
            digest.update(elapsed.as_nanos().to_le_bytes());
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        digest.update(metadata.dev().to_le_bytes());
        digest.update(metadata.ino().to_le_bytes());
    }
    let digest = digest.finalize();
    u64::from_le_bytes(digest[..8].try_into().expect("eight digest bytes"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn a_locked_staged_companion_reports_its_recovery_directory() {
        use std::os::windows::fs::OpenOptionsExt;

        let root = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir_in(root.path()).unwrap();
        let directory = staging.path().to_owned();
        let companion = directory.join("guest.wasm.documents");
        fs::write(&companion, b"private").unwrap();
        let lock = fs::File::options()
            .read(true)
            .share_mode(0)
            .open(&companion)
            .unwrap();
        let error = finish_removal(staging).unwrap_err();
        drop(lock);
        assert!(error.contains(&directory.display().to_string()), "{error}");
        assert_eq!(fs::read(companion).unwrap(), b"private");
    }

    #[test]
    fn rollback_keeps_a_replacement_and_restores_other_files() {
        let root = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir_in(root.path()).unwrap();
        let component = root.path().join("guest.wasm");
        let companion = root.path().join("guest.settings.json");
        let original_component = staging.path().join("guest.wasm");
        let original_companion = staging.path().join("guest.settings.json");
        fs::write(&original_component, b"original component").unwrap();
        fs::write(&original_companion, b"original companion").unwrap();
        fs::write(&companion, b"new companion").unwrap();
        let moved = [
            (original_component, component.as_path()),
            (original_companion.clone(), companion.as_path()),
        ];
        let error = rollback_removal(staging, &moved, "removal failed".into());
        assert!(error.contains("Its files remain in"));
        assert_eq!(fs::read(&component).unwrap(), b"original component");
        assert_eq!(fs::read(&companion).unwrap(), b"new companion");
        assert_eq!(
            fs::read(&original_companion).unwrap(),
            b"original companion"
        );
    }
}

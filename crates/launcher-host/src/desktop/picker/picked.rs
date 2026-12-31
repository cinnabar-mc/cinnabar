use std::path::{Path, PathBuf};

/// A chosen document. The private copy that a phone makes is removed after its importer finishes.
#[derive(Debug)]
pub struct PickedFile {
    path: PathBuf,
    /// How many of its folders go with a private copy, or `None` for the user's own file.
    copied: Option<usize>,
}

impl From<PathBuf> for PickedFile {
    /// Borrows a user's source file without taking deletion ownership.
    fn from(path: PathBuf) -> Self {
        Self { path, copied: None }
    }
}

impl AsRef<Path> for PickedFile {
    /// Borrows the document while its private copy, if any, remains alive.
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

impl PickedFile {
    /// Owns a copy under the Android picker's selection/index directories.
    #[cfg(any(target_os = "android", test))]
    pub(super) fn copied(path: PathBuf) -> Self {
        Self {
            path,
            copied: Some(2),
        }
    }

    /// Owns a copy in the inbox that iOS keeps for this app and shares between selections.
    #[cfg(any(target_os = "ios", test))]
    pub(super) fn temporary(path: PathBuf) -> Self {
        Self {
            path,
            copied: Some(0),
        }
    }
}

impl Drop for PickedFile {
    /// Removes only this copy and empty picker directories, preserving other active selections.
    fn drop(&mut self) {
        if let Some(folders) = self.copied {
            let _ = std::fs::remove_file(&self.path);
            for folder in self.path.ancestors().skip(1).take(folders) {
                let _ = std::fs::remove_dir(folder);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_live_until_consumed_and_cleanup_preserves_other_selections() {
        let root = tempfile::tempdir().unwrap();
        let paths: Vec<_> = ["one/0/mod.wasm", "one/1/pack.zip", "two/0/skin.png"]
            .map(|name| {
                let path = root.path().join(name);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, b"document").unwrap();
                path
            })
            .into();
        let mut files: Vec<_> = paths.iter().cloned().map(PickedFile::copied).collect();
        drop(files.remove(0));
        assert!(!paths[0].exists());
        assert!(paths[1].exists() && paths[2].exists());
        drop(files.remove(0));
        assert!(!root.path().join("one").exists());
        assert_eq!(std::fs::read(files[0].as_ref()).unwrap(), b"document");
        drop(files);
        assert!(!root.path().join("two").exists());
    }

    #[test]
    fn a_temporary_copy_goes_without_the_folder_it_shares() {
        let inbox = tempfile::tempdir().unwrap();
        let path = inbox.path().join("skin.png");
        std::fs::write(&path, b"document").unwrap();
        drop(PickedFile::temporary(path.clone()));
        assert!(!path.exists() && inbox.path().exists());
    }

    #[test]
    fn desktop_sources_are_never_removed() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("source.wasm");
        std::fs::write(&path, b"original").unwrap();
        drop(PickedFile::from(path.clone()));
        assert_eq!(std::fs::read(path).unwrap(), b"original");
    }
}

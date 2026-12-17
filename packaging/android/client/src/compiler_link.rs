use std::{fs, os::unix::fs::symlink, path::Path};

use anyhow::{Context, Result};

/// Keeps the prep-kit compiler symlink pointing at `target` without rewriting unchanged links.
pub(crate) fn ensure_compiler_link(target: &Path, compiler: &Path) -> Result<()> {
    if fs::read_link(compiler).is_ok_and(|link| link.as_os_str() == target.as_os_str()) {
        return Ok(());
    }
    fs::create_dir_all(
        compiler
            .parent()
            .context("kit compiler path has no parent")?,
    )?;
    let _ = fs::remove_file(compiler);
    symlink(target, compiler).context("link the asset compiler into the prep kit")
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::MetadataExt;

    use super::*;

    #[test]
    fn repairs_a_trailing_slash_then_reuses_the_matching_link() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("compiler");
        let compiler = dir.path().join("assetc");
        fs::write(&target, b"compiler").unwrap();
        symlink(target.join(""), &compiler).unwrap();
        assert!(!compiler.is_file());

        ensure_compiler_link(&target, &compiler).unwrap();
        assert!(compiler.is_file());
        let inode = fs::symlink_metadata(&compiler).unwrap().ino();
        ensure_compiler_link(&target, &compiler).unwrap();
        assert_eq!(fs::symlink_metadata(&compiler).unwrap().ino(), inode);
    }
}

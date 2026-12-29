//! Staging directories beside the cache and their atomic, never-replacing publication.

use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use super::{UnpackError, rejected};

fn staging_prefix(cache: &Path) -> Option<String> {
    Some(format!("{}.extracting", cache.file_name()?.to_str()?))
}

/// Whether `name` has the `<prefix>-<pid>-<nanos>` form that [`Staging::create`] makes.
fn is_staging_name(name: &str, prefix: &str) -> bool {
    let number = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    name.strip_prefix(prefix)
        .and_then(|rest| rest.strip_prefix('-')?.split_once('-'))
        .is_some_and(|(pid, nanos)| number(pid) && number(nanos))
}

/// Whether `path` itself is a directory, not a link to one.
pub(super) fn is_real_directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|entry| entry.is_dir())
}

/// The lock every extraction beside `cache` shares. Its file stays for good: a replaced one would
/// let two processes hold different locks.
fn open_lock(cache: &Path) -> Option<File> {
    let path = cache.with_file_name(format!("{}.lock", staging_prefix(cache)?));
    File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .ok()
}

/// A new directory beside a cache, on the same volume so publication is a rename. Dropping it
/// deletes whatever was not published.
pub(crate) struct Staging {
    path: PathBuf,
    /// Tells [`reclaim_abandoned`] that this directory is in use; a killed process loses it. A
    /// filesystem without locks still extracts, but keeps what killed runs leave.
    _lock: Option<File>,
}

impl Staging {
    /// Creates an empty directory beside `cache`, whose parent must exist.
    pub(crate) fn create(cache: &Path) -> Result<Self, UnpackError> {
        let prefix =
            staging_prefix(cache).ok_or_else(|| rejected("cache directory has no name"))?;
        let lock = open_lock(cache).filter(|lock| lock.lock_shared().is_ok());
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let path = cache.with_file_name(format!("{prefix}-{}-{nanos}", std::process::id()));
        fs::create_dir(&path).map_err(UnpackError::io(format!("create {}", path.display())))?;
        Ok(Self { path, _lock: lock })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Removes the staging that killed runs left beside `cache`, unless something is extracting there
/// now; returns how many directories were removed. Never follows a link.
pub(crate) fn reclaim_abandoned(cache: &Path) -> usize {
    let (Some(prefix), Some(parent)) = (staging_prefix(cache), cache.parent()) else {
        return 0;
    };
    if !is_real_directory(parent) {
        return 0;
    }
    let Ok(children) = fs::read_dir(parent) else {
        return 0;
    };
    let staging: Vec<PathBuf> = children
        .flatten()
        .filter(|child| {
            child
                .file_name()
                .to_str()
                .is_some_and(|name| is_staging_name(name, &prefix))
        })
        .map(|child| child.path())
        .filter(|path| is_real_directory(path))
        .collect();
    if staging.is_empty() {
        return 0;
    }
    let Some(_lock) = open_lock(cache).filter(|lock| lock.try_lock().is_ok()) else {
        return 0;
    };
    staging
        .iter()
        .filter(|path| fs::remove_dir_all(path).is_ok())
        .count()
}

/// Renames `from` to `to` only while `to` does not exist, in one atomic operation.
pub(super) fn rename_no_replace(from: &Path, to: &Path) -> Result<(), UnpackError> {
    match crate::rename_no_replace(from, to) {
        Ok(()) => Ok(()),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::AlreadyExists | io::ErrorKind::DirectoryNotEmpty
            ) =>
        {
            Err(rejected(format!(
                "cache directory appeared during extraction: {}",
                to.display()
            )))
        }
        Err(error) => Err(UnpackError::io(format!(
            "atomic no-replace directory rename failed ({} -> {})",
            from.display(),
            to.display()
        ))(error)),
    }
}

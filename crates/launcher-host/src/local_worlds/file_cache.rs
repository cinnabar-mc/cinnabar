//! Results of expensive file checks, kept in memory until the file changes.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
    time::SystemTime,
};

use super::lock;

/// Identifies one version of a file without reading its contents.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Stamp {
    len: u64,
    modified: SystemTime,
    /// Device, inode and change time, which also covers permissions and a restored `modified`.
    #[cfg(unix)]
    inode: (u64, u64, i64, i64),
}

impl Stamp {
    /// `None` when the file cannot be identified, so its check always runs.
    fn read(path: &Path) -> Option<Self> {
        let metadata = fs::metadata(path).ok()?;
        Some(Self {
            len: metadata.len(),
            modified: metadata.modified().ok()?,
            #[cfg(unix)]
            inode: {
                use std::os::unix::fs::MetadataExt;
                (
                    metadata.dev(),
                    metadata.ino(),
                    metadata.ctime(),
                    metadata.ctime_nsec(),
                )
            },
        })
    }
}

/// Positive check results by path. Failures are never kept, so they can be retried or repaired.
pub(super) struct FileCache<T>(Mutex<HashMap<PathBuf, (Stamp, T)>>);

impl<T> Default for FileCache<T> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<T: Copy> FileCache<T> {
    /// Returns the result kept for this version of the file, otherwise runs `check`.
    pub(super) fn get_or_check<E>(
        &self,
        path: &Path,
        check: impl FnOnce() -> Result<Option<T>, E>,
    ) -> Result<Option<T>, E> {
        let stamp = Stamp::read(path);
        let kept = lock(&self.0).get(path).copied();
        if let Some((checked, value)) = kept
            && stamp == Some(checked)
        {
            return Ok(Some(value));
        }
        let result = check()?;
        // A file replaced during its check may not be the version that passed.
        if let (Some(value), Some(stamp)) = (result, stamp)
            && Stamp::read(path) == Some(stamp)
        {
            lock(&self.0).insert(path.to_owned(), (stamp, value));
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, convert::Infallible, fs::File, time::Duration};

    use super::*;
    use crate::local_worlds::test_support::scratch;

    /// Set the time explicitly, since quick writes can share one filesystem timestamp.
    fn write(path: &Path, bytes: &[u8], age: u64) {
        fs::write(path, bytes).unwrap();
        let time = SystemTime::now() - Duration::from_secs(age);
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(time)
            .unwrap();
    }

    #[test]
    fn only_a_changed_file_is_checked_again() {
        let dir = scratch();
        let path = dir.path().join("file");
        let cache = FileCache::default();
        let checks = Cell::new(0);
        let read = || {
            cache.get_or_check(&path, || {
                checks.set(checks.get() + 1);
                Ok::<_, Infallible>(fs::read(&path).ok().map(|bytes| bytes[0]))
            })
        };
        write(&path, b"a1", 50);
        assert_eq!((read(), read()), (Ok(Some(b'a')), Ok(Some(b'a'))));
        assert_eq!(checks.get(), 1);

        write(&path, b"b1", 40);
        assert_eq!((read(), read()), (Ok(Some(b'b')), Ok(Some(b'b'))));
        assert_eq!(checks.get(), 2, "same size, new time");

        let replacement = dir.path().join("replacement");
        write(&replacement, b"c123", 30);
        fs::rename(&replacement, &path).unwrap();
        assert_eq!((read(), read()), (Ok(Some(b'c')), Ok(Some(b'c'))));
        assert_eq!(checks.get(), 3, "replaced file");

        fs::remove_file(&path).unwrap();
        assert_eq!((read(), read()), (Ok(None), Ok(None)));
        assert_eq!(checks.get(), 5, "a missing file is never kept");
    }

    #[cfg(unix)]
    #[test]
    fn a_replacement_with_the_same_size_and_time_is_checked_again() {
        let dir = scratch();
        let path = dir.path().join("file");
        let replacement = dir.path().join("replacement");
        let cache = FileCache::default();
        let time = SystemTime::now() - Duration::from_secs(50);
        for (file, bytes) in [(&path, b"a"), (&replacement, b"b")] {
            fs::write(file, bytes).unwrap();
            let file = File::options().write(true).open(file).unwrap();
            file.set_modified(time).unwrap();
        }
        let read = || {
            cache.get_or_check(&path, || {
                Ok::<_, Infallible>(Some(fs::read(&path).unwrap()[0]))
            })
        };
        assert_eq!(read(), Ok(Some(b'a')));
        fs::rename(&replacement, &path).unwrap();
        assert_eq!(read(), Ok(Some(b'b')));
    }

    #[test]
    fn failures_and_files_changed_during_the_check_are_not_kept() {
        let dir = scratch();
        let path = dir.path().join("file");
        let cache = FileCache::default();
        write(&path, b"a", 50);
        assert_eq!(cache.get_or_check(&path, || Err("failed")), Err("failed"));
        assert_eq!(cache.get_or_check(&path, || Ok::<_, &str>(None)), Ok(None));
        let raced = cache.get_or_check(&path, || {
            write(&path, b"b", 40);
            Ok::<_, &str>(Some(1))
        });
        assert_eq!(raced, Ok(Some(1)));
        assert_eq!(
            cache.get_or_check(&path, || Ok::<_, &str>(Some(2))),
            Ok(Some(2))
        );
        assert_eq!(cache.get_or_check(&path, || Err("kept")), Ok(Some(2)));
    }
}

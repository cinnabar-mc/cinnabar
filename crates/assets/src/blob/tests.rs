use std::cell::Cell;

use super::*;

/// Writes over an existing blob while the first `refusals` renames fail with `code`; returns the
/// result, the rename attempts and the waits.
fn write_while_refused(
    path: &Path,
    code: i32,
    refusals: u32,
) -> (Result<(), AssetError>, u32, u32) {
    fs::write(path, b"old").unwrap();
    let (attempts, waits) = (Cell::new(0), Cell::new(0));
    let result = write_blob_with(
        path,
        b"new",
        |from, to| {
            attempts.set(attempts.get() + 1);
            if attempts.get() <= refusals {
                return Err(io::Error::from_raw_os_error(code));
            }
            fs::rename(from, to)
        },
        |_| waits.set(waits.get() + 1),
    );
    (result, attempts.get(), waits.get())
}

#[test]
fn a_rename_refused_by_a_transient_lock_succeeds_on_retry() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("carrier");
    for code in [5, 32, 33] {
        let (result, attempts, waits) = write_while_refused(&path, code, 2);
        result.unwrap_or_else(|error| panic!("error {code}: {error}"));
        assert_eq!((attempts, waits), (3, 2));
        assert_eq!(fs::read(&path).unwrap(), b"new");
    }
}

#[test]
fn a_rename_that_never_succeeds_keeps_the_old_blob_and_no_temporary_file() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("carrier");
    for (code, retried) in [(2, false), (32, true)] {
        let (result, attempts, waits) = write_while_refused(&path, code, u32::MAX);
        let Err(AssetError::Io { source, .. }) = result else {
            panic!("the refused rename must be reported");
        };
        assert_eq!(source.raw_os_error(), Some(code));
        assert_eq!((attempts, waits > 0), (waits + 1, retried));
        assert_eq!(fs::read(&path).unwrap(), b"old");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }
}

#[test]
fn a_directory_destination_fails_without_retrying_access_denied() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("carrier");
    fs::create_dir(&dir).unwrap();
    let (attempts, waits) = (Cell::new(0), Cell::new(0));
    let result = write_blob_with(
        &dir,
        b"new",
        |_, _| {
            attempts.set(attempts.get() + 1);
            Err(io::Error::from_raw_os_error(5))
        },
        |_| waits.set(waits.get() + 1),
    );
    let Err(AssetError::Io { source, .. }) = result else {
        panic!("a directory destination must fail");
    };
    assert_eq!(source.raw_os_error(), Some(5));
    assert_eq!((attempts.get(), waits.get()), (1, 0));
    assert!(dir.is_dir());
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
}

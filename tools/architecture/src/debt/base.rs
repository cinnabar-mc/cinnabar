//! Reads the merge base's Rust sources from git without a second checkout.

use std::{
    io::Write as _,
    path::Path,
    process::{Command, Stdio},
};

use super::Sources;
use crate::{
    ArchitectureError,
    paths::{ignored_directory, is_vendored},
    policy::Policy,
};

/// First-party Rust sources at the merge base of `base` and `HEAD`.
pub(super) fn sources(
    root: &Path,
    policy: &Policy,
    base: &str,
) -> Result<Sources, ArchitectureError> {
    let commit = git(root, &["merge-base", base, "HEAD"], "")?;
    let commit = String::from_utf8_lossy(&commit).trim().to_owned();
    let listing = git(
        root,
        &["ls-tree", "-r", "-z", "--full-tree", "--name-only", &commit],
        "",
    )?;
    let listing = String::from_utf8_lossy(&listing);
    let paths: Vec<_> = listing
        .split('\0')
        .filter(|path| {
            path.ends_with(".rs") && !ignored_directory(path) && !is_vendored(path, policy)
        })
        .collect();
    let requests: String = paths
        .iter()
        .map(|path| format!("{commit}:{path}\n"))
        .collect();
    let blobs = git(root, &["cat-file", "--batch"], &requests)?;
    let mut rest = blobs.as_slice();
    let mut sources = Sources::new();
    for path in paths {
        let (source, tail) = split_blob(rest).ok_or_else(|| ArchitectureError::Git {
            command: "cat-file --batch".into(),
            message: format!("unreadable entry for {path}"),
        })?;
        sources.insert(
            path.to_owned(),
            String::from_utf8_lossy(source).into_owned(),
        );
        rest = tail;
    }
    Ok(sources)
}

/// Splits one `<oid> blob <size>\n<contents>\n` entry from the rest of the batch output.
fn split_blob(batch: &[u8]) -> Option<(&[u8], &[u8])> {
    let end = batch.iter().position(|byte| *byte == b'\n')?;
    let header = std::str::from_utf8(&batch[..end]).ok()?;
    let size: usize = header.split(' ').nth(2)?.parse().ok()?;
    let body = &batch[end + 1..];
    Some((body.get(..size)?, body.get(size + 1..)?))
}

/// Runs git in `root` with `input` on stdin and returns its stdout.
fn git(root: &Path, args: &[&str], input: &str) -> Result<Vec<u8>, ArchitectureError> {
    let failed = |message: String| ArchitectureError::Git {
        command: args.join(" "),
        message,
    };
    let mut child = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| failed(error.to_string()))?;
    let stdin = child.stdin.take();
    // Git answers while it reads, so writing on this thread could fill both pipes and deadlock.
    let output = std::thread::scope(|scope| {
        scope.spawn(move || stdin.map(|mut stdin| stdin.write_all(input.as_bytes())));
        child.wait_with_output()
    })
    .map_err(|error| failed(error.to_string()))?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(failed(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ))
    }
}

//! Downloads the shader catalog's pinned releases and recognizes them in the pack library.

use std::{path::Path, time::Duration};

use launcher::menu::shader_catalog::{PackId, Release};
use sha2::{Digest, Sha512};

use crate::remote_images::{self, Surface};

/// Downloads an exact creator-hosted release to `archive`, which stays absent on any mismatch.
pub fn download_pack(id: PackId, archive: &Path, import_limit: usize) -> anyhow::Result<()> {
    let pack = id.pack();
    let release = pack
        .release
        .ok_or_else(|| anyhow::anyhow!("No direct download"))?;
    anyhow::ensure!(
        release.size <= import_limit,
        "Archive exceeds the import limit"
    );
    let surface = Surface {
        max_bytes: release.size,
        max_files: 0,
        max_dir_bytes: 0,
        max_url_bytes: 0,
        max_redirects: 0,
        timeout: Duration::from_secs(30),
        user_agent: Some(launcher::PRODUCT_USER_AGENT),
        extension: None,
        https_only: true,
        public_hosts: true,
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let bytes = runtime.block_on(async {
        let client = remote_images::client(&surface)
            .ok_or_else(|| anyhow::anyhow!("Could not start the download"))?;
        remote_images::download(&client, &surface, &pack.archive_url(release), true)
            .await
            .map_err(anyhow::Error::from)
    })?;
    store(&release, &bytes, archive)
}

/// The catalog release the file at `path` holds byte for byte, whatever the file is called.
/// Blocking file work: run it off the frame.
pub fn installed_release(path: &Path) -> Option<PackId> {
    PackId::ALL.into_iter().find(|id| {
        id.pack()
            .release
            .is_some_and(|release| holds(path, &release))
    })
}

/// Writes a downloaded archive only when it is exactly the published one.
fn store(release: &Release, bytes: &[u8], archive: &Path) -> anyhow::Result<()> {
    anyhow::ensure!(
        is_release(release, bytes),
        "Archive did not match the published release"
    );
    Ok(std::fs::write(archive, bytes)?)
}

/// Whether the file at `path` is `release`; only a file of the right size is read.
fn holds(path: &Path, release: &Release) -> bool {
    std::fs::metadata(path).is_ok_and(|file| file.is_file() && file.len() == release.size as u64)
        && std::fs::read(path).is_ok_and(|bytes| is_release(release, &bytes))
}

/// Whether `bytes` have the size and SHA-512 the catalog pins for `release`.
fn is_release(release: &Release, bytes: &[u8]) -> bool {
    bytes.len() == release.size && format!("{:x}", Sha512::digest(bytes)) == release.sha512
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A release whose archive is the bytes `abc`, with their published SHA-512 test vector.
    const ABC: Release = Release {
        version: "1",
        license: "MIT",
        version_id: "",
        published_filename: "abc.zip",
        filename: "abc-1.zip",
        size: 3,
        sha512: "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
    };

    #[test]
    fn a_same_size_archive_with_another_digest_is_never_stored() {
        let root = tempfile::tempdir().unwrap();
        let archive = root.path().join(ABC.filename);
        for bytes in [&b"abd"[..], b"ab", b"abcd"] {
            assert!(store(&ABC, bytes, &archive).is_err());
            assert!(!archive.exists());
        }
        store(&ABC, b"abc", &archive).unwrap();
        assert_eq!(std::fs::read(archive).unwrap(), b"abc");
    }

    /// An edited or unrelated pack may take a release's name and even its size.
    #[test]
    fn a_library_file_is_a_release_by_its_bytes_not_its_name() {
        let root = tempfile::tempdir().unwrap();
        let edited = root.path().join(ABC.filename);
        std::fs::write(&edited, b"abd").unwrap();
        assert!(!holds(&edited, &ABC));
        let renamed = root.path().join("renamed.zip");
        std::fs::write(&renamed, b"abc").unwrap();
        assert!(holds(&renamed, &ABC));
        assert!(!holds(root.path(), &ABC));
        assert!(!holds(&root.path().join("missing.zip"), &ABC));
        for release in PackId::ALL.into_iter().filter_map(|id| id.pack().release) {
            let path = root.path().join(release.filename);
            std::fs::write(&path, vec![0_u8; release.size]).unwrap();
            assert_eq!(installed_release(&path), None, "{}", release.filename);
        }
    }
}

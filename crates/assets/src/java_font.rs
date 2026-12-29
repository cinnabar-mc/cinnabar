//! The Java client archive stays local. Only the pinned provider and sheets enter the cache.

use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read, Seek},
    path::{Path, PathBuf},
};

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::{carriers::Sources, rename_no_replace, vanilla_pack::publish};

pub const MANIFEST: &str = "assets/java-font-source.json";
const PIN: &[u8] = include_bytes!("../../../assets/java-font-source.json");
const PROVIDERS: &str = "assets/minecraft/font/include/default.json";
const TEXTURES: &str = "assets/minecraft/textures/";
const MEMBER_LIMIT: u64 = 1 << 20;
pub const ARCHIVE_LIMIT: u64 = 40 << 20;

#[derive(Deserialize)]
struct Pin {
    url: String,
    sha256: String,
    cache_dir: String,
    members: BTreeMap<String, String>,
}

pub struct Source {
    pin: Pin,
    cache: PathBuf,
}

/// Verified bytes keyed by the resource names in the provider list.
pub struct Files {
    pub providers: Vec<u8>,
    pub sheets: BTreeMap<String, Vec<u8>>,
}

impl Source {
    /// Only the compiler's own pin can select the URL, cache directory and member paths.
    pub fn read(sources: &Sources, workspace: &Path) -> io::Result<Self> {
        let manifest = fs::read(sources.resolve(MANIFEST))?;
        if manifest != PIN {
            return Err(io::Error::other("unexpected Java font manifest"));
        }
        let pin: Pin = serde_json::from_slice(PIN)?;
        let cache = workspace.join(&pin.cache_dir);
        Ok(Self { pin, cache })
    }

    /// The pinned client download, never a URL from the provider list.
    pub fn url(&self) -> &str {
        &self.pin.url
    }

    /// Keeps temporary files in the writable workspace, including on mobile installs.
    pub fn staging_root(&self) -> io::Result<&Path> {
        let root = self.cache.parent().expect("the pinned cache has a parent");
        fs::create_dir_all(root)?;
        Ok(root)
    }

    /// Rechecks every cached member before giving its bytes to the compiler.
    pub fn cached(&self) -> io::Result<Files> {
        let read = |name: &str, hash: &str| verified(fs::File::open(self.cache.join(name))?, hash);
        let mut sheets = BTreeMap::new();
        for (name, hash) in &self.pin.members {
            if let Some(texture) = name.strip_prefix(TEXTURES) {
                sheets.insert(format!("minecraft:{texture}"), read(name, hash)?);
            }
        }
        Ok(Files {
            providers: read(PROVIDERS, &self.pin.members[PROVIDERS])?,
            sheets,
        })
    }

    /// Checks the same handle before opening the ZIP and publishes only a complete cache.
    pub fn install(&self, mut archive: impl Read + Seek) -> io::Result<()> {
        archive.rewind()?;
        let mut hash = Sha256::new();
        if io::copy(&mut (&mut archive).take(ARCHIVE_LIMIT + 1), &mut hash)? > ARCHIVE_LIMIT
            || format!("{:x}", hash.finalize()) != self.pin.sha256
        {
            return Err(io::Error::other("Java client archive SHA-256 mismatch"));
        }
        archive.rewind()?;
        let mut zip = zip::ZipArchive::new(archive)?;
        self.staging_root()?;
        publish::reclaim_abandoned(&self.cache);
        let staging = publish::Staging::create(&self.cache).map_err(io::Error::other)?;
        let ready = staging.path().join("ready");
        for (name, hash) in &self.pin.members {
            let entry = zip.by_name(name)?;
            if entry.size() > MEMBER_LIMIT {
                return Err(io::Error::other("oversized Java font member"));
            }
            let bytes = verified(entry, hash)?;
            let path = ready.join(name);
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(path, bytes)?;
        }
        if self.cache.exists() {
            if self.cached().is_ok() {
                return Ok(());
            }
            rename_no_replace(&self.cache, &staging.path().join("invalid"))?;
        }
        rename_no_replace(&ready, &self.cache)
    }
}

/// Bounds the actual decompressed stream independently of the ZIP directory.
fn verified(input: impl Read, hash: &str) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    input.take(MEMBER_LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MEMBER_LIMIT || format!("{:x}", Sha256::digest(&bytes)) != hash {
        return Err(io::Error::other(
            "Java font member size or SHA-256 mismatch",
        ));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    use zip::{ZipWriter, write::SimpleFileOptions};

    #[test]
    fn the_pin_only_names_local_font_inputs() {
        let value: serde_json::Value = serde_json::from_slice(PIN).unwrap();
        let pin: Pin = serde_json::from_slice(PIN).unwrap();
        assert_eq!(value["schema"], 1);
        assert_eq!(value["artifact_policy"], "local-only");
        let version = value["version"].as_str().unwrap();
        assert!(version.split('.').all(|part| part.parse::<u32>().is_ok()));
        assert_eq!(pin.cache_dir, format!(".local/assets/java-font/{version}"));
        assert!(
            pin.url
                .starts_with("https://piston-data.mojang.com/v1/objects/")
        );
        assert_eq!(
            value["archive"],
            format!("minecraft-java-client-{version}.jar")
        );
        assert_eq!(pin.members.len(), 4);
        assert!(pin.members.contains_key(PROVIDERS));
        for path in pin.members.keys().filter(|name| *name != PROVIDERS) {
            let name = path
                .strip_prefix("assets/minecraft/textures/font/")
                .unwrap();
            assert!(name.ends_with(".png") && !name.contains(['/', '\\', ':']));
        }
    }

    /// A private test pin over synthetic entries plus an unrelated file.
    fn archive(root: &Path, size: usize, omit: bool) -> (Source, Cursor<Vec<u8>>) {
        let mut pin: Pin = serde_json::from_slice(PIN).unwrap();
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, hash) in &mut pin.members {
            if omit && name == PROVIDERS {
                continue;
            }
            let bytes = vec![1; size];
            *hash = format!("{:x}", Sha256::digest(&bytes));
            zip.start_file(name.as_str(), SimpleFileOptions::default())
                .unwrap();
            zip.write_all(&bytes).unwrap();
        }
        zip.start_file("unrelated", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"unwanted").unwrap();
        let archive = zip.finish().unwrap();
        pin.sha256 = format!("{:x}", Sha256::digest(archive.get_ref()));
        (
            Source {
                pin,
                cache: root.join("cache"),
            },
            archive,
        )
    }

    #[test]
    fn only_verified_members_are_kept_and_damaged_caches_are_repaired() {
        let dir = tempfile::tempdir().unwrap();
        let (source, mut jar) = archive(dir.path(), 8, false);
        source.install(&mut jar).unwrap();
        assert_eq!(source.cached().unwrap().sheets.len(), 3);
        assert!(!source.cache.join("unrelated").exists());
        fs::write(source.cache.join(PROVIDERS), b"bad").unwrap();
        assert!(source.cached().is_err());
        source.install(jar).unwrap();
        assert_eq!(source.cached().unwrap().providers, [1; 8]);
    }

    #[test]
    fn a_bad_archive_is_rejected_before_zip_parsing() {
        let dir = tempfile::tempdir().unwrap();
        let (source, _) = archive(dir.path(), 8, false);
        let error = source.install(Cursor::new(b"not a zip")).unwrap_err();
        assert!(error.to_string().contains("archive SHA-256"));
        assert!(!source.cache.exists());
    }

    #[test]
    fn missing_corrupt_or_oversized_members_publish_nothing() {
        let dir = tempfile::tempdir().unwrap();
        for (size, omit) in [(8, true), (8, false), (MEMBER_LIMIT as usize + 1, false)] {
            let (mut source, jar) = archive(dir.path(), size, omit);
            if !omit && size == 8 {
                source.pin.members.values_mut().next_back().unwrap().clear();
            }
            assert!(source.install(jar).is_err());
            assert!(
                dir.path()
                    .read_dir()
                    .unwrap()
                    .all(|entry| entry.unwrap().file_name() == "cache.extracting.lock")
            );
        }
    }
}

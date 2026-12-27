//! Rust BDS downloads share the Minecraft consent record, never the runnable BDS installation.

use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    process::Command,
    sync::{Arc, OnceLock},
};

use launcher::{install_layout::InstallLayout, local_worlds::world::SetupState};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tempfile::{NamedTempFile, TempPath};
use url::Url;

use crate::local_worlds::{
    Cancel, create_private_dir,
    download::{self, Fetch},
    provision::{Platform, Provisioner},
    server_pin,
    unpack::{self, BDS_LIMITS, INSTALL_MANIFEST, UnpackLimits},
    world::{WorldError, failed},
    write_private,
};

const RELEASE: &str = include_str!("../../../../assets/unastar-source.json");
const JAVA: &str = include_str!("../../../../assets/java-worldgen-source.json");
const PACKS: &str = "behavior_packs";
const DEFINITIONS: &str = "definitions";
const BINARY_LIMITS: UnpackLimits = UnpackLimits {
    label: "Unastar release",
    refuse_links: true,
    ..BDS_LIMITS
};

#[derive(Deserialize)]
struct Artifact {
    url: String,
    sha256: String,
    size: Option<u64>,
}

#[derive(Deserialize)]
struct Target {
    asset: String,
    binary: String,
    #[serde(flatten)]
    archive: Artifact,
}

#[derive(Deserialize)]
struct Release {
    schema: u32,
    artifact_policy: String,
    manifest_url: String,
    tag: String,
    commit: String,
    protocol: i32,
    game_version: String,
    targets: BTreeMap<String, Target>,
}

#[derive(Deserialize)]
struct Java {
    schema: u32,
    artifact_policy: String,
    version: String,
    #[serde(flatten)]
    jar: Artifact,
}

struct Sources {
    release: Release,
    bds: Artifact,
    java: Java,
}

/// Only targets built by the release workflow can acquire an executable.
fn triple(platform: Platform) -> Option<&'static str> {
    match (platform.os, platform.arch) {
        ("darwin", "arm64") => Some("aarch64-apple-darwin"),
        ("darwin", "amd64") => Some("x86_64-apple-darwin"),
        ("linux", "amd64") => Some("x86_64-unknown-linux-gnu"),
        ("linux", "arm64") => Some("aarch64-unknown-linux-gnu"),
        ("windows", "amd64") => Some("x86_64-pc-windows-msvc"),
        _ => None,
    }
}

impl Release {
    /// The client pins the release locally and never resolves a mutable tag at launch.
    fn valid(&self) -> bool {
        if self.schema != 1
            || self.artifact_policy != "local-only"
            || self.protocol != protocol::PROTOCOL_VERSION
            || self.game_version != protocol::GAME_VERSION
        {
            return false;
        }
        if self.targets.is_empty() {
            return self.tag.is_empty() && self.commit.is_empty();
        }
        let Some(prefix) = self
            .manifest_url
            .strip_suffix("/unastar-release-manifest.json")
        else {
            return false;
        };
        let encoded = self.tag.replace('+', "%2B");
        let prefix = prefix.replace("{tag}", &encoded);
        self.tag.starts_with("unastar-v")
            && self
                .tag
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._+-".contains(&c))
            && self.commit.len() == 40
            && self.commit.bytes().all(|c| c.is_ascii_hexdigit())
            && prefix
                == format!(
                    "https://github.com/cinnabar-mc/axolotl-stack/releases/download/{encoded}"
                )
            && self.targets.iter().all(|(triple, target)| {
                let (suffix, binary) = if triple.ends_with("-windows-msvc") {
                    ("zip", "unastar.exe")
                } else {
                    ("tar.gz", "unastar")
                };
                target.asset == format!("unastar-{triple}.{suffix}")
                    && target.binary == binary
                    && target.archive.url == format!("{prefix}/{}", target.asset)
                    && target.archive.size.is_some_and(|size| size > 0)
                    && valid_digest(&target.archive.sha256)
            })
    }
}

/// Pins use lowercase hexadecimal so the streamed digest can be compared directly.
fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

impl Sources {
    /// Use the same exact Linux archive for data on every host, including hosts without Docker.
    fn pinned() -> Self {
        let release: Release = serde_json::from_str(RELEASE).expect("Unastar source manifest");
        let java: Java = serde_json::from_str(JAVA).expect("Java worldgen source manifest");
        let server = server_pin();
        assert!(release.valid());
        assert!(
            java.schema == 1
                && java.artifact_policy == "local-only"
                && valid_digest(&java.jar.sha256)
        );
        assert!(valid_digest(&server.bds_linux_sha256));
        Self {
            release,
            bds: Artifact {
                url: download::direct_url("linux", &server.server_version),
                sha256: server.bds_linux_sha256.clone(),
                size: None,
            },
            java,
        }
    }
}

/// GitHub redirects public release assets to its signed object storage URLs.
fn allowed(url: &Url) -> bool {
    download::official_host(url)
        || (url.scheme() == "https"
            && matches!(
                url.host_str(),
                Some(
                    "github.com"
                        | "release-assets.githubusercontent.com"
                        | "objects.githubusercontent.com"
                        | "piston-data.mojang.com"
                )
            ))
}

/// The manager serializes world launches. Only an active start touches this cache.
pub(super) struct UnastarProvision {
    pub(super) downloads: Provisioner,
    sources: OnceLock<Sources>,
    pub(super) root: PathBuf,
}

impl UnastarProvision {
    /// Capture paths only. Listing worlds and first-run setup must not start any acquisition.
    pub(super) fn new(layout: &InstallLayout) -> Self {
        let mut downloads = Provisioner::new(layout.bds_dir(), server_pin().server_version.clone());
        downloads.allow_host = Arc::new(allowed);
        Self {
            downloads,
            sources: OnceLock::new(),
            root: layout.user_data_root.join("unastar"),
        }
    }

    /// Stage a complete verified artifact on the cache filesystem, cleaning up on all exits.
    fn fetch(
        &self,
        artifact: &Artifact,
        label: &str,
        cancel: &Cancel,
    ) -> Result<TempPath, WorldError> {
        if !self.downloads.eula_accepted() {
            return Err(WorldError::EulaRequired);
        }
        check_cancel(cancel)?;
        create_private_dir(&self.root).map_err(io_error)?;
        let mut file = NamedTempFile::new_in(&self.root).map_err(io_error)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(io_error)?;
        let client = self.downloads.client()?;
        let mut hash = Sha256::new();
        self.downloads
            .set_op(Some(SetupState::Downloading), Some(label), 0, 0);
        let size = runtime
            .block_on(self.downloads.fetch_into(
                &client,
                file.as_file_mut(),
                &mut hash,
                label,
                &artifact.url,
                cancel,
            ))
            .map_err(Fetch::into_error)?;
        check_cancel(cancel)?;
        if artifact.size.is_some_and(|expected| size != expected)
            || format!("{:x}", hash.finalize()) != artifact.sha256
        {
            return Err(failed(format!(
                "{label} failed size or SHA-256 verification"
            )));
        }
        self.downloads
            .set_op(Some(SetupState::Unpacking), Some(label), size, size);
        Ok(file.into_temp_path())
    }

    /// Each pin owns a separate executable so upgrades and rollbacks never shadow local installs.
    pub(super) fn managed_binary(&self, cancel: &Cancel) -> Result<Option<PathBuf>, WorldError> {
        let release = &self.sources.get_or_init(Sources::pinned).release;
        let Some(target) = triple(self.downloads.platform).and_then(|key| release.targets.get(key))
        else {
            return Ok(None);
        };
        let dir = self
            .root
            .join("releases")
            .join(format!("{}-{}", release.tag, target.archive.sha256));
        let destination = dir.join(&target.binary);
        if destination.is_file() {
            return Ok(Some(destination));
        }
        let archive = self.fetch(&target.archive, &release.tag, cancel)?;
        let stage = tempfile::tempdir_in(&self.root).map_err(io_error)?;
        let binary = stage.path().join(&target.binary);
        if target.asset.ends_with(".zip") {
            unpack::extract_selected(
                stage.path(),
                &archive,
                &BINARY_LIMITS,
                &|| cancel.is_cancelled(),
                |path| path == Path::new(&target.binary),
            )?;
        } else {
            extract_tar(&archive, &binary, cancel)?;
        }
        if !binary.is_file() || binary.metadata().map_err(io_error)?.len() == 0 {
            return Err(failed("Unastar release has no executable"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).map_err(io_error)?;
        }
        check_cancel(cancel)?;
        create_private_dir(&dir).map_err(io_error)?;
        let staged = TempPath::try_from_path(binary).map_err(io_error)?;
        if let Err(error) = staged.persist_noclobber(&destination)
            && !(error.error.kind() == io::ErrorKind::AlreadyExists && destination.is_file())
        {
            return Err(io_error(error.error));
        }
        Ok(Some(destination))
    }

    /// Legacy builds accept an existing cache but never initiate a data download.
    pub(super) fn configure_data(
        &self,
        command: &mut Command,
        required: bool,
        cancel: &Cancel,
    ) -> Result<(), WorldError> {
        let sources = self.sources.get_or_init(Sources::pinned);
        let data = std::path::absolute(self.root.join("worldgen-data")).map_err(io_error)?;
        let bds = data
            .join("bds")
            .join(format!("{}-{}", self.downloads.version, sources.bds.sha256));
        let jar = data
            .join("java")
            .join(format!(
                "{}-{}",
                sources.java.version, sources.java.jar.sha256
            ))
            .join("server.jar");
        let present = |path: &Path| match path.try_exists() {
            Err(_) if !required => Ok(false),
            result => result.map_err(io_error),
        };
        let has_bds_dir = present(&bds)?;
        let has_bds = has_bds_dir && packs_ready(&bds, &sources.bds);
        if required && !has_bds {
            if has_bds_dir {
                return Err(failed(format!(
                    "incomplete Bedrock cache at {}",
                    bds.display()
                )));
            }
            self.install_packs(&bds, &sources.bds, cancel)?;
        }
        if required || has_bds {
            command
                .env("UNASTAR_BDS_DIR", &bds)
                .env("UNASTAR_DATA_DIR", &bds);
        }
        let has_jar_file = present(&jar)?;
        let has_jar = has_jar_file && verified(&jar, &sources.java.jar, cancel)?;
        if required && !has_jar {
            if has_jar_file {
                return Err(failed(format!("invalid Java cache at {}", jar.display())));
            }
            self.install_jar(&jar, &sources.java, cancel)?;
        }
        if required || has_jar {
            command.env("UNASTAR_JAVA_SERVER_JAR", jar);
        }
        Ok(())
    }

    /// A competing publisher wins only if its file matches this pin.
    fn install_jar(&self, dest: &Path, java: &Java, cancel: &Cancel) -> Result<(), WorldError> {
        let file = self.fetch(&java.jar, &format!("Java {}", java.version), cancel)?;
        create_private_dir(dest.parent().expect("Java cache folder")).map_err(io_error)?;
        check_cancel(cancel)?;
        match file.persist_noclobber(dest) {
            Ok(()) => Ok(()),
            Err(error)
                if error.error.kind() == io::ErrorKind::AlreadyExists
                    && verified(dest, &java.jar, cancel)? =>
            {
                Ok(())
            }
            Err(error) => Err(io_error(error.error)),
        }
    }

    /// Publish just the two data trees after validating the entire archive and the selected files.
    fn install_packs(
        &self,
        dest: &Path,
        source: &Artifact,
        cancel: &Cancel,
    ) -> Result<(), WorldError> {
        let label = format!("Bedrock {}", self.downloads.version);
        let archive = self.fetch(source, &label, cancel)?;
        let parent = dest.parent().expect("BDS cache folder");
        create_private_dir(parent).map_err(io_error)?;
        let stage = tempfile::tempdir_in(parent).map_err(io_error)?;
        let packs = stage.path().join("packs");
        unpack::extract_selected(
            &packs,
            &archive,
            &BDS_LIMITS,
            &|| cancel.is_cancelled(),
            |path| path.starts_with(PACKS) || path.starts_with(DEFINITIONS),
        )?;
        if !has_packs(&packs) {
            return Err(failed("dedicated server archive lacks worldgen data"));
        }
        let manifest = serde_json::json!({"zip_sha256": source.sha256, "url": source.url});
        write_private(
            &packs.join(INSTALL_MANIFEST),
            manifest.to_string().as_bytes(),
        )
        .map_err(io_error)?;
        check_cancel(cancel)?;
        // A competing launcher may have published the same nonempty directory first.
        match fs::rename(packs, dest) {
            Ok(()) => Ok(()),
            Err(_) if packs_ready(dest, source) => Ok(()),
            Err(error) => Err(io_error(error)),
        }
    }
}

/// A completed publication has both data trees and the requested archive digest.
fn packs_ready(dir: &Path, source: &Artifact) -> bool {
    has_packs(dir) && unpack::install_digest(dir).as_ref() == Some(&source.sha256)
}

/// A lone empty archive directory does not supply runtime data.
fn has_packs(dir: &Path) -> bool {
    [PACKS, DEFINITIONS].iter().all(|name| {
        fs::read_dir(dir.join(name))
            .is_ok_and(|mut entries| entries.next().is_some_and(|entry| entry.is_ok()))
    })
}

/// Reject a partial or damaged Java cache without reading a whole JAR into memory.
fn verified(path: &Path, artifact: &Artifact, cancel: &Cancel) -> Result<bool, WorldError> {
    let Ok(mut file) = File::open(path) else {
        return Ok(false);
    };
    if artifact.size != Some(file.metadata().map_err(io_error)?.len()) {
        return Ok(false);
    }
    let mut hash = Sha256::new();
    copy_checked(&mut file, &mut hash, cancel)?;
    Ok(format!("{:x}", hash.finalize()) == artifact.sha256)
}

/// Unix releases carry one root executable alongside license files. Never unpack archive paths.
fn extract_tar(archive: &Path, binary: &Path, cancel: &Cancel) -> Result<(), WorldError> {
    let reader = flate2::read::GzDecoder::new(File::open(archive).map_err(io_error)?);
    let mut tar = tar::Archive::new(reader.take(BINARY_LIMITS.max_total_bytes));
    let executable = Component::Normal(binary.file_name().expect("release binary"));
    let mut total = 0u64;
    for (index, entry) in tar.entries().map_err(io_error)?.enumerate() {
        check_cancel(cancel)?;
        let mut entry = entry.map_err(io_error)?;
        let kind = entry.header().entry_type();
        let path = entry.path().map_err(io_error)?;
        let parts = path.components().filter(|part| *part != Component::CurDir);
        let size = entry.size();
        total = total.saturating_add(size);
        if index as u64 >= BINARY_LIMITS.max_entries
            || size > BINARY_LIMITS.max_file_bytes
            || total > BINARY_LIMITS.max_total_bytes
            || parts
                .clone()
                .any(|part| !matches!(part, Component::Normal(_)))
            || !(kind.is_file() || kind.is_dir() || kind.is_pax_global_extensions())
        {
            return Err(WorldError::Rejected("invalid Unastar release entry".into()));
        }
        if kind.is_file() && parts.eq([executable]) {
            let mut file = File::create_new(binary).map_err(io_error)?;
            copy_checked(&mut entry, &mut file, cancel)?;
            if file.metadata().map_err(io_error)?.len() != size {
                return Err(failed("truncated Unastar executable"));
            }
        }
    }
    Ok(())
}

/// Check cancellation between chunks of large local files.
fn copy_checked(
    input: &mut impl Read,
    output: &mut impl Write,
    cancel: &Cancel,
) -> Result<(), WorldError> {
    let mut buffer = vec![0; 256 << 10];
    loop {
        check_cancel(cancel)?;
        let count = input.read(&mut buffer).map_err(io_error)?;
        if count == 0 {
            return Ok(());
        }
        output.write_all(&buffer[..count]).map_err(io_error)?;
    }
}

/// Do not publish a completed transfer if the player already left.
fn check_cancel(cancel: &Cancel) -> Result<(), WorldError> {
    if cancel.is_cancelled() {
        Err(WorldError::Cancelled)
    } else {
        Ok(())
    }
}

/// Keep cache paths in diagnostics only.
fn io_error(error: io::Error) -> WorldError {
    failed(format!("prepare Rust BDS: {error}"))
}

#[cfg(test)]
#[path = "unastar_provision_tests.rs"]
mod tests;

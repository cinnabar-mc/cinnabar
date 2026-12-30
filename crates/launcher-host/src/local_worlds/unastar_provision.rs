//! Rust BDS downloads share the Minecraft consent record, never the runnable BDS installation.

use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex, OnceLock},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use launcher::{install_layout::InstallLayout, local_worlds::world::SetupState};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tempfile::{NamedTempFile, TempPath};
use url::Url;

use crate::local_worlds::{
    Cancel, CancelHandle, cancel_pair, create_private_dir,
    download::{self, Fetch},
    file_cache::FileCache,
    lock,
    provision::{Platform, Provisioner},
    server_pin,
    store::write_atomic,
    unpack::{self, BDS_LIMITS, INSTALL_MANIFEST, UnpackLimits},
    world::{WorldError, failed},
    write_private,
};

const RELEASE: &str = include_str!("../../../../assets/unastar-source.json");
const RELEASES: &str = "https://github.com/cinnabar-mc/axolotl-stack/releases";
const LATEST: &str = "/latest/download/unastar-release-manifest.json";
const MAX_MANIFEST_BYTES: usize = 64 * 1024;
const CHECK_TIMEOUT: Duration = Duration::from_secs(3);
const CHECK_INTERVAL: Duration = Duration::from_secs(15 * 60);
const JAVA_SOURCE: &str = include_str!("../../../../assets/java-worldgen-source.json");
/// The last release that reached readiness.
const ACTIVE: &str = "latest";
/// A verified update that no launch has tried yet.
const STAGED: &str = "staged";
const TAG_PREFIX: &str = "unastar-v";
const PACKS: &str = "behavior_packs";
const DEFINITIONS: &str = "definitions";
const BINARY_LIMITS: UnpackLimits = UnpackLimits {
    label: "Unastar release",
    refuse_links: true,
    ..BDS_LIMITS
};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
struct Artifact {
    url: String,
    sha256: String,
    size: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Target {
    asset: String,
    binary: String,
    #[serde(flatten)]
    archive: Artifact,
}

#[derive(Deserialize)]
struct Pin {
    artifact_policy: String,
    manifest_url: String,
    #[serde(flatten)]
    release: Release,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Release {
    schema: u32,
    tag: String,
    commit: String,
    protocol: i32,
    game_version: String,
    targets: BTreeMap<String, Target>,
}

/// Dropping a launch before readiness leaves the last working manifest intact.
#[derive(Debug)]
pub(super) struct PendingActivation {
    pub(super) normal_generator: &'static str,
    replacement: Option<Release>,
    notice: Option<String>, // Set only when a newer release replaces a working one.
    first_check: bool,
}

#[derive(Clone, Deserialize)]
struct Java {
    schema: u32,
    artifact_policy: String,
    version: String,
    #[serde(flatten)]
    jar: Artifact,
}

#[derive(Clone)]
struct Sources {
    releases: String,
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
    /// Every target belongs to the same tag in the launcher's trusted repository.
    fn valid(&self, releases: &str) -> bool {
        if self.schema != 1
            || self.protocol != protocol::PROTOCOL_VERSION
            || self.game_version != protocol::GAME_VERSION
        {
            return false;
        }
        if self.targets.is_empty() {
            return self.tag.is_empty() && self.commit.is_empty();
        }
        let (version, build) = self.version();
        let encoded = self.tag.replace('+', "%2B");
        let prefix = format!("{releases}/download/{encoded}");
        version.starts_with(|c: char| c.is_ascii_digit())
            && update_manifest::select::newer_build(&version, build, "0.0.0", 0).is_ok()
            && self.commit.len() == 40
            && self.commit.bytes().all(|c| c.is_ascii_hexdigit())
            && self.targets.iter().all(|(triple, target)| {
                let (suffix, binary) = if triple.ends_with("-windows-msvc") {
                    ("zip", "unastar.exe")
                } else {
                    ("tar.gz", "unastar")
                };
                !triple.is_empty()
                    && triple
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
                    && target.asset == format!("unastar-{triple}.{suffix}")
                    && target.binary == binary
                    && target.archive.url == format!("{prefix}/{}", target.asset)
                    && target.archive.size.is_some_and(|size| size > 0)
                    && valid_digest(&target.archive.sha256)
            })
    }

    /// Unastar's fourth numeric component is a build number, before any SemVer suffix.
    fn version(&self) -> (String, u64) {
        let version = self.tag.strip_prefix(TAG_PREFIX).unwrap_or_default();
        let (core, suffix) = version.split_at(version.find(['-', '+']).unwrap_or(version.len()));
        if let Some((base, build)) = core.rsplit_once('.')
            && base.matches('.').count() == 2
            && let Ok(build) = build.parse()
        {
            return (format!("{base}{suffix}"), build);
        }
        (version.to_owned(), 0)
    }

    /// An empty pin has no version floor. Unorderable tags never displace an installation.
    fn newer_than(&self, other: &Self) -> bool {
        if other.tag.is_empty() {
            return true;
        }
        let (version, build) = self.version();
        let (current, installed) = other.version();
        update_manifest::select::newer_build(&version, build, &current, installed).unwrap_or(false)
    }

    /// What the player reads once this release replaces `previous`, unless it is only a rebuild.
    fn update_notice(&self, previous: &Self) -> Option<String> {
        let version = self.tag.strip_prefix(TAG_PREFIX)?;
        self.newer_than(previous)
            .then(|| format!("Unastar updated to {version}"))
    }

    /// The archive digest keeps distinct builds of a tag in separate directories.
    fn binary(&self, dir: &Path, target: &Target) -> PathBuf {
        dir.join(format!("{}-{}", self.tag, target.archive.sha256))
            .join(&target.binary)
    }

    /// Pins and updates share one [`ACTIVE`] and one [`STAGED`] selection per protocol.
    fn manifest_name(&self, selection: &str) -> String {
        format!("{selection}-protocol-{}.json", self.protocol)
    }

    /// Store only the bounded wire format, without launcher-only settings.
    fn record(&self, dir: &Path, selection: &str) -> io::Result<()> {
        let bytes = serde_json::to_vec(self)?;
        if bytes.len() > MAX_MANIFEST_BYTES {
            return Err(io::Error::other("Unastar manifest too large"));
        }
        write_atomic(dir, &self.manifest_name(selection), &bytes)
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
        let pin: Pin = serde_json::from_str(RELEASE).expect("Unastar source manifest");
        let releases = pin
            .manifest_url
            .strip_suffix(LATEST)
            .expect("Unastar latest manifest");
        assert_eq!(releases, RELEASES);
        assert_eq!(pin.artifact_policy, "local-only");
        let java: Java = serde_json::from_str(JAVA_SOURCE).expect("Java worldgen source manifest");
        let server = server_pin();
        assert!(pin.release.valid(releases));
        assert!(
            java.schema == 1
                && java.artifact_policy == "local-only"
                && valid_digest(&java.jar.sha256)
        );
        assert!(valid_digest(&server.bds_linux_sha256));
        Self {
            releases: releases.to_owned(),
            release: pin.release,
            bds: Artifact {
                url: download::direct_url("linux", &server.server_version),
                sha256: server.bds_linux_sha256.clone(),
                size: None,
            },
            java,
        }
    }

    /// Disk and network manifests have the same size, compatibility and URL requirements.
    fn compatible(&self, bytes: &[u8], key: &str) -> Option<Release> {
        if bytes.len() > MAX_MANIFEST_BYTES {
            return None;
        }
        let release: Release = serde_json::from_slice(bytes).ok()?;
        (release.protocol == self.release.protocol
            && release.targets.contains_key(key)
            && release.valid(&self.releases))
        .then_some(release)
    }

    /// Retain the verified archive identity even when the installation needs repair.
    fn installed(&self, key: &str, manifest: &Path) -> Option<Release> {
        let metadata = manifest.symlink_metadata().ok()?;
        if !metadata.is_file() || metadata.len() > MAX_MANIFEST_BYTES as u64 {
            return None;
        }
        let mut bytes = Vec::new();
        File::open(manifest)
            .ok()?
            .take(MAX_MANIFEST_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        self.compatible(&bytes, key)
    }
}

/// Only a nonempty regular file can serve as an offline fallback.
fn installed_binary(path: &Path) -> bool {
    path.symlink_metadata()
        .is_ok_and(|meta| meta.is_file() && meta.len() > 0)
}

/// GitHub redirects public release assets to its signed object storage URLs.
fn github_release(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && (url
            .as_str()
            .strip_prefix(RELEASES)
            .is_some_and(|path| path == LATEST || path.starts_with("/download/"))
            || matches!(
                url.host_str(),
                Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com")
            ))
}

/// Mojang hosts serve worldgen data only.
fn allowed(url: &Url) -> bool {
    github_release(url)
        || download::official_host(url)
        || (url.scheme() == "https" && url.host_str() == Some("piston-data.mojang.com"))
}

/// The manager serializes world launches. A launch may leave one update running behind it.
pub(super) struct UnastarProvision {
    pub(super) downloads: Provisioner,
    sources: OnceLock<Sources>,
    next_check: Arc<Mutex<Option<Instant>>>,
    check_timeout: Duration,
    probe: fn(&Path, &Cancel) -> Result<&'static str, WorldError>,
    pub(super) root: PathBuf,
    generators: FileCache<&'static str>,
    verified_jars: FileCache<()>,
    update: Mutex<Option<(CancelHandle, JoinHandle<()>)>>,
    notice: Mutex<Option<String>>, // The last activated upgrade, until a joined host reads it.
}

/// Waits for the cancelled update, so its thread, probe and temporary files never outlive this.
impl Drop for UnastarProvision {
    fn drop(&mut self) {
        self.stop_update();
    }
}

impl UnastarProvision {
    /// Capture paths only. Listing worlds and first-run setup must not start any acquisition.
    pub(super) fn new(layout: &InstallLayout) -> Self {
        let mut downloads = Provisioner::new(layout.bds_dir(), server_pin().server_version.clone());
        downloads.allow_host = Arc::new(allowed);
        Self {
            downloads,
            sources: OnceLock::new(),
            next_check: Arc::default(),
            check_timeout: CHECK_TIMEOUT,
            probe: super::validate_managed,
            root: layout.user_data_root.join("unastar"),
            generators: FileCache::default(),
            verified_jars: FileCache::default(),
            update: Mutex::default(),
            notice: Mutex::default(),
        }
    }

    /// A copy whose downloads never appear as the loading world's progress.
    fn for_update(&self) -> Self {
        let from = &self.downloads;
        let mut downloads = Provisioner::new(from.root.clone(), from.version.clone());
        downloads.platform = from.platform;
        downloads.allow_host = Arc::clone(&from.allow_host);
        downloads.stall_timeout = from.stall_timeout;
        Self {
            downloads,
            sources: self.sources.clone(),
            next_check: Arc::default(),
            check_timeout: self.check_timeout,
            probe: self.probe,
            root: self.root.clone(),
            generators: FileCache::default(),
            verified_jars: FileCache::default(),
            update: Mutex::default(),
            notice: Mutex::default(),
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
        let client = if artifact.url.starts_with(RELEASES) {
            Provisioner::client_with_redirects(Arc::new(github_release))?
        } else {
            self.downloads.client()?
        };
        let mut hash = Sha256::new();
        self.downloads
            .set_op(Some(SetupState::Downloading), Some(label), 0, 0);
        let result = runtime.block_on(self.downloads.fetch_into(
            &client,
            file.as_file_mut(),
            &mut hash,
            label,
            &artifact.url,
            cancel,
        ));
        runtime.shutdown_background();
        let size = result.map_err(Fetch::into_error)?;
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

    /// The timeout covers redirects and the whole body, even if the peer keeps sending bytes.
    fn latest(&self, sources: &Sources, key: &str, cancel: &Cancel) -> anyhow::Result<Release> {
        let client = Provisioner::client_with_redirects(Arc::new(github_release))?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let read = async {
            let url = format!("{}{LATEST}", sources.releases);
            let mut response = self
                .downloads
                .get(&client, &url, 0, cancel)
                .await
                .map_err(Fetch::into_error)?;
            let mut body = Vec::new();
            while let Some(chunk) = response.chunk().await? {
                anyhow::ensure!(
                    body.len() + chunk.len() <= MAX_MANIFEST_BYTES,
                    "Unastar manifest too large"
                );
                body.extend_from_slice(&chunk);
            }
            sources
                .compatible(&body, key)
                .ok_or_else(|| anyhow::anyhow!("invalid or incompatible Unastar manifest"))
        };
        let result = runtime.block_on(download::bounded(read, self.check_timeout, cancel));
        // A cancelled DNS lookup may still be running on the blocking pool.
        runtime.shutdown_background();
        result.map_err(Fetch::into_error)?
    }

    /// A release that already worked here needs no network. Otherwise install one first, newest
    /// before older. The child still has to reach its ready marker.
    pub(super) fn managed_binary(
        &self,
        cancel: &Cancel,
    ) -> Result<Option<(PathBuf, PendingActivation)>, WorldError> {
        check_cancel(cancel)?;
        let Some(key) = triple(self.downloads.platform) else {
            return Ok(None);
        };
        if !self.downloads.eula_accepted() {
            return Err(WorldError::EulaRequired);
        }
        let sources = self.sources.get_or_init(Sources::pinned);
        let pin = &sources.release;
        let dir = self.root.join("releases");
        let cached = sources.installed(key, &dir.join(pin.manifest_name(ACTIVE)));
        let pending = |release: &Release, first_check, normal_generator| PendingActivation {
            normal_generator,
            replacement: cached
                .as_ref()
                .is_none_or(|old| {
                    old.targets.get(key) != release.targets.get(key) && !old.newer_than(release)
                })
                .then(|| release.clone()),
            notice: cached.as_ref().and_then(|old| release.update_notice(old)),
            first_check,
        };
        let manifest = dir.join(pin.manifest_name(STAGED));
        let update = sources
            .installed(key, &manifest)
            .filter(|update| cached.as_ref().is_none_or(|old| update.newer_than(old)));
        for (release, staged) in [(update.as_ref(), true), (cached.as_ref(), false)] {
            let Some(release) = release else {
                continue;
            };
            let target = &release.targets[key];
            // This client may rely on a server at least as new as its pin.
            if pin.targets.get(key) != Some(target) && !release.newer_than(pin) {
                continue;
            }
            let path = release.binary(&dir, target);
            let generator = self.installed_generator(release, &path, cancel)?;
            // Claimed only after an uncancelled probe, so an update that crashes fails one open.
            let claimed = !staged || fs::remove_file(&manifest).is_ok();
            if let Some(generator) = generator
                && claimed
            {
                self.update_in_background(key, release);
                return Ok(Some((path, pending(release, false, generator))));
            }
        }
        // The download below replaces one still running behind an earlier launch.
        self.stop_update();
        let due = self.check_due();
        let latest = if due {
            match self.latest(sources, key, cancel) {
                Ok(release) => Some(release),
                Err(error) => {
                    tracing::debug!("Unastar release check failed: {error}");
                    None
                }
            }
        } else {
            None
        };
        check_cancel(cancel)?;
        let (preferred, fallback) = match cached.as_ref() {
            Some(previous) if pin.targets.get(key) != previous.targets.get(key) => {
                // A staged pin may have crashed before readiness. Keep the working build offline.
                let unconfirmed = latest.is_none()
                    && pin
                        .targets
                        .get(key)
                        .is_some_and(|target| installed_binary(&pin.binary(&dir, target)));
                if previous.newer_than(pin) || unconfirmed {
                    (previous, Some(pin))
                } else {
                    (pin, Some(previous))
                }
            }
            _ => (pin, None),
        };
        let update = latest.filter(|release| release.newer_than(preferred));
        let mut failure = None;
        for release in [update.as_ref(), Some(preferred), fallback]
            .into_iter()
            .flatten()
        {
            let Some(target) = release.targets.get(key) else {
                continue;
            };
            let result = self.install(release, target, &dir, cancel);
            check_cancel(cancel)?;
            match result {
                Ok((path, generator)) => {
                    // A failed upgrade should reopen the working build before trying GitHub again.
                    if due && cached.is_some() {
                        self.defer_check();
                    }
                    return Ok(Some((
                        path,
                        pending(release, due && cached.is_none(), generator),
                    )));
                }
                Err(error) => {
                    tracing::warn!(tag = %release.tag, "Unastar release unavailable: {error}");
                    failure = Some(error);
                }
            }
        }
        *lock(&self.next_check) = None;
        failure.map_or(Ok(None), Err)
    }

    /// A cache write failure must not stop a running world or delay the next attempt.
    pub(super) fn activate(&self, pending: PendingActivation) {
        if let Some(release) = pending.replacement
            && let Err(error) = release.record(&self.root.join("releases"), ACTIVE)
        {
            tracing::warn!("could not cache Unastar release manifest: {error}");
            *lock(&self.next_check) = None;
        } else {
            if pending.notice.is_some() {
                *lock(&self.notice) = pending.notice;
            }
            if pending.first_check {
                self.defer_check();
            }
        }
    }

    /// Takes the notice of the last activated upgrade.
    pub(super) fn take_notice(&self) -> Option<String> {
        lock(&self.notice).take()
    }

    /// Measure the interval from completion so a slow download cannot exhaust it.
    fn defer_check(&self) {
        *lock(&self.next_check) = Some(Instant::now() + CHECK_INTERVAL);
    }

    /// Without a deadline, the next open checks again.
    fn check_due(&self) -> bool {
        lock(&self.next_check).is_none_or(|deadline| Instant::now() >= deadline)
    }

    /// Run at most one due update, on a thread that outlives the open but not this provisioner.
    fn update_in_background(&self, key: &'static str, launched: &Release) {
        let mut update = lock(&self.update);
        let running = update
            .as_ref()
            .is_some_and(|(_, thread)| !thread.is_finished());
        if running || !self.check_due() {
            return;
        }
        let (handle, cancel) = cancel_pair();
        let (worker, launched) = (self.for_update(), launched.clone());
        let next_check = Arc::clone(&self.next_check);
        let spawned = thread::Builder::new()
            .name("unastar-update".to_owned())
            .spawn(move || {
                if let Err(error) = worker.stage_update(key, &launched, &cancel) {
                    tracing::debug!("Unastar background update failed: {error}");
                }
                if !cancel.is_cancelled() {
                    *lock(&next_check) = Some(Instant::now() + CHECK_INTERVAL);
                }
            });
        match spawned {
            Ok(thread) => *update = Some((handle, thread)),
            Err(error) => tracing::warn!("cannot check for Unastar updates: {error}"),
        }
    }

    /// Install a release newer than the launched one and leave it for the next open.
    fn stage_update(&self, key: &str, launched: &Release, cancel: &Cancel) -> anyhow::Result<()> {
        let sources = self.sources.get_or_init(Sources::pinned);
        let release = self.latest(sources, key, cancel)?;
        if release.newer_than(launched) {
            let dir = self.root.join("releases");
            self.install(&release, &release.targets[key], &dir, cancel)?;
            check_cancel(cancel)?;
            release.record(&dir, STAGED)?;
        }
        Ok(())
    }

    /// Cancel the background update, if any, and wait for its thread.
    fn stop_update(&self) {
        let update = lock(&self.update).take();
        if let Some((handle, thread)) = update {
            drop(handle);
            let _ = thread.join();
        }
    }

    /// Returns the Infinite default only for an installed executable that passed its probe.
    fn installed_generator(
        &self,
        release: &Release,
        path: &Path,
        cancel: &Cancel,
    ) -> Result<Option<&'static str>, WorldError> {
        if !installed_binary(path) {
            return Ok(None);
        }
        let probe = || match (self.probe)(path, cancel) {
            Ok(generator) => Ok(Some(generator)),
            Err(_) if cancel.is_cancelled() => Err(WorldError::Cancelled),
            Err(error) => {
                tracing::warn!(tag = %release.tag, "unusable Unastar binary: {error}");
                Ok(None)
            }
        };
        self.generators.get_or_check(path, probe)
    }

    /// Stage and verify the executable before making the versioned path visible.
    fn install(
        &self,
        release: &Release,
        target: &Target,
        releases: &Path,
        cancel: &Cancel,
    ) -> Result<(PathBuf, &'static str), WorldError> {
        let destination = release.binary(releases, target);
        if let Some(generator) = self.installed_generator(release, &destination, cancel)? {
            return Ok((destination, generator));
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
        let generator = (self.probe)(&binary, cancel)?;
        check_cancel(cancel)?;
        create_private_dir(destination.parent().expect("release folder")).map_err(io_error)?;
        TempPath::try_from_path(binary)
            .map_err(io_error)?
            .persist(&destination)
            .map_err(|error| io_error(error.error))?;
        Ok((destination, generator))
    }

    /// Builds without runtime data support can use cached files offline.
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
        let hash =
            || verified(&jar, &sources.java.jar, cancel).map(|matches| matches.then_some(()));
        let has_jar = has_jar_file && self.verified_jars.get_or_check(&jar, hash)?.is_some();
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

#[cfg(test)]
#[path = "unastar_provision_update_tests.rs"]
mod update_tests;

//! Bounded extraction of `vanilla_music` sound files from an installed Android APK split set.

use std::{
    fmt, fs,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

#[cfg(target_os = "android")]
use launcher::install_layout::InstallLayout;

/// Cache directory below the preparation workspace.
#[cfg(target_os = "android")]
const CACHE_DIR: &str = "vanilla-music";
/// Records the APK identity the cached pack came from.
pub(super) const STAMP_FILE: &str = "source-stamp";
/// Delay before retrying an APK identity whose extraction failed transiently.
const RETRY_DELAY_SECS: u64 = 6 * 60 * 60;
const MAX_FILES: usize = 4096;
const MAX_BYTES: u64 = 1 << 30;
const MAX_FILE_BYTES: u64 = assets::MAX_FSB_INPUT_BYTES as u64;
const PACK_PREFIXES: &[&str] = &[
    "assets/assets/resource_packs/vanilla_music/",
    "assets/resource_packs/vanilla_music/",
    "resource_packs/vanilla_music/",
];

#[cfg(target_os = "android")]
pub(super) fn cache_dir(layout: &InstallLayout) -> PathBuf {
    layout.prepare_workspace().join(CACHE_DIR)
}

#[derive(Debug)]
pub(super) enum ExtractError {
    NoPack,
    Cancelled,
    Failed(anyhow::Error),
}

impl fmt::Display for ExtractError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoPack => formatter.write_str("the installed APKs contain no vanilla_music pack"),
            Self::Cancelled => formatter.write_str("extraction was cancelled"),
            Self::Failed(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for ExtractError {}

fn failed(action: &str, path: &Path, error: impl fmt::Display) -> ExtractError {
    ExtractError::Failed(anyhow::anyhow!("{action} {}: {error}", path.display()))
}

/// Identity of every candidate APK from its path, length and modification time.
pub(super) fn source_stamp(paths: &[PathBuf]) -> Option<String> {
    if paths.is_empty() {
        return None;
    }
    let mut stamp = String::new();
    for path in paths {
        let meta = fs::metadata(path).ok()?;
        let modified = meta
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |since| since.as_nanos());
        stamp.push_str(&format!(
            "path={}\nlen={}\nmtime={modified}\n",
            path.display(),
            meta.len()
        ));
    }
    Some(stamp)
}

/// Whether `cache` is a usable pack matching the current APK identities.
pub(super) fn cache_current(cache: &Path, archives: &[PathBuf]) -> bool {
    if !assets::vanilla_music::is_pack_dir(cache) {
        return false;
    }
    if archives.is_empty() {
        return true;
    }
    match source_stamp(archives) {
        Some(stamp) => fs::read_to_string(cache.join(STAMP_FILE)).is_ok_and(|saved| saved == stamp),
        None => true,
    }
}

/// Marker beside the cache recording APKs already checked without finding a music pack.
fn checked_path(cache: &Path) -> PathBuf {
    cache.with_extension("checked")
}

fn retry_path(cache: &Path) -> PathBuf {
    cache.with_extension("retry")
}

/// Records a transient extraction failure so setup can finish and retry later.
pub(super) fn write_retry(cache: &Path, stamp: &str, now: u64) {
    let path = retry_path(cache);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let retry_at = now.saturating_add(RETRY_DELAY_SECS);
    let _ = fs::write(path, format!("{retry_at}\n{stamp}"));
}

pub(super) fn clear_retry(cache: &Path) {
    let _ = fs::remove_file(retry_path(cache));
}

/// Whether this exact APK set failed extraction recently and its retry delay has not elapsed.
pub(super) fn retry_waiting(cache: &Path, archives: &[PathBuf], now: u64) -> bool {
    let Some(stamp) = source_stamp(archives) else {
        return false;
    };
    let Ok(saved) = fs::read_to_string(retry_path(cache)) else {
        return false;
    };
    let Some((retry_at, saved_stamp)) = saved.split_once('\n') else {
        return false;
    };
    saved_stamp == stamp && now < retry_at.parse().unwrap_or(0)
}

/// Whether this exact APK split set was already checked and shipped no music pack.
pub(super) fn checked_current(cache: &Path, archives: &[PathBuf]) -> bool {
    let Some(stamp) = source_stamp(archives) else {
        return false;
    };
    fs::read_to_string(checked_path(cache)).is_ok_and(|saved| saved == stamp)
}

/// Records that `archives` were fully inspected without finding a music pack.
pub(super) fn write_checked(cache: &Path, stamp: &str) {
    let path = checked_path(cache);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(path, stamp);
}

/// Clears an earlier no-pack marker after a successful extraction.
pub(super) fn clear_checked(cache: &Path) {
    let _ = fs::remove_file(checked_path(cache));
}

fn cleanup(staging: &Path) {
    let _ = fs::remove_dir_all(staging);
}

/// Restores a retained cache left beside the target by an interrupted publication.
pub(super) fn recover(cache: &Path) {
    let old = cache.with_extension("old");
    if !cache.exists() && assets::vanilla_music::is_pack_dir(&old) {
        let _ = fs::rename(&old, cache);
    }
}

/// Extracts only `.ogg` and `.fsb` files below the APKs' `vanilla_music/sounds/` trees into
/// `cache`, replacing any earlier copy after the new one is complete.
pub(super) fn extract_archives(
    archives: &[PathBuf],
    cache: &Path,
    stamp: &str,
    cancel: &AtomicBool,
) -> Result<(), ExtractError> {
    let staging = cache.with_extension("partial");
    let _ = fs::remove_dir_all(&staging);
    if let Some(parent) = cache.parent() {
        fs::create_dir_all(parent).map_err(|error| failed("create", parent, error))?;
    }
    if let Err(error) = extract_into(archives, &staging, stamp, cancel) {
        cleanup(&staging);
        return Err(error);
    }
    let old = cache.with_extension("old");
    let _ = fs::remove_dir_all(&old);
    if cache.exists()
        && let Err(error) = fs::rename(cache, &old)
    {
        cleanup(&staging);
        return Err(failed("move aside", cache, error));
    }
    match fs::rename(&staging, cache) {
        Ok(()) => {
            let _ = fs::remove_dir_all(&old);
            Ok(())
        }
        Err(error) => {
            if old.exists() {
                let _ = fs::rename(&old, cache);
            }
            cleanup(&staging);
            Err(failed("publish", cache, error))
        }
    }
}

fn extract_into(
    archives: &[PathBuf],
    staging: &Path,
    stamp: &str,
    cancel: &AtomicBool,
) -> Result<(), ExtractError> {
    fs::create_dir_all(staging).map_err(|error| failed("create", staging, error))?;
    let mut files = 0usize;
    let mut total = 0u64;
    for archive_path in archives {
        if cancel.load(Ordering::Relaxed) {
            return Err(ExtractError::Cancelled);
        }
        let file = fs::File::open(archive_path)
            .map_err(|error| failed("open APK", archive_path, error))?;
        let mut archive =
            zip::ZipArchive::new(file).map_err(|error| failed("read APK", archive_path, error))?;
        for index in 0..archive.len() {
            if cancel.load(Ordering::Relaxed) {
                return Err(ExtractError::Cancelled);
            }
            let mut entry = archive
                .by_index(index)
                .map_err(|error| failed("read APK entry", archive_path, error))?;
            if !entry.is_file() {
                continue;
            }
            let name = entry.name().to_owned();
            let Some(relative) = PACK_PREFIXES
                .iter()
                .find_map(|prefix| name.strip_prefix(prefix))
                .map(str::to_owned)
            else {
                continue;
            };
            if !is_safe_relative(&relative) || !relative.starts_with("sounds/") {
                continue;
            }
            let is_sound = Path::new(&relative).extension().is_some_and(|ext| {
                ext.eq_ignore_ascii_case("ogg") || ext.eq_ignore_ascii_case("fsb")
            });
            if !is_sound || entry.size() > MAX_FILE_BYTES {
                continue;
            }
            let target = staging.join(&relative);
            if target.exists() {
                continue;
            }
            files += 1;
            if files > MAX_FILES {
                return Err(ExtractError::Failed(anyhow::anyhow!(
                    "vanilla_music pack has too many sound files"
                )));
            }
            total = total.saturating_add(entry.size());
            if total > MAX_BYTES {
                return Err(ExtractError::Failed(anyhow::anyhow!(
                    "vanilla_music pack exceeds its byte bound"
                )));
            }
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|error| failed("create", parent, error))?;
            }
            let mut output =
                fs::File::create(&target).map_err(|error| failed("create", &target, error))?;
            let copied = io::copy(
                &mut (&mut entry).take(MAX_FILE_BYTES.saturating_add(1)),
                &mut output,
            )
            .map_err(|error| failed("extract", &target, error))?;
            if copied > MAX_FILE_BYTES {
                return Err(ExtractError::Failed(anyhow::anyhow!(
                    "vanilla_music sound file exceeds its byte bound"
                )));
            }
        }
    }
    if files == 0 {
        return Err(ExtractError::NoPack);
    }
    fs::write(staging.join(STAMP_FILE), stamp)
        .map_err(|error| failed("write source stamp", staging, error))
}

fn is_safe_relative(relative: &str) -> bool {
    !relative.is_empty()
        && !relative.contains(['\\', ':'])
        && relative
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn write_apk(path: &Path, entries: &[(&str, &[u8])]) {
        let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
        for (name, bytes) in entries {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn extracts_only_vanilla_music_sound_files_and_stamps_the_source() {
        let dir = tempfile::tempdir().unwrap();
        let apk = dir.path().join("base.apk");
        write_apk(
            &apk,
            &[
                (
                    "assets/assets/resource_packs/vanilla_music/sounds/music/game/calm1.ogg",
                    b"calm1",
                ),
                (
                    "assets/assets/resource_packs/vanilla_music/sounds/ambient/nether/basalt.fsb",
                    b"ambient",
                ),
                (
                    "assets/assets/resource_packs/vanilla_music/manifest.json",
                    b"{}",
                ),
                (
                    "assets/assets/resource_packs/vanilla/sounds/other.ogg",
                    b"other",
                ),
                (
                    "assets/assets/resource_packs/vanilla_music/sounds/../escape.ogg",
                    b"escape",
                ),
            ],
        );
        let cache = dir.path().join("cache/vanilla-music");
        let stamp = source_stamp(std::slice::from_ref(&apk)).unwrap();
        extract_archives(
            std::slice::from_ref(&apk),
            &cache,
            &stamp,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(assets::vanilla_music::is_pack_dir(&cache));
        assert_eq!(
            fs::read(cache.join("sounds/music/game/calm1.ogg")).unwrap(),
            b"calm1"
        );
        assert_eq!(
            fs::read(cache.join("sounds/ambient/nether/basalt.fsb")).unwrap(),
            b"ambient"
        );
        assert!(!cache.join("manifest.json").exists());
        assert!(!cache.join("sounds/other.ogg").exists());
        assert!(!cache.with_extension("partial").exists());
        assert!(cache_current(&cache, std::slice::from_ref(&apk)));
    }

    #[test]
    fn merges_split_apks_and_stamps_every_split() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("base.apk");
        let music = dir.path().join("split_music.apk");
        let ambient = dir.path().join("split_ambient.apk");
        write_apk(&base, &[("AndroidManifest.xml", b"manifest")]);
        write_apk(
            &music,
            &[(
                "assets/assets/resource_packs/vanilla_music/sounds/music/game/calm1.ogg",
                b"calm1",
            )],
        );
        write_apk(
            &ambient,
            &[(
                "assets/assets/resource_packs/vanilla_music/sounds/ambient/nether/basalt.fsb",
                b"ambient",
            )],
        );
        let archives = vec![base, music.clone(), ambient];
        let cache = dir.path().join("cache/vanilla-music");
        let stamp = source_stamp(&archives).unwrap();
        extract_archives(&archives, &cache, &stamp, &AtomicBool::new(false)).unwrap();
        assert!(cache.join("sounds/music/game/calm1.ogg").is_file());
        assert!(cache.join("sounds/ambient/nether/basalt.fsb").is_file());
        assert!(cache_current(&cache, &archives));
        write_apk(
            &music,
            &[(
                "assets/assets/resource_packs/vanilla_music/sounds/music/game/calm1.ogg",
                b"changed",
            )],
        );
        assert_ne!(stamp, source_stamp(&archives).unwrap());
    }

    #[test]
    fn an_apk_without_music_reports_no_pack_and_leaves_no_cache() {
        let dir = tempfile::tempdir().unwrap();
        let apk = dir.path().join("base.apk");
        write_apk(
            &apk,
            &[("assets/assets/resource_packs/vanilla/sounds/a.ogg", b"a")],
        );
        let cache = dir.path().join("cache/vanilla-music");
        let stamp = source_stamp(std::slice::from_ref(&apk)).unwrap();
        assert!(matches!(
            extract_archives(
                std::slice::from_ref(&apk),
                &cache,
                &stamp,
                &AtomicBool::new(false)
            ),
            Err(ExtractError::NoPack)
        ));
        assert!(!cache.exists());
        assert!(!cache.with_extension("partial").exists());
    }

    #[test]
    fn recovers_a_retained_cache_after_an_interrupted_publication() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache/vanilla-music");
        let old = cache.with_extension("old");
        fs::create_dir_all(old.join("sounds/music")).unwrap();
        fs::write(old.join("sounds/music/calm1.ogg"), b"calm1").unwrap();
        assert!(!cache.exists());
        recover(&cache);
        assert!(assets::vanilla_music::is_pack_dir(&cache));
        assert!(!old.exists());
    }

    #[test]
    fn failed_extraction_cleans_partial_staging() {
        let dir = tempfile::tempdir().unwrap();
        let good = dir.path().join("good.apk");
        write_apk(
            &good,
            &[(
                "assets/assets/resource_packs/vanilla_music/sounds/music/game/calm1.ogg",
                b"calm1",
            )],
        );
        let bad = dir.path().join("bad.apk");
        fs::write(&bad, b"not a zip").unwrap();
        let archives = vec![good, bad];
        let cache = dir.path().join("cache/vanilla-music");
        let stamp = source_stamp(&archives).unwrap();
        assert!(matches!(
            extract_archives(&archives, &cache, &stamp, &AtomicBool::new(false)),
            Err(ExtractError::Failed(_))
        ));
        assert!(!cache.exists());
        assert!(!cache.with_extension("partial").exists());
    }

    #[test]
    fn retry_marker_expires_transient_failures() {
        let dir = tempfile::tempdir().unwrap();
        let apk = dir.path().join("base.apk");
        write_apk(&apk, &[("AndroidManifest.xml", b"manifest")]);
        let archives = vec![apk];
        let cache = dir.path().join("cache/vanilla-music");
        let stamp = source_stamp(&archives).unwrap();
        write_retry(&cache, &stamp, 1_000);
        assert!(retry_waiting(&cache, &archives, 1_001));
        assert!(!retry_waiting(&cache, &archives, 1_000 + RETRY_DELAY_SECS));
        clear_retry(&cache);
        assert!(!retry_waiting(&cache, &archives, 1_001));
    }

    #[test]
    fn checked_marker_remembers_an_installation_without_music() {
        let dir = tempfile::tempdir().unwrap();
        let apk = dir.path().join("base.apk");
        write_apk(&apk, &[("AndroidManifest.xml", b"manifest")]);
        let archives = vec![apk];
        let cache = dir.path().join("cache/vanilla-music");
        let stamp = source_stamp(&archives).unwrap();
        assert!(!checked_current(&cache, &archives));
        write_checked(&cache, &stamp);
        assert!(checked_current(&cache, &archives));
        assert!(!cache.exists());
        clear_checked(&cache);
        assert!(!checked_current(&cache, &archives));
    }
}

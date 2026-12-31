//! Bounded extraction of `vanilla_music` sound files from an installed Android APK.

use std::{
    fs,
    io::{self, Read},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

#[cfg(target_os = "android")]
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
#[cfg(target_os = "android")]
use launcher::install_layout::InstallLayout;

/// Cache directory below the preparation workspace.
#[cfg(target_os = "android")]
const CACHE_DIR: &str = "vanilla-music";
/// Records the APK identity the cached pack came from.
pub(super) const STAMP_FILE: &str = "source-stamp";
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

/// Whether `cache` is a usable pack matching `apk`'s current identity.
pub(super) fn cache_current(cache: &Path, apk: Option<&Path>) -> bool {
    if !assets::vanilla_music::is_pack_dir(cache) {
        return false;
    }
    match apk.and_then(source_stamp) {
        Some(stamp) => fs::read_to_string(cache.join(STAMP_FILE)).is_ok_and(|saved| saved == stamp),
        // Without readable package metadata, keep an already extracted pack.
        None => true,
    }
}

/// Identity of the installed APK from its path, length and modification time.
pub(super) fn source_stamp(path: &Path) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_nanos());
    Some(format!("{}\n{}\n{modified}", path.display(), meta.len()))
}

/// Extracts only `.ogg` and `.fsb` files below the APK's `vanilla_music/sounds/` tree into
/// `cache`, replacing any earlier copy after the new one is complete.
pub(super) fn extract_archive(
    archive_path: &Path,
    cache: &Path,
    stamp: &str,
    cancel: &AtomicBool,
) -> Result<()> {
    let file = fs::File::open(archive_path)
        .with_context(|| format!("open APK {}", archive_path.display()))?;
    let mut archive = zip::ZipArchive::new(file)
        .with_context(|| format!("read APK {}", archive_path.display()))?;
    let staging = cache.with_extension("partial");
    let _ = fs::remove_dir_all(&staging);
    if let Some(parent) = cache.parent() {
        fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    }
    let result = extract_into(&mut archive, &staging, stamp, cancel);
    if let Err(error) = result {
        let _ = fs::remove_dir_all(&staging);
        return Err(error);
    }
    let old = cache.with_extension("old");
    let _ = fs::remove_dir_all(&old);
    if cache.exists() {
        fs::rename(cache, &old).with_context(|| format!("move {} aside", cache.display()))?;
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
            let _ = fs::remove_dir_all(&staging);
            Err(error).with_context(|| format!("publish {}", cache.display()))
        }
    }
}

fn extract_into(
    archive: &mut zip::ZipArchive<fs::File>,
    staging: &Path,
    stamp: &str,
    cancel: &AtomicBool,
) -> Result<()> {
    fs::create_dir_all(staging).with_context(|| format!("create {}", staging.display()))?;
    let mut files = 0usize;
    let mut total = 0u64;
    for index in 0..archive.len() {
        if cancel.load(Ordering::Relaxed) {
            bail!("cancelled");
        }
        let mut entry = archive
            .by_index(index)
            .with_context(|| format!("read APK entry {index}"))?;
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
        let is_sound = Path::new(&relative)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("ogg") || ext.eq_ignore_ascii_case("fsb"));
        if !is_sound || entry.size() > MAX_FILE_BYTES {
            continue;
        }
        files += 1;
        if files > MAX_FILES {
            bail!("vanilla_music pack has too many sound files");
        }
        total = total.saturating_add(entry.size());
        if total > MAX_BYTES {
            bail!("vanilla_music pack exceeds its byte bound");
        }
        let target = staging.join(&relative);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
        }
        let mut output =
            fs::File::create(&target).with_context(|| format!("create {}", target.display()))?;
        let copied = io::copy(
            &mut (&mut entry).take(MAX_FILE_BYTES.saturating_add(1)),
            &mut output,
        )
        .with_context(|| format!("extract {}", target.display()))?;
        if copied > MAX_FILE_BYTES {
            bail!("vanilla_music sound file exceeds its byte bound");
        }
    }
    if files == 0 {
        bail!("APK contains no vanilla_music sound files");
    }
    fs::write(staging.join(STAMP_FILE), stamp).with_context(|| "write source stamp")?;
    Ok(())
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
        let stamp = source_stamp(&apk).unwrap();
        extract_archive(&apk, &cache, &stamp, &AtomicBool::new(false)).unwrap();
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
        assert!(cache_current(&cache, Some(&apk)));
    }

    #[test]
    fn an_apk_without_music_leaves_no_cache() {
        let dir = tempfile::tempdir().unwrap();
        let apk = dir.path().join("base.apk");
        write_apk(
            &apk,
            &[("assets/assets/resource_packs/vanilla/sounds/a.ogg", b"a")],
        );
        let cache = dir.path().join("cache/vanilla-music");
        let stamp = source_stamp(&apk).unwrap();
        assert!(extract_archive(&apk, &cache, &stamp, &AtomicBool::new(false)).is_err());
        assert!(!cache.exists());
        assert!(!cache.with_extension("partial").exists());
    }
}

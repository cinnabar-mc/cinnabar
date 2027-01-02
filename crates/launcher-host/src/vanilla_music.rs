//! Finds the local installed game's `vanilla_music` resource pack for asset preparation.
//!
//! Desktop launchers keep the pack beside the vanilla pack on disk. Android keeps it inside the
//! installed APK, which is extracted once into the preparation workspace and reused until the
//! installed package changes.

use std::{path::PathBuf, sync::atomic::AtomicBool};

use launcher::install_layout::InstallLayout;

#[cfg(any(target_os = "android", test))]
mod android_extract;

#[cfg(target_os = "android")]
use android_extract::{
    ExtractError, cache_current, cache_dir, checked_current, clear_checked, clear_retry,
    extract_archives, recover, retry_waiting, source_stamp, write_checked, write_retry,
};

/// A pack already usable for a check without extracting or copying anything.
#[must_use]
pub fn locate(layout: &InstallLayout) -> Option<PathBuf> {
    #[cfg(target_os = "android")]
    {
        // Matches `prepare`'s fallback: any valid extracted cache is usable while a refresh
        // is pending or has failed.
        let cache = cache_dir(layout);
        recover(&cache);
        assets::vanilla_music::is_pack_dir(&cache).then_some(cache)
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = layout;
        discover_desktop().map(|source| source.path)
    }
}

/// Makes the local pack available for preparation, extracting an Android APK when needed.
/// Failures are logged and leave the bank without local music.
#[must_use]
pub fn prepare(layout: &InstallLayout, cancel: &AtomicBool) -> Option<PathBuf> {
    #[cfg(target_os = "android")]
    {
        let cache = cache_dir(layout);
        recover(&cache);
        let archives = apk_paths();
        if cache_current(&cache, &archives) {
            return Some(cache);
        }
        let existing = assets::vanilla_music::is_pack_dir(&cache).then(|| cache.clone());
        if archives.is_empty() {
            return existing;
        }
        let Some(stamp) = source_stamp(&archives) else {
            return existing;
        };
        if checked_current(&cache, &archives) || retry_waiting(&cache, &archives, unix_now()) {
            return existing;
        }
        match extract_archives(&archives, &cache, &stamp, cancel) {
            Ok(()) => {
                clear_checked(&cache);
                clear_retry(&cache);
                tracing::info!(
                    cache = %cache.display(),
                    "extracted local vanilla_music pack"
                );
                Some(cache)
            }
            Err(ExtractError::NoPack) => {
                write_checked(&cache, &stamp);
                clear_retry(&cache);
                existing
            }
            Err(ExtractError::Cancelled) => existing,
            Err(ExtractError::Failed(error)) => {
                if !cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    write_retry(&cache, &stamp, unix_now());
                    tracing::warn!(
                        error = %error,
                        "local vanilla_music pack unavailable"
                    );
                }
                existing
            }
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (layout, cancel);
        let source = discover_desktop()?;
        tracing::info!(
            path = %source.path.display(),
            source = %source.label,
            "using local vanilla_music pack"
        );
        Some(source.path)
    }
}

/// Whether Android has an extractable local pack whose cached copy is absent or stale.
#[must_use]
pub fn needs_preparation(layout: &InstallLayout) -> bool {
    #[cfg(target_os = "android")]
    {
        let archives = apk_paths();
        if archives.is_empty() || source_stamp(&archives).is_none() {
            return false;
        }
        let cache = cache_dir(layout);
        recover(&cache);
        !cache_current(&cache, &archives)
            && !checked_current(&cache, &archives)
            && !retry_waiting(&cache, &archives, unix_now())
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = layout;
        false
    }
}

#[cfg(target_os = "android")]
fn apk_paths() -> Vec<PathBuf> {
    crate::ownership::android::package_apk_paths(launcher::ownership::android::PACKAGE)
}

#[cfg(target_os = "android")]
fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

#[cfg(not(target_os = "android"))]
fn discover_desktop() -> Option<assets::vanilla_music::VanillaMusicSource> {
    if let Some(found) = assets::vanilla_music::discover() {
        return Some(found);
    }
    #[cfg(windows)]
    {
        return windows_package_pack();
    }
    #[allow(unreachable_code)]
    None
}

#[cfg(windows)]
fn windows_package_pack() -> Option<assets::vanilla_music::VanillaMusicSource> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::{
        Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS},
        Storage::Packaging::Appx::{GetPackagePathByFullName, GetPackagesByPackageFamily},
    };

    let family: Vec<u16> = crate::ownership::MINECRAFT_PACKAGE_FAMILY
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let (mut count, mut length) = (0u32, 0u32);
    // SAFETY: family is NUL-terminated; null buffers with zero lengths ask for sizes only.
    let status = unsafe {
        GetPackagesByPackageFamily(
            family.as_ptr(),
            &mut count,
            std::ptr::null_mut(),
            &mut length,
            std::ptr::null_mut(),
        )
    };
    if !matches!(status, ERROR_SUCCESS | ERROR_INSUFFICIENT_BUFFER) || count == 0 {
        return None;
    }
    let mut names = vec![std::ptr::null_mut::<u16>(); count as usize];
    let mut buffer = vec![0u16; length as usize];
    let (mut count, mut length) = (count, length);
    // SAFETY: names receives `count` pointers into `buffer`, sized by the first call.
    let status = unsafe {
        GetPackagesByPackageFamily(
            family.as_ptr(),
            &mut count,
            names.as_mut_ptr(),
            &mut length,
            buffer.as_mut_ptr(),
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    for pointer in names.iter().take(count as usize) {
        if pointer.is_null() {
            continue;
        }
        // SAFETY: each returned pointer addresses a NUL-terminated name inside `buffer`.
        let offset = unsafe { (*pointer).offset_from(buffer.as_ptr()) };
        if offset < 0 {
            continue;
        }
        let start = offset as usize;
        if start >= buffer.len() {
            continue;
        }
        let end = buffer[start..]
            .iter()
            .position(|&unit| unit == 0)
            .map_or(buffer.len(), |index| start + index);
        let name = OsString::from_wide(&buffer[start..end])
            .to_string_lossy()
            .into_owned();
        let full: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        let mut path_len = 0u32;
        // SAFETY: full is NUL-terminated; a null path asks for the length.
        let status =
            unsafe { GetPackagePathByFullName(full.as_ptr(), &mut path_len, std::ptr::null_mut()) };
        if !matches!(status, ERROR_SUCCESS | ERROR_INSUFFICIENT_BUFFER) || path_len == 0 {
            continue;
        }
        let mut path_buffer = vec![0u16; path_len as usize];
        // SAFETY: path_buffer holds the requested length.
        let status = unsafe {
            GetPackagePathByFullName(full.as_ptr(), &mut path_len, path_buffer.as_mut_ptr())
        };
        if status != ERROR_SUCCESS {
            continue;
        }
        let end = path_buffer
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(path_buffer.len());
        let root = PathBuf::from(OsString::from_wide(&path_buffer[..end]));
        let pack = root.join("data/resource_packs/vanilla_music");
        if assets::vanilla_music::is_pack_dir(&pack) {
            return Some(assets::vanilla_music::VanillaMusicSource {
                path: pack,
                label: format!("Windows Store package {name}"),
            });
        }
    }
    None
}

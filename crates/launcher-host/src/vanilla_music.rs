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
use android_extract::{cache_current, cache_dir, extract_archive, source_stamp};

/// A pack already usable for a check without extracting or copying anything.
#[must_use]
pub fn locate(layout: &InstallLayout) -> Option<PathBuf> {
    #[cfg(target_os = "android")]
    {
        let cache = cache_dir(layout);
        cache_current(&cache, apk_path().as_deref()).then_some(cache)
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
        let apk = apk_path();
        if cache_current(&cache, apk.as_deref()) {
            return Some(cache);
        }
        let Some(apk) = apk else {
            return assets::vanilla_music::is_pack_dir(&cache).then_some(cache);
        };
        let stamp = source_stamp(&apk).unwrap_or_else(|| format!("{}\n", apk.display()));
        match extract_archive(&apk, &cache, &stamp, cancel) {
            Ok(()) => {
                tracing::info!(
                    apk = %apk.display(),
                    cache = %cache.display(),
                    "extracted local vanilla_music pack"
                );
                Some(cache)
            }
            Err(error) => {
                if !cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    tracing::warn!(
                        apk = %apk.display(),
                        error = %error,
                        "local vanilla_music pack unavailable"
                    );
                }
                assets::vanilla_music::is_pack_dir(&cache).then_some(cache)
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
        let Some(apk) = apk_path() else {
            return false;
        };
        let Some(stamp) = source_stamp(&apk) else {
            return false;
        };
        let cache = cache_dir(layout);
        !assets::vanilla_music::is_pack_dir(&cache)
            || !std::fs::read_to_string(cache.join(android_extract::STAMP_FILE))
                .is_ok_and(|saved| saved == stamp)
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = layout;
        false
    }
}

#[cfg(target_os = "android")]
fn apk_path() -> Option<PathBuf> {
    crate::ownership::android::package_source_dir(launcher::ownership::android::PACKAGE)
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
    let mut names = vec![0u16; count as usize];
    let mut buffer = vec![0u16; length as usize];
    let (mut count, mut length) = (count, length);
    // SAFETY: both buffers hold the sizes the first call requested.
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
    let mut cursor = 0usize;
    for _ in 0..count {
        let start = cursor;
        while cursor < names.len() && names[cursor] != 0 {
            cursor += 1;
        }
        let name = OsString::from_wide(&names[start..cursor])
            .to_string_lossy()
            .into_owned();
        cursor = cursor.saturating_add(1);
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

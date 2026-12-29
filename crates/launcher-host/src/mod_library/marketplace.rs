//! Verified marketplace replacement, registration migration and acknowledged source retirement.

use super::{Backend, Retirement, Selection, files, paths::same_path};
use crate::marketplace::{Downloaded, Guard};
use std::path::Path;

/// Validates native declarations before publication; only non-expanding updates inherit authority.
pub(crate) fn install<B: Backend>(
    mut download: Downloaded,
    registration: &Path,
    request: String,
    now: u64,
    retire_runtime: &mut impl FnMut(&B::Receipt) -> Result<B::Permit, String>,
) -> String {
    let result = (|| {
        let bytes = download.bytes().map_err(|error| error.to_string())?;
        B::validate_source(&bytes)
            .map_err(|error| format!("Unsupported marketplace component: {error}"))?;
        B::validate_marketplace(&bytes, download.manifest())?;
        let guard = download.guard();
        let previous = download.previous().map(Path::to_path_buf);
        let manifest = download.manifest().clone();
        let subset = if let Some(previous) = &previous {
            let old = guard
                .check(previous, &B::read_source(previous)?, now)
                .map_err(|e| e.to_string())?
                .ok_or("Missing signed predecessor.")?;
            B::marketplace_subset(&old, &manifest)?
        } else {
            false
        };
        if subset {
            download.migrate();
        }
        let target = download
            .install(now, |target| {
                if B::registered(registration)
                    .iter()
                    .any(|entry| same_path(entry.component(), target))
                {
                    B::forget(registration, target, format!("{request}-clear"))
                        .map_err(anyhow::Error::msg)?;
                }
                Ok(())
            })
            .map_err(|e| e.to_string())?;
        if let Some(previous) = previous {
            if subset {
                let previous_entry = B::registered(registration)
                    .into_iter()
                    .find(|entry| same_path(entry.component(), &previous));
                if let Some(previous_entry) = previous_entry.as_ref() {
                    migrate::<B>(
                        registration,
                        previous_entry,
                        &target,
                        &manifest,
                        &request,
                        retire_runtime,
                    )?;
                }
                // A selected successor proves transfer completed; never overwrite its later saves.
                let selected = B::registered(registration)
                    .iter()
                    .any(|entry| same_path(entry.component(), &target));
                retire::<B>(
                    &previous,
                    (!selected).then_some(target.as_path()),
                    registration,
                    request,
                    &guard,
                    retire_runtime,
                )?;
                crate::marketplace::finish_migration(&target).map_err(|e| e.to_string())?;
                return Ok(format!("Updated marketplace mod to {}.", manifest.version));
            }
            return Ok(format!(
                "Update {} needs permission review. Enable it in My mods when ready; the previous version stays active.",
                manifest.version
            ));
        }
        Ok::<_, String>(launcher::mods::MARKETPLACE_ADDED.to_owned())
    })();
    result.unwrap_or_else(|error| format!("Marketplace installation held: {error}"))
}

/// Flushes the predecessor behind an admission fence before publishing its enabled successor.
fn migrate<B: Backend>(
    registration: &Path,
    previous: &B::Registered,
    target: &Path,
    manifest: &crate::marketplace::Manifest,
    request: &str,
    retire_runtime: &mut impl FnMut(&B::Receipt) -> Result<B::Permit, String>,
) -> Result<(), String> {
    let receipt = B::pause_marketplace(
        registration,
        previous.component(),
        format!("{request}-migrate"),
    )?;
    let result = (|| {
        let permit = retire_runtime(&receipt)?;
        B::confirm(&receipt, registration)?;
        permit.confirm()?;
        if permit.shared_companion(&B::settings_companion(previous.component()))
            || permit.shared_companion(&B::settings_companion(target))
        {
            return Err("Marketplace settings still have a running writer.".into());
        }
        copy_settings::<B>(previous.component(), target)?;
        B::confirm(&receipt, registration)?;
        permit.confirm()?;
        B::replace_marketplace(
            registration,
            Some(previous),
            target,
            manifest,
            format!("{request}-replace"),
        )
    })();
    if let Err(error) = result {
        B::resume_marketplace(registration, &receipt)
            .map_err(|resume| format!("{error} Could not resume predecessor: {resume}"))?;
        return Err(error);
    }
    Ok(())
}

/// Atomically replaces destination companions while admission is fenced; retries copy again.
fn copy_settings<B: Backend>(previous: &Path, successor: &Path) -> Result<(), String> {
    let companion = B::settings_companion(previous);
    let next = B::settings_companion(successor);
    copy_companion(&companion, &next, mod_api::MAX_SETTINGS_BYTES)?;
    copy_companion(
        &mod_api::storage::companion(previous),
        &mod_api::storage::companion(successor),
        mod_api::storage::MAX_STORAGE_FILE_BYTES,
    )
}

/// A missing source leaves the target alone, since an earlier transfer from this or another
/// predecessor may have left the only copy there. Never follow a companion link.
fn copy_companion(source: &Path, target: &Path, limit: usize) -> Result<(), String> {
    match crate::marketplace::read_companion(source, limit) {
        Ok(bytes) => crate::marketplace::save(target, &bytes).map_err(|e| e.to_string()),
        Err(error)
            if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
        {
            Ok(())
        }
        Err(error) => Err(error.to_string()),
    }
}

/// Waits for final guest writes, preserves settings for a replacement and deletes signed evidence last.
pub(super) fn retire<B: Backend>(
    previous: &Path,
    successor: Option<&Path>,
    registration: &Path,
    request: String,
    guard: &Guard,
    retire_runtime: &mut impl FnMut(&B::Receipt) -> Result<B::Permit, String>,
) -> Result<(), String> {
    let transfer = successor.filter(|successor| {
        !B::registered(registration)
            .iter()
            .any(|entry| same_path(entry.component(), successor))
    });
    let receipt = if let Some(successor) = transfer {
        // Retirement matches applied registrations by request ID. A pause cannot acknowledge removal.
        let pause = B::pause_marketplace(registration, previous, format!("{request}-pause"))?;
        let prepare_removal = (|| {
            let permit = retire_runtime(&pause)?;
            B::confirm(&pause, registration)?;
            permit.confirm()?;
            if permit.shared_companion(&B::settings_companion(previous))
                || permit.shared_companion(&B::settings_companion(successor))
            {
                return Err("Marketplace settings still have a running writer.".into());
            }
            copy_settings::<B>(previous, successor)?;
            B::confirm(&pause, registration)?;
            permit.confirm()?;
            B::forget(registration, previous, request)
        })();
        match prepare_removal {
            Ok(receipt) => receipt,
            Err(error) => {
                B::resume_marketplace(registration, &pause)
                    .map_err(|resume| format!("{error} Could not resume predecessor: {resume}"))?;
                return Err(error);
            }
        }
    } else {
        B::forget(registration, previous, request)?
    };
    let permit = retire_runtime(&receipt)?;
    B::confirm(&receipt, registration)?;
    permit.confirm()?;
    // A locked file keeps the source and its companions, so recovery can retry every file.
    files::remove::<B>(previous, registration, &receipt, &permit)?;
    crate::marketplace::retire_receipt(previous, guard).map_err(|e| e.to_string())
}

/// Validates a managed successor before retiring older versions and selecting it for consent.
pub(super) fn enable<B: Backend>(
    target: &Path,
    registration: &Path,
    request: String,
    guard: &Guard,
    now: u64,
    retire_runtime: &mut impl FnMut(&B::Receipt) -> Result<B::Permit, String>,
) -> Result<String, String> {
    if crate::marketplace::managed(target) {
        let bytes = B::read_source(target)?;
        let manifest = guard
            .check(target, &bytes, now)
            .map_err(|e| e.to_string())?
            .ok_or("Missing signed release.")?;
        B::validate_source(&bytes)?;
        B::validate_marketplace(&bytes, &manifest)?;
        for (index, previous) in guard
            .predecessors(target, now)
            .into_iter()
            .filter(|path| path.exists())
            .enumerate()
        {
            retire::<B>(
                &previous,
                Some(target),
                registration,
                format!("{request}-{index:x}"),
                guard,
                retire_runtime,
            )?;
        }
    }
    B::apply(
        launcher::mods::Action::Enable(0),
        registration,
        Some(target),
        request,
    )?;
    Ok(String::new())
}

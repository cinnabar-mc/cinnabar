//! Fetches the pack when carriers or kept textures need it, then publishes prepared assets.

use std::{
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

use anyhow::{Context, Result, bail};
use assets::carriers::{
    self, COMPILED_DIR,
    preparation::{Event, Selection},
};
use diagnostics::session_log::{Family, Retention, SessionLog, SharedLog};

use super::{
    download, next,
    runner::{self, Compiler},
    status::{Phase, Status},
};
use launcher::install_layout::InstallLayout;

pub(super) const UNPACK_LABEL: &str = "Unpacking the Minecraft sample resource pack";

#[cfg(all(test, unix))]
mod cache_tests;

fn compiler<'a>(
    layout: &InstallLayout,
    log: Option<SharedLog>,
    cancel: &'a AtomicBool,
    music_pack: Option<PathBuf>,
) -> Result<Compiler<'a>> {
    let kit = layout.prep_kit();
    if !kit.is_dir() {
        bail!(
            "installer preparation kit is missing at {}; reinstall Cinnabar",
            kit.display()
        );
    }
    Ok(Compiler {
        kit,
        workspace: layout.prepare_workspace(),
        music_pack,
        log,
        cancel,
        #[cfg(unix)]
        own_group: !launcher_host::lifecycle::update::launched_by_updater(),
        background: false,
    })
}

/// The published carriers the kit's pins make stale.
pub(super) fn selection(layout: &InstallLayout) -> Result<Selection> {
    let prepared = layout.prepared_assets_dir();
    runner::recover(&prepared);
    check(layout, &prepared)
}

/// The carriers in `dir` the installed kit's pins make stale.
pub(super) fn check(layout: &InstallLayout, dir: &Path) -> Result<Selection> {
    let music_pack = launcher_host::vanilla_music::locate(layout);
    compiler(layout, None, &AtomicBool::new(false), music_pack)?.check(dir)
}

/// Runs after consent and ends with a `Done` or `Failed` report.
pub(super) fn prepare(
    layout: &InstallLayout,
    cancel: &AtomicBool,
    report: &mut dyn FnMut(Status),
) -> Result<()> {
    let result = prepare_assets(layout, cancel, report);
    match &result {
        Ok(()) => report(Status::ready()),
        Err(error) => report(Status::failed("Failed", &format!("{error:#}"))),
    }
    result
}

/// Prepares and publishes carriers without reporting overall setup completion.
pub(super) fn prepare_assets(
    layout: &InstallLayout,
    cancel: &AtomicBool,
    report: &mut dyn FnMut(Status),
) -> Result<()> {
    // First, because a full disk could not even open the log.
    download::reclaim(&layout.prep_kit(), &layout.prepare_workspace());
    let mut session_log = None;
    let result = open_log(layout).and_then(|log| {
        session_log = Some(log.clone());
        run(layout, cancel, report, log)
    });
    if let Err(error) = &result
        && let Some(log) = &mut session_log
    {
        let _ = writeln!(log, "first-run preparation failed: {error:#}");
    }
    result
}

/// The setup log and its retained earlier sessions.
fn log_family(layout: &InstallLayout) -> Family {
    Family::new(layout.log_dir(), "first-run", "log")
}

/// The current setup log, shared by asset and local-world preparation.
pub(super) fn log_path(layout: &InstallLayout) -> PathBuf {
    log_family(layout).current()
}

/// Starts this run's `first-run.log`, archiving earlier runs under the client log's retention.
fn open_log(layout: &InstallLayout) -> Result<SharedLog> {
    let family = log_family(layout);
    let path = family.current();
    let log = SessionLog::open(family, Retention::DEFAULT, Vec::new())
        .with_context(|| format!("open {}", path.display()))?;
    Ok(SharedLog::new(log))
}

fn run(
    layout: &InstallLayout,
    cancel: &AtomicBool,
    report: &mut dyn FnMut(Status),
    log: SharedLog,
) -> Result<()> {
    let prepared = layout.prepared_assets_dir();
    runner::recover(&prepared);
    let music_pack = launcher_host::vanilla_music::prepare(layout, cancel);
    let compiler = compiler(layout, Some(log), cancel, music_pack)?;
    let (kit, workspace) = (&compiler.kit, &compiler.workspace);
    let staged = workspace.join(COMPILED_DIR);
    if staged.exists() {
        fs::remove_dir_all(&staged)?;
    }
    // A background build for this release resumes; otherwise current carriers carry over.
    if !next::take(layout, &staged)? {
        fs::create_dir_all(&staged)?;
        runner::seed(&prepared, &staged)?;
    }
    let selection = compiler.check(&staged)?;
    let (unpacked, stamp) = download::pinned_pack(kit, workspace)?;
    // Server-pack entities may name vanilla textures, so an install keeps them beside its carriers.
    let kept = layout.vanilla_pack_dir();
    let copy_textures = !textures_match(&kept, &stamp);
    let needs_pack = selection.needs_pack || copy_textures;
    let unpack = usize::from(needs_pack && !download::pack_cached(kit, workspace)?);
    let fetch_font = selection.needs_java_font && super::consent_recorded(layout);
    let mut total = unpack + selection.stale.len() + usize::from(fetch_font);
    if unpack != 0 {
        download::fetch_archive(kit, workspace, cancel, |received, total| {
            report(Status::downloading(received, total));
        })?;
        report(Status::new(Phase::Running, 1, total, UNPACK_LABEL));
        download::unpack(kit, workspace, cancel).context(UNPACK_LABEL)?;
    }
    if fetch_font {
        report(Status::new(
            Phase::Running,
            unpack + 1,
            total,
            "Downloading the Minecraft Java Edition font",
        ));
    }
    let mut finished = usize::from(fetch_font);
    let mut running: Vec<(String, String)> = Vec::new();
    compiler.prepare(&staged, fetch_font, |event| {
        match event {
            Event::Start { name, label } => running.push((name.clone(), label.clone())),
            Event::Done { name, .. } | Event::Failed { name, .. } => {
                running.retain(|(running, _)| running != name);
                finished += 1;
            }
            Event::Plan { stale } => {
                // A successful retry can add Sans to the original stale set.
                total = unpack + stale.len() + usize::from(fetch_font);
                return;
            }
            Event::Note { .. } => return,
        }
        // The longest-running carrier names the step.
        if let Some((_, label)) = running.first() {
            let step = (unpack + finished + 1).min(total);
            report(Status::new(Phase::Running, step, total, label));
        }
    })?;
    if !carriers::required_present(&staged) {
        bail!(
            "preparation finished but required carriers are missing under {}",
            staged.display()
        );
    }
    runner::publish_if_active(&staged, &prepared, cancel)?;
    if copy_textures {
        keep_vanilla_textures(&unpacked, &kept, &stamp)?;
    }
    // Retain extracted resource versions across compiler updates and version switches.
    download::prune(kit, workspace);
    Ok(())
}

/// Directory under the kept vanilla pack that holds its texture images.
const TEXTURES_DIR: &str = "textures";

/// True when this install already kept the current pin's vanilla texture images.
pub(super) fn vanilla_textures_kept(layout: &InstallLayout) -> bool {
    download::pinned_pack(&layout.prep_kit(), &layout.prepare_workspace())
        .is_ok_and(|(_, stamp)| textures_match(&layout.vanilla_pack_dir(), &stamp))
}

/// Only a published texture directory stamped for this archive can be reused.
fn textures_match(kept: &Path, stamp: &str) -> bool {
    kept.join(TEXTURES_DIR).is_dir() && download::is_stamped(kept, stamp)
}

/// Copies the unpacked pack's `.png` and `.tga` textures to `kept`, replacing what it held unless
/// that already came from the archive `stamp` names.
fn keep_vanilla_textures(unpacked: &Path, kept: &Path, stamp: &str) -> Result<()> {
    if textures_match(kept, stamp) {
        return Ok(());
    }
    let source = unpacked.join(TEXTURES_DIR);
    let staged = kept.with_extension("partial");
    if let Err(error) = fs::remove_dir_all(&staged)
        && error.kind() != ErrorKind::NotFound
    {
        return Err(error).with_context(|| format!("remove {}", staged.display()));
    }
    copy_images(&source, &staged.join(TEXTURES_DIR))
        .with_context(|| format!("keep vanilla textures from {}", source.display()))?;
    fs::write(staged.join(download::PACK_STAMP), stamp)?;
    runner::publish(&staged, kept)
}

/// Copies every `.png` and `.tga` file below `from` to the same relative path below `to`.
fn copy_images(from: &Path, to: &Path) -> Result<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let path = entry.path();
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_images(&path, &target)?;
        } else if path
            .extension()
            .is_some_and(|extension| extension == "png" || extension == "tga")
        {
            fs::create_dir_all(to)?;
            fs::copy(&path, &target)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod kept_texture_tests {
    use super::*;
    use crate::test_support::Dir;

    #[test]
    fn keeps_only_texture_images_and_replaces_an_earlier_copy() {
        let dir = Dir::new("keep-vanilla-textures");
        let unpacked = dir.path().join("unpacked");
        let blocks = unpacked.join(TEXTURES_DIR).join("blocks");
        fs::create_dir_all(&blocks).unwrap();
        fs::write(blocks.join("wool_colored_white.png"), b"png").unwrap();
        fs::write(blocks.join("basalt_side_mers.tga"), b"tga").unwrap();
        fs::write(blocks.join("wool_colored_white.texture_set.json"), b"{}").unwrap();
        let kept = dir.path().join("kept/resource_pack");
        fs::create_dir_all(kept.join(TEXTURES_DIR)).unwrap();
        fs::write(kept.join(TEXTURES_DIR).join("stale.png"), b"old").unwrap();

        keep_vanilla_textures(&unpacked, &kept, "first").unwrap();

        let kept_blocks = kept.join(TEXTURES_DIR).join("blocks");
        assert_eq!(
            fs::read(kept_blocks.join("wool_colored_white.png")).unwrap(),
            b"png"
        );
        assert!(kept_blocks.join("basalt_side_mers.tga").is_file());
        assert!(
            !kept_blocks
                .join("wool_colored_white.texture_set.json")
                .exists()
        );
        assert!(!kept.join(TEXTURES_DIR).join("stale.png").exists());
        assert!(!kept.with_extension("partial").exists());
    }

    /// Most updates keep the pinned pack, so they must not copy thousands of unchanged images.
    #[test]
    fn copies_again_only_for_another_archive_or_missing_textures() {
        let dir = Dir::new("keep-vanilla-textures-once");
        let unpacked = dir.path().join("unpacked");
        fs::create_dir_all(unpacked.join(TEXTURES_DIR)).unwrap();
        fs::write(unpacked.join(TEXTURES_DIR).join("dirt.png"), b"new").unwrap();
        let kept = dir.path().join("kept/resource_pack");
        let image = kept.join(TEXTURES_DIR).join("dirt.png");
        fs::create_dir_all(kept.join(TEXTURES_DIR)).unwrap();
        fs::write(&image, b"from an install without a stamp").unwrap();

        keep_vanilla_textures(&unpacked, &kept, "first").unwrap();
        assert_eq!(fs::read(&image).unwrap(), b"new");

        fs::write(&image, b"kept").unwrap();
        keep_vanilla_textures(&unpacked, &kept, "first").unwrap();
        assert_eq!(fs::read(&image).unwrap(), b"kept");

        let partial = kept.with_extension("partial").join(TEXTURES_DIR);
        fs::create_dir_all(&partial).unwrap();
        fs::write(partial.join("abandoned.png"), b"old").unwrap();
        keep_vanilla_textures(&unpacked, &kept, "second").unwrap();
        assert_eq!(fs::read(&image).unwrap(), b"new");
        assert!(!kept.join(TEXTURES_DIR).join("abandoned.png").exists());

        fs::remove_dir_all(kept.join(TEXTURES_DIR)).unwrap();
        keep_vanilla_textures(&unpacked, &kept, "second").unwrap();
        assert_eq!(fs::read(&image).unwrap(), b"new");
    }
}

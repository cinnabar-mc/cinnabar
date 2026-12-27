//! `.mcworld` export: packages a saved world's folder into a standard Bedrock zip archive.

use std::{
    fs::{self, File},
    io::{self, Read},
    path::Path,
};

use bridge::Backend;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

use super::{
    level_dat::{self, LevelData},
    packs::is_pack_path,
    store::{LEVEL_DIR, META_FILE, Store, THUMBNAIL_FILE},
    world::{WorldError, failed},
};

const LEVEL_DAT: &str = "level.dat";
const LEVEL_NAME_FILE: &str = "levelname.txt";
const LOCK_FILE: &str = "LOCK";
/// How much of a file is copied between checks for a cancel.
const COPY_BYTES: u64 = 1 << 20;

/// Exports the saved world `id`, with its current name and settings, as a `.mcworld` archive.
/// `destination` is replaced whole on success and otherwise left as it was.
pub(super) fn export(
    store: &Store,
    id: &str,
    destination: &Path,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<(), WorldError> {
    let (world, _, options_unapplied) = store.snapshot(id)?;
    if world.backend == Backend::Unastar {
        return Err(WorldError::Rejected(
            "Rust BDS worlds cannot be exported as .mcworld files".into(),
        ));
    }
    let world_dir = store.dir(id)?;
    let level_dir = world_dir.join(LEVEL_DIR);
    let level = match level_dat::read(&level_dir.join(LEVEL_DAT)) {
        Ok(LevelData::Read(bytes)) => Some(
            level_dat::exported(&world, &bytes, options_unapplied)
                .ok_or_else(|| failed("invalid world level data"))?,
        ),
        // Never parsed or rewritten, so it is copied as the server saved it.
        Ok(LevelData::Oversized) => None,
        Ok(LevelData::Missing) => return Err(WorldError::NoWorldData),
        Err(error) => return Err(failed(format!("read world settings: {error}"))),
    };

    let unwritable = |error: io::Error| failed(format!("save world export: {error}"));
    let folder = destination
        .parent()
        .filter(|folder| !folder.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(folder).map_err(unwritable)?;
    // An archive written there would be copied into itself.
    let source = fs::canonicalize(&world_dir).map_err(unwritable)?;
    if fs::canonicalize(folder)
        .map_err(unwritable)?
        .starts_with(source)
    {
        return Err(WorldError::Rejected(
            "a world cannot be exported into its own folder".to_owned(),
        ));
    }

    let mut builder = tempfile::Builder::new();
    builder.prefix(".export-").suffix(".tmp");
    // The export gets a new file's usual permissions, not a temporary file's private ones.
    #[cfg(unix)]
    builder.permissions(<fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o666));
    // Removed when dropped, so a failed or cancelled export leaves nothing behind.
    let partial = builder.tempfile_in(folder).map_err(unwritable)?;

    {
        let mut archive = Archive {
            zip: ZipWriter::new(partial.as_file()),
            cancelled,
        };
        if let Some(level) = &level {
            archive.add(LEVEL_DAT, level.as_slice())?;
        }
        archive.add(LEVEL_NAME_FILE, world.name.as_bytes())?;
        archive.add_tree(&level_dir, "", &|path| {
            let written = path == Path::new(LEVEL_NAME_FILE)
                || (level.is_some() && path == Path::new(LEVEL_DAT));
            !written && is_world_file(path)
        })?;
        let thumbnail = world_dir.join(THUMBNAIL_FILE);
        if !level_dir.join(THUMBNAIL_FILE).is_file() && thumbnail.is_file() {
            archive.add_file(THUMBNAIL_FILE, &thumbnail)?;
        }
        if world.backend == Backend::LegacyDragonfly {
            let resources = world_dir.join("resources");
            if resources.is_dir() {
                archive.add_tree(&resources, "resource_packs/", &|_| true)?;
            }
        }
        archive
            .zip
            .finish()
            .map_err(|error| failed(format!("finish world export: {error}")))?;
    }
    // Synced before the last check, so a cancel during a slow sync still saves nothing.
    partial.as_file().sync_all().map_err(unwritable)?;
    if cancelled() {
        return Err(WorldError::Cancelled);
    }
    partial
        .persist(destination)
        .map_err(|error| unwritable(error.error))?;
    Ok(())
}

/// Whether `path`, relative to a world folder, is the world's own rather than a lock or leftover.
/// The world's packs export whole; any file name is valid in them.
fn is_world_file(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    is_pack_path(path)
        || !(name == LOCK_FILE
            || name == META_FILE
            || name.starts_with('.')
            || name.ends_with(".tmp")
            || name.ends_with(".bak"))
}

/// The archive being written. Any file it cannot copy whole fails the export.
struct Archive<'a> {
    zip: ZipWriter<&'a File>,
    cancelled: &'a (dyn Fn() -> bool + Sync),
}

impl Archive<'_> {
    /// Adds every file under `root` whose relative path `keep` accepts, named beneath `prefix`.
    fn add_tree(
        &mut self,
        root: &Path,
        prefix: &str,
        keep: &dyn Fn(&Path) -> bool,
    ) -> Result<(), WorldError> {
        let mut folders = vec![root.to_path_buf()];
        while let Some(folder) = folders.pop() {
            let unreadable =
                |error: io::Error| failed(format!("read {}: {error}", folder.display()));
            for entry in fs::read_dir(&folder).map_err(unreadable)? {
                let entry = entry.map_err(unreadable)?;
                let kind = entry.file_type().map_err(unreadable)?;
                let path = entry.path();
                if kind.is_dir() {
                    folders.push(path);
                    continue;
                }
                let relative = path
                    .strip_prefix(root)
                    .map_err(|error| failed(format!("name {}: {error}", path.display())))?;
                if !keep(relative) {
                    continue;
                }
                if !kind.is_file() {
                    return Err(WorldError::Rejected(
                        "the world folder contains a link or special file".to_owned(),
                    ));
                }
                let name = relative
                    .components()
                    .map(|part| part.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/");
                self.add_file(&format!("{prefix}{name}"), &path)?;
            }
        }
        Ok(())
    }

    /// Adds the file at `path` as `name`.
    fn add_file(&mut self, name: &str, path: &Path) -> Result<(), WorldError> {
        let file = File::open(path)
            .map_err(|error| failed(format!("read {}: {error}", path.display())))?;
        self.add(name, file)
    }

    /// Adds everything `source` reads as `name`, stopping once cancelled.
    fn add(&mut self, name: &str, mut source: impl Read) -> Result<(), WorldError> {
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        self.zip
            .start_file(name, options)
            .map_err(|error| failed(format!("export {name}: {error}")))?;
        loop {
            if (self.cancelled)() {
                return Err(WorldError::Cancelled);
            }
            let copied = io::copy(&mut source.by_ref().take(COPY_BYTES), &mut self.zip)
                .map_err(|error| failed(format!("export {name}: {error}")))?;
            if copied == 0 {
                return Ok(());
            }
        }
    }
}

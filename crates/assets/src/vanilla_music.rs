//! Local `vanilla_music` resource-pack discovery and bounded sound-file listing.
//!
//! Mojang's sample pack omits music and nether ambience; installed Bedrock clients ship them in
//! a separate `vanilla_music` resource pack beside the vanilla pack. This module finds that pack
//! in common local installations and lists its encoded sound files. It reads no credentials or
//! account data.

use std::{
    collections::HashSet,
    env, fs,
    path::{Path, PathBuf},
};

use crate::{MAX_FSB_INPUT_BYTES, vanilla_source};

/// Environment variable naming an explicit local `vanilla_music` pack or a root containing one.
pub const ENV_OVERRIDE: &str = "CINNABAR_VANILLA_MUSIC_PACK";
/// Directory name of the installed music pack.
pub const PACK_DIR_NAME: &str = "vanilla_music";
/// Most sound files a discovered pack may contain.
const MAX_SOUND_FILES: usize = 4096;
/// Most directory levels walked below a pack root.
const MAX_WALK_DEPTH: usize = 16;
/// Longest extensionless sound path the bank accepts.
const MAX_SOUND_PATH_BYTES: usize = 256;

/// Platform whose installation roots are searched.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Platform {
    Windows,
    Linux,
    MacOs,
    #[default]
    Other,
}

impl Platform {
    fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(target_os = "linux") {
            Self::Linux
        } else {
            Self::Other
        }
    }
}

/// A discovered local `vanilla_music` pack.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VanillaMusicSource {
    pub path: PathBuf,
    /// Human-readable installation description for logs.
    pub label: String,
}

/// One encoded sound file inside a pack.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SoundFile {
    /// Extensionless pack-relative path, e.g. `sounds/music/game/calm1`.
    pub stem: String,
    pub path: PathBuf,
}

#[derive(Debug, thiserror::Error)]
pub enum VanillaMusicError {
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("vanilla_music pack is outside its bounds: {0}")]
    Invalid(&'static str),
}

/// Inputs of a discovery search, injectable for tests.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SearchEnvironment {
    pub override_path: Option<PathBuf>,
    pub home: Option<PathBuf>,
    pub xdg_data_home: Option<PathBuf>,
    pub program_files: Option<PathBuf>,
    pub platform: Platform,
}

impl SearchEnvironment {
    fn current() -> Self {
        let home =
            env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
        let xdg_data_home = env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute());
        let program_files = env::var_os(if cfg!(windows) {
            "ProgramW6432"
        } else {
            "ProgramFiles"
        })
        .or_else(|| env::var_os("ProgramFiles"))
        .map(PathBuf::from);
        Self {
            override_path: env::var_os(ENV_OVERRIDE).map(PathBuf::from),
            home,
            xdg_data_home,
            program_files,
            platform: Platform::current(),
        }
    }
}

/// Finds a local installed `vanilla_music` pack, preferring the version matching the pinned
/// sample pack, then the newest installed version.
#[must_use]
pub fn discover() -> Option<VanillaMusicSource> {
    discover_with(&SearchEnvironment::current())
}

/// Testable discovery over an explicit environment.
#[must_use]
pub fn discover_with(environment: &SearchEnvironment) -> Option<VanillaMusicSource> {
    if let Some(explicit) = &environment.override_path {
        if let Some(path) = normalize_pack(explicit) {
            let path = fs::canonicalize(&path).unwrap_or(path);
            return Some(VanillaMusicSource {
                path,
                label: format!("{ENV_OVERRIDE} ({})", explicit.display()),
            });
        }
        tracing::warn!(
            path = %explicit.display(),
            "CINNABAR_VANILLA_MUSIC_PACK is not a vanilla_music resource pack"
        );
    }
    let mut candidates = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |version: Option<Vec<u32>>, path: PathBuf, label: String| {
        if seen.insert(path.clone()) {
            candidates.push(Candidate {
                version,
                path,
                label,
            });
        }
    };
    if let Some(home) = &environment.home {
        add_playcover(&mut push, home);
    }
    let mut data_dirs = Vec::new();
    if let Some(xdg) = &environment.xdg_data_home {
        data_dirs.push(xdg.clone());
    }
    if let Some(home) = &environment.home {
        data_dirs.push(home.join(".local/share"));
    }
    for data in data_dirs {
        add_bedrock_on_linux(&mut push, &data);
        add_mcpelauncher(&mut push, &data.join("mcpelauncher/versions"));
    }
    if let Some(home) = &environment.home {
        add_mcpelauncher(
            &mut push,
            &home.join(".var/app/io.mrarm.mcpelauncher/data/mcpelauncher/versions"),
        );
        add_mcpelauncher(
            &mut push,
            &home.join("Library/Application Support/mcpelauncher/versions"),
        );
    }
    if environment.platform == Platform::Windows
        && let Some(program_files) = &environment.program_files
    {
        add_windows_store(&mut push, program_files);
    }
    let pin = version_key(vanilla_source().tag.trim_start_matches('v'));
    let mut best: Option<&Candidate> = None;
    for candidate in &candidates {
        if best
            .is_none_or(|current| rank(candidate, pin.as_deref()) > rank(current, pin.as_deref()))
        {
            best = Some(candidate);
        }
    }
    best.map(|candidate| VanillaMusicSource {
        path: candidate.path.clone(),
        label: candidate.label.clone(),
    })
}

struct Candidate {
    version: Option<Vec<u32>>,
    path: PathBuf,
    label: String,
}

fn rank(candidate: &Candidate, pin: Option<&[u32]>) -> (u8, Vec<u32>) {
    let exact = candidate
        .version
        .as_deref()
        .is_some_and(|version| pin == Some(version));
    (
        u8::from(exact),
        candidate.version.clone().unwrap_or_default(),
    )
}

/// Whether `path` is a `vanilla_music` resource pack with a sound tree.
#[must_use]
pub fn is_pack_dir(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_dir())
        && path.join("sounds").is_dir()
        && (path.join("sounds/music").is_dir() || path.join("sounds/ambient").is_dir())
}

/// Whether `path` is a pack whose sound files can be opened for reading.
#[must_use]
pub fn is_readable_pack(path: &Path) -> bool {
    sound_files(path).is_ok_and(|files| {
        !files.is_empty() && files.iter().all(|file| fs::File::open(&file.path).is_ok())
    })
}

/// Accepts a pack directory, a `sounds` directory, or a root containing `resource_packs`.
fn normalize_pack(path: &Path) -> Option<PathBuf> {
    if is_pack_dir(path) {
        return Some(path.to_path_buf());
    }
    if path.file_name().is_some_and(|name| name == "sounds")
        && let Some(parent) = path.parent().filter(|parent| is_pack_dir(parent))
    {
        return Some(parent.to_path_buf());
    }
    let nested = path.join("resource_packs").join(PACK_DIR_NAME);
    is_pack_dir(&nested).then_some(nested)
}

fn child_dirs(root: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if fs::metadata(&path).is_ok_and(|meta| meta.is_dir()) {
            dirs.push((entry.file_name().to_string_lossy().into_owned(), path));
        }
    }
    dirs.sort_by(|left, right| left.0.cmp(&right.0));
    dirs
}

fn version_key(name: &str) -> Option<Vec<u32>> {
    let parts: Vec<u32> = name
        .split('.')
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    (!parts.is_empty()).then_some(parts)
}

fn push_pack(
    push: &mut impl FnMut(Option<Vec<u32>>, PathBuf, String),
    version: Option<Vec<u32>>,
    path: PathBuf,
    label: String,
) {
    if is_pack_dir(&path) {
        push(version, path, label);
    }
}

const VERSION_LAYOUTS: &[&str] = &[
    "data/resource_packs/vanilla_music",
    "assets/assets/resource_packs/vanilla_music",
    "assets/resource_packs/vanilla_music",
    "resource_packs/vanilla_music",
];

fn add_versioned_root(
    push: &mut impl FnMut(Option<Vec<u32>>, PathBuf, String),
    root: &Path,
    label: &str,
) {
    for (name, directory) in child_dirs(root) {
        let Some(version) = version_key(&name) else {
            continue;
        };
        for layout in VERSION_LAYOUTS {
            let pack = directory.join(layout);
            if is_pack_dir(&pack) {
                push_pack(push, Some(version.clone()), pack, format!("{label} {name}"));
                break;
            }
        }
    }
}

fn add_bedrock_on_linux(push: &mut impl FnMut(Option<Vec<u32>>, PathBuf, String), data: &Path) {
    let games = data.join("bedrock-on-linux/games");
    for (edition, directory) in child_dirs(&games) {
        add_versioned_root(push, &directory, &format!("BedrockOnLinux {edition}"));
    }
}

fn add_mcpelauncher(push: &mut impl FnMut(Option<Vec<u32>>, PathBuf, String), versions: &Path) {
    add_versioned_root(push, versions, "mcpelauncher");
}

fn add_playcover(push: &mut impl FnMut(Option<Vec<u32>>, PathBuf, String), home: &Path) {
    let pack = home.join(
        "Library/Containers/io.playcover.PlayCover/Applications/com.mojang.minecraftpe.app/data/resource_packs/vanilla_music",
    );
    push_pack(push, None, pack, "PlayCover".to_owned());
}

fn add_windows_store(
    push: &mut impl FnMut(Option<Vec<u32>>, PathBuf, String),
    program_files: &Path,
) {
    let apps = program_files.join("WindowsApps");
    for (name, directory) in child_dirs(&apps) {
        if !name.starts_with("Microsoft.MinecraftUWP_") {
            continue;
        }
        let version = name.split('_').nth(1).and_then(version_key);
        let pack = directory.join("data/resource_packs/vanilla_music");
        push_pack(push, version, pack, format!("Windows Store {name}"));
    }
}

/// Lists the encoded sound files below `pack/sounds`, sorted by extensionless pack path.
pub fn sound_files(pack: &Path) -> Result<Vec<SoundFile>, VanillaMusicError> {
    let sounds = pack.join("sounds");
    if !sounds.is_dir() {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    collect(pack, &sounds, 0, &mut files)?;
    files.sort_by(|left, right| left.stem.cmp(&right.stem));
    Ok(files)
}

fn io_error(path: &Path) -> impl FnOnce(std::io::Error) -> VanillaMusicError + '_ {
    move |source| VanillaMusicError::Io {
        path: path.to_path_buf(),
        source,
    }
}

fn collect(
    root: &Path,
    directory: &Path,
    depth: usize,
    files: &mut Vec<SoundFile>,
) -> Result<(), VanillaMusicError> {
    if depth > MAX_WALK_DEPTH {
        return Err(VanillaMusicError::Invalid("sounds tree is too deep"));
    }
    let mut children = fs::read_dir(directory)
        .map_err(io_error(directory))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(io_error(directory))?;
    children.sort_by_key(|child| child.file_name());
    for child in children {
        let path = child.path();
        let meta = fs::symlink_metadata(&path).map_err(io_error(&path))?;
        if meta.is_dir() {
            collect(root, &path, depth + 1, files)?;
            continue;
        }
        let is_sound = meta.is_file()
            && meta.len() <= MAX_FSB_INPUT_BYTES as u64
            && path.extension().is_some_and(|ext| {
                ext.eq_ignore_ascii_case("fsb") || ext.eq_ignore_ascii_case("ogg")
            });
        if !is_sound {
            continue;
        }
        let Some(stem) = path.strip_prefix(root).ok().and_then(|relative| {
            relative
                .with_extension("")
                .to_str()
                .map(|text| text.replace('\\', "/"))
        }) else {
            continue;
        };
        if stem.len() > MAX_SOUND_PATH_BYTES {
            return Err(VanillaMusicError::Invalid("sound path exceeds its bound"));
        }
        files.push(SoundFile { stem, path });
        if files.len() > MAX_SOUND_FILES {
            return Err(VanillaMusicError::Invalid("too many sound files"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_pack(root: &Path, files: &[&str]) {
        for relative in files {
            let path = root.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"OggSdata").unwrap();
        }
    }

    #[test]
    fn override_pack_is_used_first() {
        let dir = tempfile::tempdir().unwrap();
        let pack = dir.path().join("custom");
        write_pack(&pack, &["sounds/music/game/calm1.ogg"]);
        let environment = SearchEnvironment {
            override_path: Some(pack.clone()),
            ..SearchEnvironment::default()
        };
        let found = discover_with(&environment).unwrap();
        assert_eq!(found.path, fs::canonicalize(&pack).unwrap());
        assert!(found.label.contains(ENV_OVERRIDE));
    }

    #[test]
    fn finds_bedrock_on_linux_and_prefers_the_pinned_version() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let old =
            data.join("bedrock-on-linux/games/release/1.26.65.1/data/resource_packs/vanilla_music");
        write_pack(&old, &["sounds/music/game/old.ogg"]);
        let pin = vanilla_source().tag.trim_start_matches('v');
        let pinned = data.join(format!(
            "bedrock-on-linux/games/release/{pin}/data/resource_packs/vanilla_music"
        ));
        write_pack(&pinned, &["sounds/music/game/calm1.ogg"]);
        let environment = SearchEnvironment {
            xdg_data_home: Some(data),
            platform: Platform::Linux,
            ..SearchEnvironment::default()
        };
        let found = discover_with(&environment).unwrap();
        assert_eq!(found.path, pinned);
        assert!(found.label.contains("BedrockOnLinux release"));
    }

    #[test]
    fn finds_flatpak_mcpelauncher_versions() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let pack = home.join(
            ".var/app/io.mrarm.mcpelauncher/data/mcpelauncher/versions/1.26.70.3/assets/assets/resource_packs/vanilla_music",
        );
        write_pack(&pack, &["sounds/music/menu/menu1.ogg"]);
        let environment = SearchEnvironment {
            home: Some(home),
            platform: Platform::Linux,
            ..SearchEnvironment::default()
        };
        let found = discover_with(&environment).unwrap();
        assert_eq!(found.path, pack);
        assert!(found.label.contains("mcpelauncher 1.26.70.3"));
    }

    #[test]
    fn lists_only_bounded_sound_files_sorted_by_stem() {
        let dir = tempfile::tempdir().unwrap();
        let pack = dir.path().join("vanilla_music");
        write_pack(
            &pack,
            &[
                "sounds/music/game/calm1.ogg",
                "sounds/ambient/nether/basalt_deltas/ambience.fsb",
                "sounds/music/note.txt",
                "manifest.json",
            ],
        );
        let files = sound_files(&pack).unwrap();
        let stems: Vec<_> = files.iter().map(|file| file.stem.as_str()).collect();
        assert_eq!(
            stems,
            [
                "sounds/ambient/nether/basalt_deltas/ambience",
                "sounds/music/game/calm1"
            ]
        );
    }
}

//! Import buttons open the platform file picker on their worker thread.
#[cfg(not(any(windows, target_os = "android", target_os = "macos")))]
use launcher::graphics_backend::Platform;
use std::path::{Path, PathBuf};
mod picked;
pub use picked::PickedFile;
#[cfg(any(not(any(windows, target_os = "android", target_os = "macos")), test))]
use std::process::Command;

/// What one import dialog asks for.
pub struct Filter {
    pub title: &'static str,
    pub name: &'static str,
    /// Never empty; a file saved without any of them gets the first.
    pub extensions: &'static [&'static str],
    /// Appended to errors when no picker opens.
    pub unavailable_hint: &'static str,
    /// The largest file the importer reads, or `None` without a size limit. Android copies picked
    /// documents into app storage and refuses one that grows past this instead of filling storage.
    pub max_bytes: Option<u64>,
}

/// Returns one selected filename, cancellation, or a visible picker error.
pub fn pick(filter: &Filter) -> Result<Option<PickedFile>, String> {
    choose(filter, false, None).map(|paths| paths.into_iter().next())
}

/// Returns all selected files, an empty list on cancellation, or a visible picker error.
pub fn pick_files(filter: &Filter) -> Result<Vec<PickedFile>, String> {
    choose(filter, true, None)
}

/// Returns the whole selection or rejects it if any file is unsupported or the count exceeds `max_files`.
pub fn pick_group(filter: &Filter, max_files: usize) -> Result<Vec<PickedFile>, String> {
    choose(filter, true, Some(max_files))
}

/// Returns where to save a file first named `default_name`, or `None` on cancellation. The path
/// always has one of the filter's extensions.
pub fn pick_save(filter: &Filter, default_name: &str) -> Result<Option<PathBuf>, String> {
    save_dialog(filter, default_name)?
        .map(|path| with_extension(filter, path))
        .transpose()
}

/// Adds the filter's first extension to a path that has none of them. The dialog asked about
/// replacing only the name it returned, so a file already under the longer name is an error.
fn with_extension(filter: &Filter, path: PathBuf) -> Result<PathBuf, String> {
    if accepts(filter, &path) {
        return Ok(path);
    }
    let mut path = path.into_os_string();
    path.push(".");
    path.push(filter.extensions[0]);
    let path = PathBuf::from(path);
    if path.exists() {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        return Err(format!(
            "{name} already exists. Choose it in the dialog to replace it."
        ));
    }
    Ok(path)
}

/// Shows the platform's Save dialog and returns the path exactly as chosen.
fn save_dialog(filter: &Filter, default_name: &str) -> Result<Option<PathBuf>, String> {
    #[cfg(windows)]
    {
        super::windows::pick_save_file(filter.title, default_name, &windows_filter(filter)).map_err(
            |code| {
                format!(
                    "File picker failed (error {code:#x}). {}",
                    filter.unavailable_hint
                )
            },
        )
    }
    // The document picker only opens files.
    #[cfg(target_os = "android")]
    {
        let _ = (filter, default_name);
        Err("Saving files is not available on Android.".to_owned())
    }
    #[cfg(target_os = "macos")]
    {
        Ok(super::macos::pick_save(filter.title, default_name))
    }
    #[cfg(not(any(windows, target_os = "android", target_os = "macos")))]
    {
        run_tools(Platform::current(), filter, || {
            save_tool_commands(filter, default_name)
        })
        .map(|output| output_path(&output))
    }
}

/// Shares filters and fallback tools while preserving each caller's selection mode.
#[cfg_attr(target_os = "android", allow(clippy::needless_return))]
fn choose(
    filter: &Filter,
    multiple: bool,
    group_limit: Option<usize>,
) -> Result<Vec<PickedFile>, String> {
    #[cfg(any(windows, target_os = "linux"))]
    let from_dialog = |paths: Vec<PathBuf>| {
        let files = paths.into_iter().map(PickedFile::from).collect();
        if group_limit.is_some() {
            selected(filter, files, group_limit)
        } else {
            Ok(files)
        }
    };
    #[cfg(windows)]
    {
        let result = if multiple {
            super::windows::pick_files(filter.title, &windows_filter(filter))
        } else {
            super::windows::pick_file(filter.title, &windows_filter(filter))
                .map(|path| path.into_iter().collect())
        };
        result
            .map_err(|code| {
                format!(
                    "File picker failed (error {code:#x}). {}",
                    filter.unavailable_hint
                )
            })
            .and_then(from_dialog)
    }
    #[cfg(target_os = "linux")]
    {
        let result = if multiple {
            super::dbus::pick_files(filter.title, filter.name, &patterns(filter))
        } else {
            super::dbus::pick_file(filter.title, filter.name, &patterns(filter))
                .map(|path| path.into_iter().collect())
        };
        match result {
            Ok(paths) => return from_dialog(paths),
            Err(error) => {
                tracing::debug!("portal file chooser unavailable ({error}); trying dialog tools")
            }
        }
    }
    // Android has no picker tools; the Storage Access Framework copies picks into app storage.
    #[cfg(target_os = "android")]
    return super::android::pick_documents(
        if multiple { group_limit } else { Some(1) },
        filter.max_bytes,
    )
    .map_err(|error| format!("{error}."))?
    .ok_or_else(|| unavailable("no document picker is available", filter))
    .and_then(|paths| {
        selected(
            filter,
            paths.into_iter().map(PickedFile::copied).collect(),
            group_limit,
        )
    });
    #[cfg(target_os = "macos")]
    let paths = super::macos::pick_files(filter.title, multiple);
    #[cfg(not(any(windows, target_os = "android", target_os = "macos")))]
    let paths = output_paths(&run_tools(Platform::current(), filter, || {
        tool_commands(filter, multiple)
    })?);
    #[cfg(not(any(windows, target_os = "android")))]
    selected(filter, paths, group_limit)
        .map(|paths| paths.into_iter().map(PickedFile::from).collect())
}

/// Whether `path` has one of the filter's extensions, in any case.
fn accepts(filter: &Filter, path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            filter
                .extensions
                .iter()
                .any(|accepted| extension.eq_ignore_ascii_case(accepted))
        })
}

/// A bounded selection is one import. Dropping a companion would change its meaning.
fn selected<T: AsRef<Path>>(
    filter: &Filter,
    mut paths: Vec<T>,
    group_limit: Option<usize>,
) -> Result<Vec<T>, String> {
    let picked = paths.len();
    if let Some(limit) = group_limit
        && picked > limit
    {
        return Err(format!("Choose at most {limit} files."));
    }
    paths.retain(|path| accepts(filter, path.as_ref()));
    if paths.len() != picked && (paths.is_empty() || group_limit.is_some()) {
        let kinds = filter
            .extensions
            .iter()
            .map(|extension| format!(".{extension}"))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!("Choose a {kinds} file."));
    }
    Ok(paths)
}

/// Derives the Windows and Linux filters from the selected import extensions.
#[cfg(any(not(any(target_os = "android", target_os = "macos")), test))]
fn patterns(filter: &Filter) -> Vec<String> {
    filter
        .extensions
        .iter()
        .map(|extension| format!("*.{extension}"))
        .collect()
}

/// The Open dialog's filter: `name\0pattern;pattern\0\0`.
#[cfg(any(windows, test))]
fn windows_filter(filter: &Filter) -> String {
    format!("{}\0{}\0\0", filter.name, patterns(filter).join(";"))
}

/// Only request desktop tools on platforms that can launch them. The first tool to launch
/// supplies the selection, with empty output on cancellation.
#[cfg(not(any(windows, target_os = "android", target_os = "macos")))]
fn run_tools(
    platform: Platform,
    filter: &Filter,
    commands: impl FnOnce() -> Vec<Command>,
) -> Result<Vec<u8>, String> {
    if !launcher::menu::settings_storage::has_file_picker(platform) {
        return Err("The file picker is unavailable on iOS.".to_owned());
    }
    let mut launch_error = None;
    for mut command in commands() {
        match command.output() {
            Ok(output) if output.status.success() => return Ok(output.stdout),
            Ok(_) => return Ok(Vec::new()),
            Err(error) => launch_error = Some(error),
        }
    }
    let reason = launch_error.map_or_else(|| "no picker".to_owned(), |error| error.to_string());
    Err(unavailable(&reason, filter))
}

/// The visible error when no picker could open, followed by the caller's alternative.
#[cfg(not(any(windows, target_os = "macos")))]
fn unavailable(reason: &str, filter: &Filter) -> String {
    let hint = if cfg!(target_os = "android") {
        "Enable a document picker and try importing again."
    } else {
        filter.unavailable_hint
    };
    format!("File picker unavailable: {reason}. {}", hint)
}

/// Reads one selected path per line, preserving spaces and ignoring empty output lines.
#[cfg(any(not(any(windows, target_os = "android", target_os = "macos")), test))]
fn output_paths(output: &[u8]) -> Vec<PathBuf> {
    String::from_utf8_lossy(output)
        .lines()
        .filter(|line| !line.is_empty())
        .map(PathBuf::from)
        .collect()
}

/// Reads a Save tool's one path. The tool adds only the final newline; any other is in the path.
/// Unix keeps the path's exact bytes, which need not be UTF-8.
#[cfg(any(not(any(windows, target_os = "android", target_os = "macos")), test))]
fn output_path(output: &[u8]) -> Option<PathBuf> {
    let path = output.strip_suffix(b"\n").unwrap_or(output);
    if path.is_empty() {
        return None;
    }
    #[cfg(unix)]
    let path = <std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(path.to_vec());
    #[cfg(not(unix))]
    let path = String::from_utf8_lossy(path).into_owned();
    Some(PathBuf::from(path))
}

/// Save dialog tools in fallback order.
#[cfg(any(not(any(windows, target_os = "android", target_os = "macos")), test))]
fn save_tool_commands(filter: &Filter, default_name: &str) -> Vec<Command> {
    let (title, name) = (filter.title, filter.name);
    let patterns = patterns(filter).join(" ");
    let mut zenity = Command::new("zenity");
    zenity.args([
        "--file-selection".to_owned(),
        "--save".to_owned(),
        "--confirm-overwrite".to_owned(),
        format!("--title={title}"),
        format!("--filename={default_name}"),
        format!("--file-filter={name} | {patterns}"),
    ]);
    let mut kdialog = Command::new("kdialog");
    kdialog.args([
        "--title".to_owned(),
        title.to_owned(),
        "--getsavefilename".to_owned(),
        default_name.to_owned(),
        format!("{patterns}|{name}"),
    ]);
    vec![zenity, kdialog]
}

/// Picker tools in fallback order; Linux reaches these only when the portal is unavailable.
#[cfg(any(not(any(windows, target_os = "android", target_os = "macos")), test))]
fn tool_commands(filter: &Filter, multiple: bool) -> Vec<Command> {
    let (title, name) = (filter.title, filter.name);
    let patterns = patterns(filter).join(" ");
    let mut zenity = Command::new("zenity");
    zenity.args([
        "--file-selection".to_owned(),
        format!("--title={title}"),
        format!("--file-filter={name} | {patterns}"),
    ]);
    let mut kdialog = Command::new("kdialog");
    kdialog.args([
        "--title".to_owned(),
        title.to_owned(),
        "--getopenfilename".to_owned(),
        ".".to_owned(),
        format!("{patterns}|{name}"),
    ]);
    if multiple {
        zenity.args(["--multiple", "--separator=\n"]);
        kdialog.args(["--multiple", "--separate-output"]);
    }
    vec![zenity, kdialog]
}

#[cfg(test)]
mod tests {
    use super::*;
    use resource_pack::PACK_IMPORT_EXTENSIONS;

    const PACKS: Filter = Filter {
        title: "Import resource pack",
        name: "Resource packs",
        extensions: &PACK_IMPORT_EXTENSIONS,
        unavailable_hint: "Drop a pack onto the window to import it.",
        max_bytes: Some(resource_pack::MAX_ARCHIVE_BYTES as u64),
    };

    /// Returns a tool's arguments as strings for inspecting its dialog configuration.
    fn args(command: &Command) -> Vec<&str> {
        command
            .get_args()
            .map(|arg| arg.to_str().unwrap())
            .collect()
    }

    #[test]
    fn save_tool_commands_include_default_name_and_filters() {
        let commands = save_tool_commands(&PACKS, "test.mcpack");
        assert!(args(&commands[0]).contains(&"--save"));
        for command in &commands {
            let arguments = args(command);
            assert!(arguments.iter().any(|arg| arg.ends_with("test.mcpack")));
            assert!(arguments.iter().any(|arg| arg.contains("*.mcpack")));
        }
    }

    #[test]
    fn selections_keep_only_accepted_extensions() {
        let picked = vec![
            PathBuf::from("/packs/Faithful.MCPACK"),
            PathBuf::from("/packs/notes.txt"),
            PathBuf::from("/packs/bundle.zip"),
        ];
        assert_eq!(
            selected(&PACKS, picked, None).unwrap(),
            [
                PathBuf::from("/packs/Faithful.MCPACK"),
                PathBuf::from("/packs/bundle.zip")
            ]
        );
        assert!(
            selected(&PACKS, Vec::<PathBuf>::new(), None)
                .unwrap()
                .is_empty(),
            "cancelling is not an error"
        );
        let error = selected(&PACKS, vec![PathBuf::from("/mods/mod.wasm")], None).unwrap_err();
        assert!(error.contains(".mcpack"), "{error}");
    }

    #[test]
    fn a_group_cannot_lose_an_unsupported_companion_or_exceed_its_limit() {
        let skins = Filter {
            extensions: &["png", "json"],
            ..PACKS
        };
        let limit = Some(launcher::skin_import::picked::MAX_PICKED_FILES);
        let pair = vec![PathBuf::from("robot.png"), PathBuf::from("robot.geo.JSON")];
        assert_eq!(selected(&skins, pair.clone(), limit).unwrap(), pair);
        let mut extra = pair;
        extra.push(PathBuf::from("other.png"));
        assert!(selected(&skins, extra, limit).is_err());
        let mixed = vec![PathBuf::from("robot.png"), PathBuf::from("robot.txt")];
        assert!(selected(&skins, mixed, limit).is_err());
        assert!(
            selected(&skins, Vec::<PathBuf>::new(), limit)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn rejecting_an_android_copy_removes_it_before_returning_the_error() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("selection/0/wrong.wasm");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"copied document").unwrap();
        assert!(selected(&PACKS, vec![PickedFile::copied(path.clone())], None).is_err());
        assert!(!path.exists());
        assert!(!root.path().join("selection").exists());
    }

    #[test]
    fn zip_requests_keep_only_zip_names() {
        let zip = Filter {
            extensions: &["ZIP"],
            ..PACKS
        };
        assert_eq!(
            selected(
                &zip,
                vec![PathBuf::from("Dusk.ZIP"), PathBuf::from("notes.txt")],
                None
            )
            .unwrap(),
            [PathBuf::from("Dusk.ZIP")]
        );
        assert!(selected(&zip, vec![PathBuf::from("notes.txt")], None).is_err());
    }

    #[test]
    fn linux_fallbacks_try_zenity_then_kdialog_with_the_pack_filter() {
        let commands = tool_commands(&PACKS, true);
        let programs = commands
            .iter()
            .map(|command| command.get_program().to_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(programs, ["zenity", "kdialog"]);
        for command in &commands {
            let arguments = args(command);
            let filter = arguments
                .iter()
                .find(|argument| argument.contains("*."))
                .unwrap();
            for extension in PACK_IMPORT_EXTENSIONS {
                assert!(filter.contains(&format!("*.{extension}")), "{filter}");
            }
        }
    }

    #[test]
    fn fallback_selection_mode_preserves_single_and_multiple_imports() {
        for multiple in [false, true] {
            for command in tool_commands(&PACKS, multiple) {
                assert_eq!(args(&command).contains(&"--multiple"), multiple);
            }
        }
    }

    #[test]
    fn windows_filter_lists_every_pack_pattern_and_ends_with_double_nul() {
        let filter = windows_filter(&PACKS);
        assert!(filter.ends_with("\0\0"));
        let mut parts = filter.trim_end_matches('\0').split('\0');
        assert_eq!(parts.next(), Some(PACKS.name));
        let patterns = parts.next().unwrap().split(';').collect::<Vec<_>>();
        assert_eq!(patterns.len(), PACK_IMPORT_EXTENSIONS.len());
        assert_eq!(parts.next(), None);
    }

    #[test]
    fn tool_output_returns_each_path_without_splitting_spaces_or_pipes() {
        assert_eq!(
            output_paths(b"/packs/First Pack.mcpack\n/packs/Second|Pack.mcaddon\n\n"),
            [
                PathBuf::from("/packs/First Pack.mcpack"),
                PathBuf::from("/packs/Second|Pack.mcaddon"),
            ]
        );
        assert_eq!(
            output_paths(b"/packs/a.mcpack\n"),
            [PathBuf::from("/packs/a.mcpack")]
        );
        assert!(output_paths(b"\n").is_empty());
        assert!(output_paths(b"").is_empty());
    }

    /// Cutting a folder name at its newline would save over an unrelated file.
    #[test]
    fn a_save_tools_output_is_one_whole_path() {
        assert_eq!(
            output_path(b"/exports/a\nb/Home World.mcworld\n"),
            Some(PathBuf::from("/exports/a\nb/Home World.mcworld"))
        );
        assert_eq!(output_path(b"\n"), None);
        assert_eq!(output_path(b""), None);
    }

    /// Replacing a legacy-encoded byte would save to a path the user never chose.
    #[cfg(unix)]
    #[test]
    fn a_save_tools_path_keeps_bytes_that_are_not_utf8() {
        use std::os::unix::ffi::OsStrExt;

        let world = Filter {
            extensions: &["mcworld"],
            ..PACKS
        };
        let cases: [(&[u8], &[u8]); 2] = [
            (
                b"/exports/Caf\xe9/Home\xff.mcworld\n",
                b"/exports/Caf\xe9/Home\xff.mcworld",
            ),
            (b"/exports/Caf\xe9/Home\n", b"/exports/Caf\xe9/Home.mcworld"),
        ];
        for (output, saved) in cases {
            let path = with_extension(&world, output_path(output).unwrap()).unwrap();
            assert_eq!(path.as_os_str().as_bytes(), saved);
        }
    }

    /// A completed name was never confirmed in the dialog, so it must not replace a file.
    #[test]
    fn a_saved_name_gets_a_missing_extension_without_replacing_a_file() {
        let folder = tempfile::tempdir().unwrap();
        let world = Filter {
            extensions: &["mcworld"],
            ..PACKS
        };
        for (typed, saved) in [
            ("Home", "Home.mcworld"),
            ("v1.2", "v1.2.mcworld"),
            ("Home.zip", "Home.zip.mcworld"),
            ("Home.MCWORLD", "Home.MCWORLD"),
        ] {
            assert_eq!(
                with_extension(&world, folder.path().join(typed)),
                Ok(folder.path().join(saved))
            );
        }
        std::fs::write(folder.path().join("Old.mcworld"), b"backup").unwrap();
        let error = with_extension(&world, folder.path().join("Old")).unwrap_err();
        assert!(error.starts_with("Old.mcworld already exists"), "{error}");
        assert_eq!(
            with_extension(&world, folder.path().join("Old.mcworld")),
            Ok(folder.path().join("Old.mcworld")),
            "the dialog confirmed this name"
        );
    }

    #[cfg(not(any(windows, target_os = "android", target_os = "macos")))]
    #[test]
    fn ios_rejects_the_picker_before_requesting_desktop_tools_or_drop_hints() {
        let mut requested = false;
        let error = run_tools(Platform::Ios, &PACKS, || {
            requested = true;
            vec![Command::new("cinnabar-no-such-picker")]
        })
        .unwrap_err();
        assert!(!requested, "{error}");
        assert!(
            error.contains("iOS") && !error.contains(PACKS.unavailable_hint),
            "{error}"
        );
    }

    #[cfg(all(
        unix,
        not(any(target_os = "android", target_os = "macos", target_os = "ios"))
    ))]
    #[test]
    fn a_missing_tool_falls_through_and_a_cancelled_one_stops() {
        let shell = |script: &str| {
            let mut command = Command::new("sh");
            command.args(["-c", script]);
            command
        };
        let missing = || Command::new("cinnabar-no-such-picker");
        assert_eq!(
            run_tools(Platform::Linux, &PACKS, || vec![
                missing(),
                shell("printf '/packs/a.mcpack\\n/packs/b.mcpack\\n'")
            ]),
            Ok(b"/packs/a.mcpack\n/packs/b.mcpack\n".to_vec())
        );
        assert_eq!(
            run_tools(Platform::Linux, &PACKS, || vec![
                shell("exit 1"),
                shell("echo /packs/b.mcpack")
            ]),
            Ok(Vec::new())
        );
        let error = run_tools(Platform::Linux, &PACKS, || vec![missing()]).unwrap_err();
        assert!(error.contains(PACKS.unavailable_hint), "{error}");
    }
}

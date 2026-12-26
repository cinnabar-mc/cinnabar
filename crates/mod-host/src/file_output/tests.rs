use super::*;
use std::fs;

fn path(text: &str) -> OutputPath {
    OutputPath::parse(text).unwrap_or_else(|| panic!("{text} is a valid path"))
}

/// One instance's requests to a lane.
struct Lane {
    home: PathBuf,
    backlog: SharedBacklog,
    files: FileLane,
}

impl Lane {
    fn submit(&self, job: FileJob) {
        self.files
            .submit(Some(self.home.clone()), Arc::clone(&self.backlog), job);
    }

    /// Another instance's requests to the same lane.
    fn next_instance(&self) -> (Self, SharedBacklog) {
        let (mut next, backlog) = lane(&self.home);
        next.files = self.files.clone();
        (next, backlog)
    }
}

fn lane(home: &Path) -> (Lane, SharedBacklog) {
    let backlog = SharedBacklog::default();
    let lane = Lane {
        home: home.to_owned(),
        backlog: Arc::clone(&backlog),
        files: FileLane::default(),
    };
    (lane, backlog)
}

/// Waits until the lane has finished and stopped counting every job.
fn drained(backlog: &SharedBacklog) {
    test_time::eventually("the lane to drain", || {
        *lock_backlog(backlog) == Backlog::default()
    });
}

/// Opens `folder` and waits for the outcome.
fn open(lane: &Lane, folder: &str) -> Arc<Folder> {
    let folder = Arc::new(Folder::new(path(folder)));
    lane.submit(FileJob::Open(Arc::clone(&folder)));
    settle(&folder);
    folder
}

fn settle(folder: &Folder) {
    test_time::eventually("the file lane to settle", || {
        let status = folder.status();
        status.pending_bytes == 0 && !matches!(status.state, FolderState::Opening)
    });
}

fn write(lane: &Lane, folder: &Arc<Folder>, file: &str, mode: WriteMode, data: &str) {
    lane.submit(FileJob::Write {
        folder: Arc::clone(folder),
        file: path(file),
        mode,
        data: data.into(),
    });
    settle(folder);
}

fn failed(folder: &Folder) -> bool {
    matches!(folder.status().state, FolderState::Failed(_))
}

#[test]
fn paths_are_visible_portable_names_below_their_root() {
    for valid in ["world", "worlds/Hive 2", "db/000005.log", "MANIFEST-000001"] {
        assert!(OutputPath::parse(valid).is_some(), "{valid}");
    }
    let long = "a".repeat(mod_api::files::MAX_PATH_BYTES + 1);
    for invalid in [
        "",
        "/etc",
        "a//b",
        "a/",
        "..",
        "a/../b",
        ".",
        "./a",
        ".ssh/keys",
        "a/.hidden",
        "~",
        "a\\b",
        "c:",
        "c:/x",
        "a\nb",
        "a*",
        "trailing.",
        "trailing ",
        " leading",
        "NUL",
        "con.txt",
        "a/Com1",
        "lpt9.log",
        "COM¹.txt",
        "lpt³",
        "Documents/POWERS~1/Modules",
        "Documents/PowerShell",
        "documents/windowspowershell/Modules",
        "OneDrive/Documents/POWERSHELL",
        &long,
    ] {
        assert!(OutputPath::parse(invalid).is_none(), "{invalid:?}");
    }
    for valid in ["com", "com10", "console", "nul1"] {
        assert!(OutputPath::parse(valid).is_some(), "{valid}");
    }
}

/// A fresh account may not have these folders yet, so a mod would create and fill them.
#[test]
fn folders_the_system_starts_programs_from_are_refused() {
    for refused in [
        "Library",
        "library/LaunchAgents",
        "LIBRARY/LaunchAgents/world",
        "AppData",
        "appdata/Roaming/Microsoft/Windows/Start Menu/Programs/Startup",
        "bin",
        "Bin/tools",
        "Documents/PowerShell",
        ".config/autostart",
        ".local/share/systemd/user",
    ] {
        assert!(OutputPath::parse_folder(refused).is_none(), "{refused}");
    }
    for allowed in ["worlds/library", "worlds/bin", "Libraries", "PowerShell 7"] {
        assert!(OutputPath::parse_folder(allowed).is_some(), "{allowed}");
    }
}

#[test]
fn create_keeps_existing_files_and_append_extends_them() {
    let home = tempfile::tempdir().unwrap();
    let (lane, backlog) = lane(home.path());
    let folder = open(&lane, "worlds/new");
    assert!(matches!(folder.status().state, FolderState::Ready));
    for (file, mode, data) in [
        ("log", WriteMode::Append, "a"),
        ("log", WriteMode::Append, "b"),
        ("db/once", WriteMode::Create, "first"),
        ("db/once", WriteMode::Create, "second"),
    ] {
        write(&lane, &folder, file, mode, data);
    }
    let root = home.path().join("worlds/new");
    let read = |name: &str| fs::read_to_string(root.join(name)).unwrap();
    assert_eq!([read("log"), read("db/once")], ["ab", "first"]);
    assert!(matches!(folder.status().state, FolderState::Ready));
    assert_eq!(folder.status().written_bytes, 7);
    drained(&backlog);
    let mut names: Vec<_> = fs::read_dir(&root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, [MARKER, "db", "log"]);
}

#[test]
fn only_folders_a_mod_created_can_be_reopened() {
    let home = tempfile::tempdir().unwrap();
    fs::create_dir(home.path().join("Documents")).unwrap();
    let (first, _) = lane(home.path());
    assert!(failed(&open(&first, "Documents")));
    assert_eq!(
        fs::read_dir(home.path().join("Documents")).unwrap().count(),
        0
    );
    let folder = open(&first, "Documents/world");
    write(&first, &folder, "log", WriteMode::Append, "a");
    drop(first);

    let (second, _) = lane(home.path());
    let folder = open(&second, "Documents/world");
    write(&second, &folder, "log", WriteMode::Append, "b");
    let log = home.path().join("Documents/world/log");
    assert_eq!(fs::read_to_string(log).unwrap(), "ab");
}

/// A failure drops later writes, and reopening the folder recovers it.
#[test]
fn a_failed_folder_writes_nothing_until_it_is_reopened() {
    let home = tempfile::tempdir().unwrap();
    let (lane, backlog) = lane(home.path());
    let folder = open(&lane, "world");
    let root = home.path().join("world");
    fs::create_dir(root.join("blocked")).unwrap();
    write(&lane, &folder, "blocked", WriteMode::Append, "data");
    assert!(failed(&folder));
    write(&lane, &folder, "log", WriteMode::Append, "dropped");
    assert!(!root.join("log").exists());
    drained(&backlog);

    lane.submit(FileJob::Open(Arc::clone(&folder)));
    settle(&folder);
    write(&lane, &folder, "log", WriteMode::Append, "kept");
    assert_eq!(fs::read_to_string(root.join("log")).unwrap(), "kept");
}

/// Reopening a folder never drops the writes queued before it.
#[test]
fn a_reopen_keeps_its_place_behind_earlier_writes() {
    let home = tempfile::tempdir().unwrap();
    let (lane, backlog) = lane(home.path());
    let folder = open(&lane, "world");
    for _ in 0..32 {
        lane.submit(FileJob::Write {
            folder: Arc::clone(&folder),
            file: path("log"),
            mode: WriteMode::Append,
            data: b"x".to_vec(),
        });
        lane.submit(FileJob::Open(Arc::clone(&folder)));
    }
    drained(&backlog);
    let log = home.path().join("world/log");
    assert_eq!(fs::read(log).unwrap().len(), 32);
    assert_eq!(folder.status().written_bytes, 32);
}

/// The marker is checked before every write, so removing it revokes access, and a deleted
/// folder stays deleted until it is opened again.
#[test]
fn removing_the_marker_or_the_folder_stops_writes() {
    let home = tempfile::tempdir().unwrap();
    let (lane, _) = lane(home.path());
    let folder = open(&lane, "world");
    fs::remove_file(home.path().join("world").join(MARKER)).unwrap();
    write(&lane, &folder, "log", WriteMode::Append, "dropped");
    assert!(failed(&folder));
    assert!(!home.path().join("world/log").exists());

    let folder = open(&lane, "deleted");
    fs::remove_dir_all(home.path().join("deleted")).unwrap();
    write(&lane, &folder, "log", WriteMode::Append, "dropped");
    assert!(failed(&folder));
    assert!(!home.path().join("deleted").exists());
}

#[cfg(unix)]
#[test]
fn links_are_never_written_through() {
    use std::os::unix::fs::symlink;
    let home = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let target = outside.path().join("target");
    fs::write(&target, "unchanged").unwrap();
    symlink(outside.path(), home.path().join("linked")).unwrap();
    let (lane, _) = lane(home.path());
    assert!(failed(&open(&lane, "linked")));
    assert!(failed(&open(&lane, "linked/world")));

    let folder = open(&lane, "world");
    let root = home.path().join("world");
    symlink(&target, root.join("soft")).unwrap();
    write(&lane, &folder, "soft", WriteMode::Create, "leaked");
    assert_eq!(folder.status().written_bytes, 0);
    write(&lane, &folder, "soft", WriteMode::Append, "leaked");
    assert!(failed(&folder));

    let folder = open(&lane, "world");
    fs::hard_link(&target, root.join("hard")).unwrap();
    write(&lane, &folder, "hard", WriteMode::Append, "leaked");
    assert!(failed(&folder));

    let folder = open(&lane, "world");
    symlink(outside.path(), root.join("db")).unwrap();
    write(&lane, &folder, "db/new", WriteMode::Append, "leaked");
    assert!(failed(&folder));
    assert_eq!(fs::read_to_string(target).unwrap(), "unchanged");
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 1);
}

/// A directory swapped for a link after it was opened still receives the write itself.
#[cfg(unix)]
#[test]
fn an_open_directory_is_never_resolved_again() {
    let home = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let (directory, created) = OutputDirectory::open(home.path())
        .unwrap()
        .enter_all(Path::new("world"), true)
        .unwrap();
    assert!(created);
    fs::rename(home.path().join("world"), home.path().join("moved")).unwrap();
    std::os::unix::fs::symlink(outside.path(), home.path().join("world")).unwrap();
    let mut file = directory.append("log".as_ref()).unwrap();
    file.write_all(b"data").unwrap();
    assert_eq!(fs::read(home.path().join("moved/log")).unwrap(), b"data");
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
}

/// A replaced instance's writes all land before those of the instance that replaces it.
#[test]
fn writes_keep_their_order_across_instances() {
    let home = tempfile::tempdir().unwrap();
    let (first, _) = lane(home.path());
    let folder = open(&first, "world");
    let append = |lane: &Lane, folder: &Arc<Folder>, data: &[u8]| {
        lane.submit(FileJob::Write {
            folder: Arc::clone(folder),
            file: path("log"),
            mode: WriteMode::Append,
            data: data.to_vec(),
        });
    };
    for _ in 0..64 {
        append(&first, &folder, b"1");
    }
    let (second, backlog) = first.next_instance();
    drop((first, folder));

    let folder = Arc::new(Folder::new(path("world")));
    second.submit(FileJob::Open(Arc::clone(&folder)));
    for _ in 0..64 {
        append(&second, &folder, b"2");
    }
    drained(&backlog);
    let log = fs::read(home.path().join("world/log")).unwrap();
    assert_eq!(log, [[b'1'; 64], [b'2'; 64]].concat());
}

/// Dropping every handle still runs the queued jobs, then ends the thread.
#[test]
fn a_dropped_lane_finishes_its_queued_jobs() {
    let home = tempfile::tempdir().unwrap();
    let (lane, backlog) = lane(home.path());
    let folder = open(&lane, "world");
    for _ in 0..64 {
        lane.submit(FileJob::Write {
            folder: Arc::clone(&folder),
            file: path("log"),
            mode: WriteMode::Append,
            data: b"x".to_vec(),
        });
    }
    drop(lane);
    drained(&backlog);
    assert_eq!(folder.status().written_bytes, 64);
}

#[test]
fn requests_without_a_home_folder_fail_and_stop_counting() {
    let backlog = SharedBacklog::default();
    let folder = Arc::new(Folder::new(path("world")));
    let job = FileJob::Open(Arc::clone(&folder));
    FileLane::default().submit(None, Arc::clone(&backlog), job);
    drained(&backlog);
    assert!(failed(&folder));
}

/// Nothing is created or written once it would leave less than the floor on the disk.
#[test]
fn a_nearly_full_disk_refuses_folders_and_writes() {
    let home = tempfile::tempdir().unwrap();
    let folder = Arc::new(Folder::new(path("world")));
    let open = FileJob::Open(Arc::clone(&folder));
    let root = home.path().join("world");
    assert!(execute(home.path(), &open, u64::MAX, &mut 0).is_err());
    assert!(!root.exists());
    execute(home.path(), &open, 0, &mut 0).unwrap();
    for mode in [WriteMode::Create, WriteMode::Append] {
        let write = FileJob::Write {
            folder: Arc::clone(&folder),
            file: path("db/log"),
            mode,
            data: b"data".to_vec(),
        };
        assert!(execute(home.path(), &write, u64::MAX, &mut 0).is_err());
        assert!(!root.join("db").exists());
    }

    let directory = OutputDirectory::open(home.path()).unwrap();
    assert!(directory.available_bytes().unwrap() > 0);
}

/// An append that fails partway leaves its first part in the file, so it is still reported.
#[test]
fn a_failed_append_counts_the_bytes_before_the_failure() {
    struct Full(usize);
    impl Write for Full {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            let count = data.len().min(self.0);
            self.0 -= count;
            match count {
                0 => Err(io::Error::other("the disk is full")),
                count => Ok(count),
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut written = 0;
    let mut file = Counted {
        file: Full(3),
        written: &mut written,
    };
    assert!(file.write_all(b"abcdef").is_err());
    assert_eq!(written, 3);
}

/// A file that cannot be written whole never appears, so a retry never keeps part of it.
#[test]
fn a_failed_create_leaves_no_partial_file() {
    let home = tempfile::tempdir().unwrap();
    let directory = OutputDirectory::open(home.path()).unwrap();
    let name = "file".as_ref();
    let failed = directory.create_whole(name, |file| {
        file.write_all(b"part")?;
        Err(io::Error::other("the disk is full"))
    });
    assert!(failed.is_err());
    assert_eq!(fs::read_dir(home.path()).unwrap().count(), 0);
    let whole = |data: &'static [u8]| {
        directory
            .create_whole(name, |file| file.write_all(data))
            .unwrap()
    };
    assert!(whole(b"whole"));
    assert!(!whole(b"other"));
    assert_eq!(fs::read(home.path().join("file")).unwrap(), b"whole");
    assert_eq!(fs::read_dir(home.path()).unwrap().count(), 1);
}

/// A file that takes the name while another is being written is neither replaced nor removed,
/// whether or not that write succeeds.
#[test]
fn a_create_never_touches_a_file_that_took_its_name() {
    for fails in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let other = home.path().join("file");
        let directory = OutputDirectory::open(home.path()).unwrap();
        let created = directory.create_whole("file".as_ref(), |file| {
            fs::write(&other, "another program's")?;
            file.write_all(b"ours")?;
            if fails {
                return Err(io::Error::other("the disk is full"));
            }
            Ok(())
        });
        assert_eq!(created.ok(), (!fails).then_some(false));
        assert_eq!(fs::read_to_string(&other).unwrap(), "another program's");
        assert_eq!(fs::read_dir(home.path()).unwrap().count(), 1);
    }
}

/// A folder that could not be marked is removed, so a retry creates it instead of finding a
/// folder no mod created. One that gained other files is kept.
#[test]
fn a_folder_that_cannot_be_marked_is_rolled_back() {
    let home = tempfile::tempdir().unwrap();
    let path = Path::new("worlds/new");
    let fill = |result: fn() -> io::Result<()>| {
        OutputDirectory::open(home.path())
            .unwrap()
            .enter_or_fill(path, |_| result())
            .map(|(_, created)| created)
    };
    assert!(fill(|| Err(io::Error::other("the disk is full"))).is_err());
    assert!(!home.path().join(path).exists());
    assert!(fill(|| Ok(())).unwrap());
    assert!(!fill(|| panic!("an existing folder is never filled")).unwrap());

    let kept = home.path().join("kept");
    let failed =
        OutputDirectory::open(home.path())
            .unwrap()
            .enter_or_fill(Path::new("kept"), |_| {
                fs::write(kept.join("file"), "another program's")?;
                Err(io::Error::other("the disk is full"))
            });
    assert!(failed.is_err());
    assert!(kept.join("file").exists());
}

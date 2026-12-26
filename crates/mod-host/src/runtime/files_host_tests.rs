use super::*;
use crate::{ModGrants, runtime::cinnabar::extension::files::FolderState};

/// An instance whose player home is a fresh directory and whose `/save` command names folders
/// when `files` is granted.
fn state(files: bool) -> (tempfile::TempDir, State) {
    let home = tempfile::tempdir().unwrap();
    let grants = ModGrants {
        files: files.then(|| "save".into()).into_iter().collect(),
        ..Default::default()
    };
    let mut state = State::new(grants, String::new(), Default::default());
    state.files.home = Some(home.path().to_owned());
    (home, state)
}

fn name(state: &mut State, line: &str) {
    state.files.name_folder(line, &state.grants.files);
}

fn append(state: &mut State, folder: &str, file: &str, data: &[u8]) -> Result<(), String> {
    state
        .write(folder.into(), file.into(), WriteMode::Append, data.to_vec())
        .unwrap()
}

/// Commits the callback as a success and starts the next one.
fn commit(state: &mut State) {
    state.files.commit();
    state.files.begin();
}

#[test]
fn every_call_needs_the_files_grant() {
    let (_home, mut state) = state(false);
    state
        .files
        .name_folder("/save world", std::slice::from_ref(&"save".into()));
    assert!(state.open_folder("world".into()).unwrap().is_err());
    assert!(state.read_folder("world".into()).unwrap().is_err());
    assert!(append(&mut state, "world", "log", b"a").is_err());
}

/// Only the granted command's whole argument names a folder; no other text ever does.
#[test]
fn only_the_granted_commands_argument_names_a_folder() {
    let (_home, mut state) = state(true);
    for (line, folder, expected) in [
        ("/save ~/my worlds/hive", "my worlds/hive", true),
        ("/save my worlds/hive/", "~/my worlds/hive", true),
        ("/SAVE   world  ", "world", true),
        ("/save my worlds", "my", false),
        ("/save my worlds", "worlds", false),
        ("/save world", "save world", false),
        ("save world", "world", false),
        ("/savefile world", "world", false),
        (
            "/msg friend Documents/PowerShell",
            "Documents/PowerShell",
            false,
        ),
        ("/msg /save world", "world", false),
        ("/save .ssh", ".ssh", false),
        ("/save Library/LaunchAgents", "Library/LaunchAgents", false),
        ("/save Documents/PowerShell", "Documents/PowerShell", false),
        ("/save ../up", "../up", false),
        ("/save ~", "~", false),
        ("/save ~/", "", false),
        ("/save", "", false),
    ] {
        name(&mut state, "/save");
        name(&mut state, line);
        let opened = state.open_folder(folder.into()).unwrap().is_ok();
        state.files.begin();
        assert_eq!(opened, expected, "{line:?} {folder:?}");
    }
    name(&mut state, "/save world");
    name(&mut state, "hello");
    assert!(state.open_folder("world".into()).unwrap().is_err());
}

#[test]
fn committed_writes_reach_the_folder_and_failed_callbacks_write_nothing() {
    let (home, mut state) = state(true);
    name(&mut state, "/save ~/world/");
    assert!(append(&mut state, "world", "log", b"a").is_err());
    state.open_folder("~/world/".into()).unwrap().unwrap();
    append(&mut state, "world", "log", b"discarded").unwrap();
    state.files.begin();
    assert!(state.read_folder("world".into()).unwrap().is_err());

    state.open_folder("world".into()).unwrap().unwrap();
    append(&mut state, "~/world", "db/log", b"first").unwrap();
    commit(&mut state);
    // An open folder outlives the line that named it.
    name(&mut state, "/save");
    append(&mut state, "world", "db/log", b" second").unwrap();
    commit(&mut state);
    test_time::eventually("the writes to finish", || {
        state.files.begin();
        let status = state.read_folder("world".into()).unwrap().unwrap();
        status.pending_bytes == 0 && status.written_bytes == 12
    });
    let log = home.path().join("world/db/log");
    assert_eq!(std::fs::read(log).unwrap(), b"first second");
    assert!(append(&mut state, "world", "../log", b"a").is_err());
}

#[test]
fn a_suspended_callback_publishes_through_the_live_instance() {
    let (_home, mut state) = state(true);
    name(&mut state, "/save world");
    let mut live = std::mem::take(&mut state.files);
    state.files = live.transaction();
    state.open_folder("world".into()).unwrap().unwrap();
    append(&mut state, "world", "log", b"a").unwrap();
    live.accept(std::mem::take(&mut state.files));
    state.files = live;
    commit(&mut state);
    test_time::eventually("the folder to open", || {
        state.files.begin();
        let status = state.read_folder("world".into()).unwrap().unwrap();
        matches!(status.state, FolderState::Ready) && status.written_bytes == 1
    });
}

#[test]
fn bytes_requests_and_calls_are_bounded() {
    let (_home, mut state) = state(true);
    name(&mut state, "/save world");
    state.open_folder("world".into()).unwrap().unwrap();
    assert!(append(&mut state, "world", "log", &[0; MAX_FILE_WRITE_BYTES + 1]).is_err());
    let full = vec![0; MAX_FILE_WRITE_BYTES];
    let whole = MAX_PENDING_FILE_BYTES / MAX_FILE_WRITE_BYTES;
    for _ in 0..whole {
        assert!(append(&mut state, "world", "log", &full).is_ok());
    }
    let rest = MAX_PENDING_FILE_BYTES - whole * MAX_FILE_WRITE_BYTES;
    assert!(append(&mut state, "world", "log", &full[..rest + 1]).is_err());
    assert!(append(&mut state, "world", "log", &full[..rest]).is_ok());
    assert!(append(&mut state, "world", "log", &[]).is_ok());
    state.files.calls = MAX_FILE_CALLS;
    assert!(state.read_folder("world".into()).is_err());

    state.files.begin();
    state.open_folder("world".into()).unwrap().unwrap();
    for _ in 1..MAX_PENDING_FILE_REQUESTS {
        state.files.calls = 0;
        append(&mut state, "world", "log", &[]).unwrap();
    }
    state.files.calls = 0;
    assert!(append(&mut state, "world", "log", &[]).is_err());
    assert!(state.open_folder("world".into()).unwrap().is_err());
}

/// Waits until the lane has answered every request for `folder`.
fn settle(state: &mut State, folder: &str) -> FolderState {
    let mut settled = FolderState::Opening;
    test_time::eventually("the folder to settle", || {
        state.files.begin();
        settled = state.read_folder(folder.into()).unwrap().unwrap().state;
        !matches!(settled, FolderState::Opening)
    });
    state.files.begin();
    settled
}

/// Names `folder` and stages opening it.
fn stage(state: &mut State, folder: &str) -> bool {
    name(state, &format!("/save {folder}"));
    state.open_folder(folder.into()).unwrap().is_ok()
}

#[test]
fn only_folders_that_opened_keep_their_slots() {
    let (home, mut state) = state(true);
    for index in 0..2 * MAX_OPEN_FOLDERS {
        let folder = format!("existing{index}");
        std::fs::create_dir(home.path().join(&folder)).unwrap();
        assert!(
            stage(&mut state, &folder),
            "failed folders free their slots"
        );
        commit(&mut state);
        assert!(matches!(
            settle(&mut state, &folder),
            FolderState::Failed(_)
        ));
    }
    for index in 0..MAX_OPEN_FOLDERS {
        let folder = format!("new{index}");
        assert!(stage(&mut state, &folder));
        commit(&mut state);
        assert!(matches!(settle(&mut state, &folder), FolderState::Ready));
    }
    assert!(!stage(&mut state, "one_too_many"));
    assert!(stage(&mut state, "new0"), "an open folder can be reopened");
}

/// With every slot taken, a failed folder being retried stays visible until its outcome, even
/// when the same callback then asks for another folder.
#[test]
fn a_retried_folder_keeps_its_slot() {
    let (home, mut state) = state(true);
    for index in 1..MAX_OPEN_FOLDERS {
        let folder = format!("new{index}");
        assert!(stage(&mut state, &folder));
        commit(&mut state);
        settle(&mut state, &folder);
    }
    let blocked = home.path().join("retried");
    std::fs::create_dir(&blocked).unwrap();
    assert!(stage(&mut state, "retried"));
    commit(&mut state);
    assert!(matches!(
        settle(&mut state, "retried"),
        FolderState::Failed(_)
    ));

    std::fs::remove_dir(&blocked).unwrap();
    assert!(stage(&mut state, "retried"));
    assert!(!stage(&mut state, "another"));
    append(&mut state, "retried", "log", b"kept").unwrap();
    commit(&mut state);
    assert!(matches!(settle(&mut state, "retried"), FolderState::Ready));
    test_time::eventually("the write to finish", || {
        state.files.begin();
        let status = state.read_folder("retried".into()).unwrap().unwrap();
        status.written_bytes == 4
    });
}

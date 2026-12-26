use super::*;

/// A component whose frame makes one write of `bytes`, with `/save` naming its folders.
fn writer(bytes: usize) -> (tempfile::TempDir, std::path::PathBuf, ModHost) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("files.wat");
    let source = include_str!("files.wat").replace("$BYTES", &bytes.to_string());
    std::fs::write(&path, source).unwrap();
    let grants = ModGrants {
        files: vec!["save".into()],
        ..Default::default()
    };
    let host = ModHost::load_with_grants(&path, grants).unwrap();
    (directory, path, host)
}

/// The largest documented write crosses the component boundary and is answered, while a
/// larger one than a call may carry traps.
#[test]
fn a_full_write_fits_in_one_host_call() {
    for (bytes, answered) in [
        (mod_api::files::MAX_FILE_WRITE_BYTES, true),
        (crate::execution::HOSTCALL_BYTES + 1, false),
    ] {
        let (_directory, _path, mut host) = writer(bytes);
        assert_eq!(host.frame(false).is_ok(), answered, "{bytes} bytes");
    }
}

/// Writes after a reload, or after a server stops the mod, stay behind the ones before it.
#[test]
fn reloads_and_server_stops_keep_the_shared_lane() {
    let (_directory, path, mut host) = writer(1);
    let lane = crate::FileLane::default();
    assert!(!host.instance.file_lane().shares_with(&lane));
    host.set_file_lane(&lane);
    let source = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, format!("{source};; changed\n")).unwrap();
    assert!(host.reload_if_changed().unwrap());
    assert!(host.instance.file_lane().shares_with(&lane));
    assert!(host.set_server_disabled(true));
    assert!(host.instance.file_lane().shares_with(&lane));
}

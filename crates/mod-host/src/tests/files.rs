use super::*;

/// The largest documented write crosses the component boundary and is answered, while a
/// larger one than a call may carry traps.
#[test]
fn a_full_write_fits_in_one_host_call() {
    for (bytes, answered) in [
        (mod_api::files::MAX_FILE_WRITE_BYTES, true),
        (crate::execution::HOSTCALL_BYTES + 1, false),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("files.wat");
        let source = include_str!("files.wat").replace("$BYTES", &bytes.to_string());
        std::fs::write(&path, source).unwrap();
        let grants = ModGrants {
            files: vec!["save".into()],
            ..Default::default()
        };
        let mut host = ModHost::load_with_grants(&path, grants).unwrap();
        assert_eq!(host.frame(false).is_ok(), answered, "{bytes} bytes");
    }
}

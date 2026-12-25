use architecture::check_repository;

use crate::dependency_fixture::write;

/// Checks `files` against a target pinning protocol 2259 and game 1.26.70.
fn findings(files: &[&str], exceptions: &str) -> Vec<String> {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(
        &root.join("policy.toml"),
        &format!(
            "production_rust_max=100\nmodule_root_max=100\npowershell_max=100\ntest_max=100\n\
             [versioned_data]\ntarget='assets/target.json'\ndirectories=['assets','data/']\nexceptions=[{exceptions}]\n"
        ),
    );
    write(&root.join("Cargo.toml"), "[workspace]\nmembers=[]\n");
    write(
        &root.join("assets/target.json"),
        r#"{"schema": "target", "wire_protocol": 2259, "game_version": "1.26.70"}"#,
    );
    for file in files {
        write(&root.join(file), "");
    }
    check_repository(root, &root.join("policy.toml")).unwrap()
}

#[test]
fn files_named_for_the_target_or_outside_the_directories_pass() {
    let files = [
        "assets/blocks-v2259.json",
        "data/blocks-v2259.bin.sha256",
        "data/nested/names-1.26.70.tsv",
        "data/unversioned.json",
        "fixtures/blocks-v1001.bin",
    ];
    assert_eq!(findings(&files, ""), [""; 0]);
}

/// A protocol bump must surface every file it leaves behind.
#[test]
fn files_named_for_another_version_fail() {
    for (file, version, expected) in [
        ("data/blocks-v1001.bin", "v1001", "v2259"),
        ("assets/blocks-v2260.json", "v2260", "v2259"),
        ("data/names-1.26.30.tsv", "1.26.30", "1.26.70"),
    ] {
        let found = findings(&[file], "");
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].starts_with(&format!(
                "{file}: named for `{version}` but assets/target.json pins `{expected}`"
            )),
            "{found:?}"
        );
    }
}

#[test]
fn exceptions_need_a_reason_and_an_off_version_file() {
    let old = "data/blocks-v1001.bin";
    let listed = |reason: &str| format!("{{path='{old}',reason='{reason}'}}");
    assert_eq!(findings(&[old], &listed("decode fixture")), [""; 0]);
    assert_eq!(
        findings(&[old], &listed("")),
        [format!("{old}: versioned data exception needs a reason")]
    );
    assert_eq!(
        findings(&[], &listed("decode fixture")),
        [format!(
            "{old}: stale versioned data exception; no such off-version file"
        )]
    );
}

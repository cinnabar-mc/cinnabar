use std::{path::Path, process::Command};

use architecture::{ArchitectureError, check_repository, check_repository_since};

use crate::dependency_fixture::write;

fn git(root: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(root)
        .args([
            "-c",
            "user.name=fixture",
            "-c",
            "user.email=fixture@localhost",
        ])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?} failed");
}

/// Commits a one-crate repository whose `apply` already discards an event.
fn repository() -> tempfile::TempDir {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(
        &root.join("Cargo.toml"),
        "[package]\nname='sample'\nversion='0.1.0'\n",
    );
    write(
        &root.join("policy.toml"),
        "production_rust_max=100\nmodule_root_max=100\npowershell_max=100\ntest_max=100\n[event_discards]\nenums=['WorldEvent']\n[[crates]]\nname='sample'\npath='.'\n",
    );
    write(&root.join("src/lib.rs"), &discarding(&["apply"]));
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["add", "."]);
    git(root, &["commit", "-q", "-m", "base"]);
    temp
}

/// Source whose named functions each discard an event.
fn discarding(functions: &[&str]) -> String {
    let mut source = "pub enum WorldEvent { Chat, Time }\n".to_owned();
    for name in functions {
        source.push_str(&format!(
            "pub fn {name}(event: WorldEvent) {{ match event {{ WorldEvent::Chat => {{ log(); }} _ => {{}} }} }}\n"
        ));
    }
    source
}

fn since(root: &Path, base: &str) -> Vec<String> {
    check_repository_since(root, &root.join("policy.toml"), Some(base)).unwrap()
}

#[test]
fn only_debt_added_since_the_merge_base_fails() {
    let temp = repository();
    let root = temp.path();
    let policy = root.join("policy.toml");
    assert_eq!(since(root, "main"), [""; 0]);

    git(root, &["checkout", "-q", "-b", "feature"]);
    write(&root.join("src/lib.rs"), &discarding(&["apply", "drain"]));
    let found = since(root, "main");
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].starts_with("src/lib.rs:3: catch-all arm in `drain`"));
    assert_eq!(check_repository(root, &policy).unwrap(), [""; 0]);

    // Main fixing its own debt later must not charge this branch for the original arm.
    write(&root.join("src/lib.rs"), &discarding(&["apply"]));
    write(&root.join("README.md"), "feature\n");
    git(root, &["add", "."]);
    git(root, &["commit", "-q", "-m", "feature"]);
    git(root, &["checkout", "-q", "main"]);
    write(&root.join("src/lib.rs"), &discarding(&[]));
    git(root, &["commit", "-q", "-a", "-m", "fix"]);
    git(root, &["checkout", "-q", "feature"]);
    assert_eq!(since(root, "main"), [""; 0]);
}

/// A shallow or mistyped base must fail loudly instead of comparing with nothing.
#[test]
fn an_unknown_base_is_an_error() {
    let temp = repository();
    let policy = temp.path().join("policy.toml");
    let error = check_repository_since(temp.path(), &policy, Some("absent")).unwrap_err();
    assert!(matches!(error, ArchitectureError::Git { .. }), "{error}");
}

#[test]
fn listed_event_enums_must_exist() {
    let temp = repository();
    let root = temp.path();
    write(&root.join("src/lib.rs"), "pub enum Renamed {}\n");
    assert_eq!(
        check_repository(root, &root.join("policy.toml")).unwrap(),
        ["event_discards: enum `WorldEvent` is not defined in the repository"]
    );
}

/// Each rule must work when it is the only one configured.
#[test]
fn ignored_tests_and_mutable_statics_ratchet_on_their_own() {
    let temp = repository();
    let root = temp.path();
    let policy = root.join("policy.toml");
    for (rule, source, message) in [
        (
            "[ignored_tests]\nreasons=['manual:']\n",
            "#[test]\n#[ignore]\nfn slow() {}\n",
            "src/lib.rs:2: `slow` is ignored without a reason",
        ),
        (
            "[global_state]\nedge_crates=[]\n",
            "static STATE: std::sync::Mutex<u8> = std::sync::Mutex::new(0);\n",
            "src/lib.rs:1: static `STATE` is new global mutable state",
        ),
    ] {
        write(
            &policy,
            &format!(
                "production_rust_max=100\nmodule_root_max=100\npowershell_max=100\ntest_max=100\n{rule}[[crates]]\nname='sample'\npath='.'\n"
            ),
        );
        write(&root.join("src/lib.rs"), source);
        let found = since(root, "main");
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].starts_with(message), "{found:?}");
        assert_eq!(check_repository(root, &policy).unwrap(), [""; 0]);
    }
}

#[test]
fn edge_crates_must_be_registered() {
    let temp = repository();
    let policy = temp.path().join("policy.toml");
    write(
        &policy,
        "production_rust_max=100\nmodule_root_max=100\npowershell_max=100\ntest_max=100\n[global_state]\nedge_crates=['renamed']\n[[crates]]\nname='sample'\npath='.'\n",
    );
    assert_eq!(
        check_repository(temp.path(), &policy).unwrap(),
        ["global_state: edge crate `renamed` is not a registered crate"]
    );
}

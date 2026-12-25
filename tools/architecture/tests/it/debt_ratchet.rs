use std::{fs, path::Path, process::Command};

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

/// Commits `source` as an app whose `SessionWorld` clears `Clock`, with one older resource.
fn session_app(source: &str) -> tempfile::TempDir {
    let temp = repository();
    let root = temp.path();
    write(
        &root.join("policy.toml"),
        "production_rust_max=100\nmodule_root_max=100\npowershell_max=100\ntest_max=100\n[resource_lifetimes]\ncrates=['sample']\nending_param='SessionWorld'\n[[crates]]\nname='sample'\npath='.'\n",
    );
    write(&root.join("src/lib.rs"), "mod old;\nmod session;\n");
    write(&root.join("src/old.rs"), source);
    write(
        &root.join("src/session.rs"),
        "#[derive(SystemParam)]\npub struct SessionWorld<'w> { clock: ResMut<'w, Clock> }\n#[derive(Resource)]\npub struct Clock;\n",
    );
    git(root, &["add", "."]);
    git(root, &["commit", "-q", "-m", "session"]);
    temp
}

#[test]
fn resources_state_a_lifetime_when_a_branch_adds_or_widens_them() {
    let old = "#[derive(Resource)]\npub struct Old { a: u8 }\n";
    let temp = session_app(old);
    let root = temp.path();
    let policy = root.join("policy.toml");
    git(root, &["checkout", "-q", "-b", "feature"]);
    assert_eq!(since(root, "main"), [""; 0]);

    // Moving the old resource is free, while the added and the widened one must choose.
    fs::remove_file(root.join("src/old.rs")).unwrap();
    write(
        &root.join("src/lib.rs"),
        "mod moved;\nmod new;\nmod session;\n",
    );
    write(&root.join("src/moved.rs"), old);
    write(
        &root.join("src/new.rs"),
        "#[derive(Resource)]\npub struct New;\n",
    );
    let found = since(root, "main");
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with("src/new.rs:2: resource `New` is new"),
        "{found:?}"
    );
    write(
        &root.join("src/moved.rs"),
        &old.replace("a: u8", "a: u8, b: u8"),
    );
    let found = since(root, "main");
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(
        found[0].starts_with("src/moved.rs:2: resource `Old` grew from 1 to 2 fields"),
        "{found:?}"
    );
    // Without a base there is nothing to compare, so only misuse fails.
    assert_eq!(check_repository(root, &policy).unwrap(), [""; 0]);

    write(
        &root.join("src/moved.rs"),
        &format!("{old}impl ProcessScoped for Old {{}}\n"),
    );
    write(
        &root.join("src/new.rs"),
        "#[derive(Resource)]\npub struct New;\nimpl SessionScoped for New {}\nfn install(app: &mut App) { app.init_session_resource::<New>(); }\n",
    );
    git(root, &["add", "."]);
    git(root, &["commit", "-q", "-m", "feature"]);
    assert_eq!(since(root, "main"), [""; 0]);
}

/// Misuse of a session resource fails whether or not the change under review added it.
#[test]
fn session_resource_misuse_fails_without_a_base() {
    let marked = "#[derive(Resource)]\npub struct Old;\nimpl SessionScoped for Old {}\n";
    for (source, message) in [
        (
            "",
            "src/old.rs:2: `Old` is `SessionScoped` but nothing installs it",
        ),
        (
            "fn install(app: &mut App) { app.init_session_resource::<Old>(); }\nfn plain(app: &mut App) { app.init_resource::<Old>(); }\n",
            "src/old.rs:5: `Old` is `SessionScoped`, so a plain install never restarts it",
        ),
        (
            "fn install(app: &mut App) { app.init_session_resource::<Old>(); }\nfn end(state: SessionWorld, old: ResMut<Old>) {}\n",
            "src/old.rs:5: `end` can end a session and writes `Old`",
        ),
    ] {
        let temp = session_app(&format!("{marked}{source}"));
        let root = temp.path();
        let found = check_repository(root, &root.join("policy.toml")).unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].starts_with(message), "{found:?}");
        assert_eq!(since(root, "main"), found);
    }
}

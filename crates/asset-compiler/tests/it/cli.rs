//! What scripts and installers read from the `assetc` executable's stdout.

use std::{path::Path, process::Command};

use serde_json::Value;

/// Runs `assetc prepare` for the entity facts, which need no sample pack, and returns its stdout.
fn prepare(out: &Path, flags: &[&str]) -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let output = Command::new(env!("CARGO_BIN_EXE_assetc"))
        .args(["prepare", "--only", assets::carriers::ENTITY_FACTS.name])
        .arg("--root")
        .arg(root)
        .arg("--out")
        .arg(out)
        .args(flags)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn a_check_says_whether_the_carriers_are_current() {
    let out = tempfile::tempdir().unwrap();
    let check = || serde_json::from_str::<Value>(&prepare(out.path(), &["--check"])).unwrap();
    let stale = check();
    assert_eq!(stale["current"], false);
    assert_eq!(
        stale["stale"],
        serde_json::json!([assets::carriers::ENTITY_FACTS.name])
    );
    assert_eq!(stale["needs_pack"], false);
    assert_eq!(stale["needs_java_font"], false);
    prepare(out.path(), &[]);
    let current = check();
    assert_eq!(current["current"], true);
    assert_eq!(current["stale"], serde_json::json!([]));
}

#[test]
fn json_progress_has_only_events_and_plain_progress_ends_with_a_summary() {
    let out = tempfile::tempdir().unwrap();
    let events: Vec<_> = prepare(out.path(), &["--json"])
        .lines()
        .map(|line| {
            let event: Value =
                serde_json::from_str(line).unwrap_or_else(|error| panic!("{line}: {error}"));
            event["event"].as_str().unwrap().to_owned()
        })
        .collect();
    assert_eq!(events, ["plan", "start", "done"]);
    // A current set still plans, and still says nothing in plain text.
    assert_eq!(prepare(out.path(), &["--json"]).lines().count(), 1);
    let plain = prepare(out.path(), &[]);
    assert!(
        plain
            .lines()
            .last()
            .unwrap()
            .starts_with("prepare: 0 rebuilt, 1 current"),
        "{plain}"
    );
}
